//! Speech recognition in a separate worker process (`discribe-bot asr-worker`), so a crash or
//! out-of-memory in ggml can't take the voice connections down with it.
//!
//! Wire format on the worker's stdin/stdout, little-endian:
//! - request:  u64 id, u32 sample count, then that many f32 samples (16 kHz mono)
//! - response: u64 id, u32 byte count, then UTF-8 text ("" = no speech)
//!
//! The worker answers id 0 with "ready" once its models are loaded. It handles one utterance at
//! a time; the bot queues the rest in order.

use anyhow::{Context, Result, bail};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

/// Longest utterance the worker accepts (60 s); the segmenter cuts at 15 s.
const MAX_SAMPLES: usize = 16_000 * 60;

// ---------------------------------------------------------------- worker process side

pub fn worker_main(model: &Path, vad: &Path, backend: &str, threads: i32) -> Result<()> {
    use transcribe_cpp::{Backend, Model, ModelOptions, RunOptions, SessionOptions, VadOptions, VadSessionOptions};
    if std::env::var_os("DISCRIBE_ASR_VERBOSE").is_none() {
        transcribe_cpp::disable_logging();
    }
    transcribe_cpp::init_backends_default()?;
    let backend = if backend.eq_ignore_ascii_case("cpu") { Backend::Cpu } else { Backend::Auto };
    let asr = Model::load_with(model, &ModelOptions { backend, ..Default::default() }).with_context(|| format!("loading {}", model.display()))?;
    let mut session = asr.session_with(&SessionOptions { n_threads: threads, ..Default::default() })?;
    let vad_model = Model::load_with(vad, &ModelOptions { backend: Backend::Cpu, ..Default::default() }).with_context(|| format!("loading {}", vad.display()))?;
    let mut vad = vad_model.vad_session_with(&VadSessionOptions { n_threads: 1 })?;
    // English only: a multilingual model (Cohere speaks 14 languages) is pinned to English so
    // short or noisy clips don't come back in another language
    let language = asr.capabilities().ok().filter(|c| c.languages.len() > 1 && c.languages.iter().any(|l| l == "en")).map(|_| "en".to_string());
    let run_opts = RunOptions { language, ..Default::default() };
    eprintln!("asr worker: {} on {}, {threads} threads", asr.arch(), asr.backend());

    let mut r = BufReader::new(std::io::stdin().lock());
    let mut w = BufWriter::new(std::io::stdout().lock());
    write_frame(&mut w, 0, "ready")?;
    loop {
        let mut head = [0u8; 12];
        match r.read_exact(&mut head) {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            other => other?,
        }
        let id = u64::from_le_bytes(head[..8].try_into().unwrap());
        let n = u32::from_le_bytes(head[8..].try_into().unwrap()) as usize;
        if n > MAX_SAMPLES {
            bail!("request {id} has {n} samples, more than {MAX_SAMPLES}");
        }
        let mut bytes = vec![0u8; n * 4];
        r.read_exact(&mut bytes)?;
        let pcm: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();

        // Silero gate: noise and breathing never reach the recognizer, so it can't invent words.
        // Lenient settings: a short "yeah" or a quiet mic must still get through; what the
        // recognizer then hears as nothing is dropped anyway.
        let lenient = VadOptions { threshold: 0.35, min_speech_ms: 100, ..Default::default() };
        let speech = vad.run(&pcm, &lenient).map(|v| !v.segments.is_empty()).unwrap_or(true);
        let text = if speech {
            match session.run(&pcm, &run_opts) {
                Ok(t) => t.text.trim().to_string(),
                Err(e) => {
                    eprintln!("asr worker: run failed: {e}");
                    String::new()
                },
            }
        } else {
            String::new()
        };
        write_frame(&mut w, id, &text)?;
    }
}

fn write_frame(w: &mut impl Write, id: u64, text: &str) -> std::io::Result<()> {
    w.write_all(&id.to_le_bytes())?;
    w.write_all(&(text.len() as u32).to_le_bytes())?;
    w.write_all(text.as_bytes())?;
    w.flush()
}

// ---------------------------------------------------------------- bot side

struct Job {
    pcm: Vec<f32>,
    reply: oneshot::Sender<String>,
}

#[derive(Clone)]
pub struct Asr {
    tx: mpsc::UnboundedSender<Job>,
    queued: Arc<AtomicUsize>,
}

