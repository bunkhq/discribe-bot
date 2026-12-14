//! Speech models: Cohere Transcribe 2 Nano (the default) and the Parakeet entries of Discribe's
//! catalog (captions/app/src/models.rs), pinned to Hugging Face revisions and exact sizes, plus
//! Silero for voice detection. Files are
//! downloaded into `<data_dir>/models` on first use, or reused from Discribe's or Handy's copies.

use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tracing::info;

pub struct Spec {
    pub key: &'static str,
    pub name: &'static str,
    repo: &'static str,
    rev: &'static str,
    pub file: &'static str,
    pub size: u64,
}

pub const CATALOG: &[Spec] = &[
    Spec { key: "cohere-nano", name: "Cohere Transcribe 2 Nano", repo: "handy-computer/cohere-transcribe-2.0-nano-gguf", rev: "e964315c3683c5c767418452ccce0819f455ac11", file: "cohere-transcribe-2.0-nano-Q8_0.gguf", size: 527_797_280 },
    Spec { key: "parakeet", name: "Parakeet Unified 0.6B", repo: "handy-computer/parakeet-unified-en-0.6b-gguf", rev: "7e948f21b7bdbac698d3318db9d350f1096f3b6c", file: "parakeet-unified-en-0.6b-Q8_0.gguf", size: 731_357_568 },
    Spec { key: "parakeet-tdt-0.6b-v2", name: "Parakeet TDT 0.6B v2", repo: "handy-computer/parakeet-tdt-0.6b-v2-gguf", rev: "07cee0616125a08ef619729bb47f40ef747e4bc4", file: "parakeet-tdt-0.6b-v2-Q8_0.gguf", size: 729_574_912 },
    Spec { key: "parakeet-tdt_ctc-110m", name: "Parakeet TDT-CTC 110M", repo: "handy-computer/parakeet-tdt_ctc-110m-gguf", rev: "9d66d34f9e1594075c5dd72c90c0f4c321b29f21", file: "parakeet-tdt_ctc-110m-Q8_0.gguf", size: 135_373_280 },
];

pub const SILERO: Spec = Spec { key: "silero", name: "Silero VAD", repo: "handy-computer/silero-vad-v6.2-gguf", rev: "97bbd75179f535e4708bccdf61e9278b8b60dfc7", file: "silero-vad-v6.2-F32.gguf", size: 1_241_056 };

/// The model file for a config value: a catalog key (downloaded if missing) or a path.
pub fn resolve(value: &str, data_dir: &Path) -> Result<PathBuf> {
    if let Some(spec) = CATALOG.iter().find(|s| s.key == value) {
        return ensure(spec, data_dir);
    }
    let p = PathBuf::from(value);
    if p.is_file() {
        return Ok(p);
    }
    let keys: Vec<_> = CATALOG.iter().map(|s| s.key).collect();
    bail!("model `{value}` is neither a catalog key ({}) nor a file", keys.join(", "))
}

/// A complete local copy of a catalog model, downloading it if there is none.
pub fn ensure(s: &Spec, data_dir: &Path) -> Result<PathBuf> {
    if let Some(p) = find(s, data_dir) {
        return Ok(p);
    }
    fetch(s, data_dir)?;
    find(s, data_dir).context("download finished but the file is the wrong size")
}

fn ours(s: &Spec, data_dir: &Path) -> PathBuf {
    data_dir.join("models").join(s.file)
}

/// Our copy, or the Discribe app's, or Handy's Hugging Face cache, matched by exact size.
fn find(s: &Spec, data_dir: &Path) -> Option<PathBuf> {
    let ok = |p: &PathBuf| std::fs::metadata(p).is_ok_and(|m| m.len() == s.size);
    let mut places = vec![ours(s, data_dir)];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        places.push(PathBuf::from(appdata).join("Discribe").join("models").join(s.file));
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    if let Some(snaps) = home.map(|h| h.join(".cache/huggingface/hub").join(format!("models--{}", s.repo.replace('/', "--"))).join("snapshots"))
        && let Ok(dir) = std::fs::read_dir(snaps)
    {
        places.extend(dir.flatten().map(|d| d.path().join(s.file)));
    }
    places.into_iter().find(ok)
}

/// Resumable download of the pinned revision.
fn fetch(s: &Spec, data_dir: &Path) -> Result<()> {
    let dir = data_dir.join("models");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let part = ours(s, data_dir).with_extension("gguf.part");
    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0).min(s.size);
    let url = format!("https://huggingface.co/{}/resolve/{}/{}", s.repo, s.rev, s.file);
    info!("downloading {} ({} MB) from {url}", s.name, s.size / 1_000_000);
    let mut req = ureq::get(&url).set("User-Agent", "discribe-bot");
    if have > 0 {
        req = req.set("Range", &format!("bytes={have}-"));
    }
    let resp = req.call().with_context(|| format!("downloading {url}"))?;
    let resumed = resp.status() == 206;
    let mut file = std::fs::OpenOptions::new().create(true).append(resumed).write(true).truncate(!resumed).open(&part)?;
    let mut done = if resumed { have } else { 0 };
    let mut reader = resp.into_reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut next_log = 0;
    loop {
        let n = reader.read(&mut buf).context("download interrupted; start again to resume")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        if done >= next_log {
            info!("  {} {:.0}%", s.name, done as f64 / s.size as f64 * 100.0);
            next_log = done + s.size / 10;
        }
    }
    drop(file);
    if done != s.size {
        bail!("{} download is {done} bytes, expected {}", s.name, s.size);
    }
    std::fs::rename(&part, ours(s, data_dir))?;
    Ok(())
}