pub struct WorkerArgs {
    pub model: PathBuf,
    pub vad: PathBuf,
    pub backend: String,
    pub threads: i32,
}

impl Asr {
    pub fn start(args: WorkerArgs) -> Asr {
        let (tx, rx) = mpsc::unbounded_channel();
        let queued = Arc::new(AtomicUsize::new(0));
        tokio::spawn(supervise(args, rx, queued.clone()));
        Asr { tx, queued }
    }

    /// Text for one utterance; empty when there was no speech or the worker failed.
    pub async fn transcribe(&self, pcm: Vec<f32>) -> String {
        let (reply, rx) = oneshot::channel();
        self.queued.fetch_add(1, Ordering::Relaxed);
        if self.tx.send(Job { pcm, reply }).is_err() {
            self.queued.fetch_sub(1, Ordering::Relaxed);
            return String::new();
        }
        rx.await.unwrap_or_default()
    }

    /// Utterances waiting or in flight.
    pub fn backlog(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }
}

async fn supervise(args: WorkerArgs, mut rx: mpsc::UnboundedReceiver<Job>, queued: Arc<AtomicUsize>) {
    let mut backoff = Duration::from_secs(1);
    let mut id: u64 = 0;
    loop {
        let mut child = match spawn(&args).await {
            Ok(c) => c,
            Err(e) => {
                warn!("asr worker didn't start: {e:#}; retrying in {backoff:?}");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
                continue;
            },
        };
        backoff = Duration::from_secs(1);
        info!("asr worker ready");
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        loop {
            let Some(job) = rx.recv().await else {
                let _ = child.kill().await;
                return;
            };
            id += 1;
            let res = tokio::time::timeout(Duration::from_secs(60), roundtrip(&mut stdin, &mut stdout, id, &job.pcm)).await;
            queued.fetch_sub(1, Ordering::Relaxed);
            match res {
                Ok(Ok(text)) => {
                    let _ = job.reply.send(text);
                },
                Ok(Err(e)) => {
                    warn!("asr worker failed ({e:#}); restarting it");
                    let _ = job.reply.send(String::new());
                    let _ = child.kill().await;
                    break;
                },
                Err(_) => {
                    warn!("asr worker took over 60 s on one utterance; restarting it");
                    let _ = job.reply.send(String::new());
                    let _ = child.kill().await;
                    break;
                },
            }
        }
    }
}

async fn spawn(args: &WorkerArgs) -> Result<tokio::process::Child> {
    let exe = std::env::current_exe()?;
    let mut child = tokio::process::Command::new(exe)
        .arg("asr-worker")
        .arg(&args.model)
        .arg(&args.vad)
        .arg(&args.backend)
        .arg(args.threads.to_string())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .context("spawning the asr worker")?;
    let stdout = child.stdout.as_mut().unwrap();
    // loading a 0.7 GB model from a slow disk can take a while
    let ready = tokio::time::timeout(Duration::from_secs(300), read_frame(stdout)).await.context("asr worker took over 5 min to load")??;
    if ready != (0, "ready".into()) {
        bail!("asr worker said {ready:?} instead of ready");
    }
    Ok(child)
}

async fn roundtrip(stdin: &mut tokio::process::ChildStdin, stdout: &mut tokio::process::ChildStdout, id: u64, pcm: &[f32]) -> Result<String> {
    let pcm = &pcm[..pcm.len().min(MAX_SAMPLES)];
    let mut buf = Vec::with_capacity(12 + pcm.len() * 4);
    buf.extend_from_slice(&id.to_le_bytes());
    buf.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    for s in pcm {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    stdin.write_all(&buf).await?;
    stdin.flush().await?;
    let (got, text) = read_frame(stdout).await?;
    if got != id {
        bail!("asr worker answered {got}, expected {id}");
    }
    Ok(text)
}

async fn read_frame(r: &mut tokio::process::ChildStdout) -> Result<(u64, String)> {
    let mut head = [0u8; 12];
    r.read_exact(&mut head).await.context("asr worker closed its output")?;
    let id = u64::from_le_bytes(head[..8].try_into().unwrap());
    let n = u32::from_le_bytes(head[8..].try_into().unwrap()) as usize;
    if n > 1 << 20 {
        bail!("asr worker sent a {n}-byte answer");
    }
    let mut text = vec![0u8; n];
    r.read_exact(&mut text).await?;
    Ok((id, String::from_utf8_lossy(&text).into_owned()))
}
