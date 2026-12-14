//! asr-check: judges whether the probe's received audio is clean speech, without anyone listening.
//!
//!     asr-check <model.gguf> <probe-out/<run> dir>...
//!
//! For each `ssrc-*.wav` it cuts the audio at pauses, runs Parakeet over each piece, and prints
//! statistics only: speech seconds, words per minute, mean token confidence, and how many words
//! are everyday English function words. Garbled audio (robotic, sped up, still encrypted) shows up
//! as few words, low confidence and few function words. The transcript itself goes to
//! `transcript-<ssrc>.txt` next to the WAV (probe-out/ is gitignored) and is never printed: these
//! are real people's voices.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use transcribe_cpp::{Model, RunOptions, Session};

const RATE: usize = 16_000;
const FRAME: usize = RATE / 50; // 20 ms
/// RMS above this counts as sound (about -42 dBFS).
const LOUD: f32 = 0.008;
/// A pause this long (in frames) ends a piece.
const PAUSE: usize = 25;
/// Pieces are cut at this length (in frames) even without a pause.
const LONGEST: usize = 20 * 50;
/// Pieces with fewer loud frames than this are skipped.
const SHORTEST: usize = 15;

/// Common English function words. Real conversation is roughly 35-55% these.
const COMMON: &[&str] = &[
    "the", "a", "an", "and", "or", "but", "so", "to", "of", "in", "on", "at", "for", "with", "is", "are", "was",
    "were", "be", "been", "it", "that", "this", "i", "you", "he", "she", "we", "they", "me", "my", "your", "do",
    "did", "don't", "not", "no", "yeah", "yes", "like", "just", "what", "if", "can", "have", "has", "had", "it's",
    "i'm", "that's", "there", "then", "oh", "okay", "right", "know", "get", "go", "going", "got", "all", "up",
    "out", "about", "would", "will", "how", "um", "uh",
];

struct Stats {
    speech_s: f32,
    pieces: usize,
    empty: usize,
    words: usize,
    common: usize,
    p_sum: f64,
    p_n: usize,
    p_low: usize,
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(model_path) = args.next() else { bail!("usage: asr-check <model.gguf> <probe-out run dir>...") };
    let dirs: Vec<PathBuf> = args.map(PathBuf::from).collect();
    if dirs.is_empty() {
        bail!("usage: asr-check <model.gguf> <probe-out run dir>...");
    }

    transcribe_cpp::init_backends_default()?;
    let model = Model::load(&model_path).with_context(|| format!("load {model_path}"))?;
    let caps = model.capabilities()?;
    let kind = caps.max_timestamp_kind;
    // pin multilingual models (Cohere) to English, like the bot does
    let language = (caps.languages.len() > 1 && caps.languages.iter().any(|l| l == "en")).then(|| "en".to_string());
    let mut session = model.session()?;
    let opts = RunOptions { timestamps: kind, language, ..Default::default() };
    println!("model {} on {}", model.arch(), model.backend());

    for dir in &dirs {
        println!("\n{}", dir.display());
        println!("| ssrc | speech | pieces (empty) | words | wpm | mean p | p<0.5 | common words |");
        println!("|---|---|---|---|---|---|---|---|");
        let mut wavs: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "wav"))
            .collect();
        wavs.sort();
        for wav in wavs {
            let s = check(&wav, &mut session, &opts)?;
            let ssrc = wav.file_stem().unwrap().to_string_lossy().trim_start_matches("ssrc-").to_string();
            let pct = |n: usize, d: usize| if d == 0 { 0.0 } else { 100.0 * n as f64 / d as f64 };
            println!(
                "| {ssrc} | {:.0} s | {} ({}) | {} | {:.0} | {:.2} | {:.1}% | {:.0}% |",
                s.speech_s,
                s.pieces,
                s.empty,
                s.words,
                if s.speech_s > 0.0 { s.words as f32 / s.speech_s * 60.0 } else { 0.0 },
                if s.p_n > 0 { s.p_sum / s.p_n as f64 } else { f64::NAN },
                pct(s.p_low, s.p_n),
                pct(s.common, s.words),
            );
        }
    }
    Ok(())
}

fn check(wav: &Path, session: &mut Session, opts: &RunOptions) -> Result<Stats> {
    let mut reader = hound::WavReader::open(wav).with_context(|| format!("open {}", wav.display()))?;
    let spec = reader.spec();
    if spec.sample_rate as usize != RATE || spec.channels != 1 || spec.bits_per_sample != 16 {
        bail!("{}: expected 16 kHz mono 16-bit, got {spec:?}", wav.display());
    }
    // A WAV cut short by a killed process can end mid-sample; keep what decodes.
    let pcm: Vec<f32> = reader.samples::<i16>().map_while(|s| s.ok()).map(|s| s as f32 / 32768.0).collect();

    let mut st = Stats { speech_s: 0.0, pieces: 0, empty: 0, words: 0, common: 0, p_sum: 0.0, p_n: 0, p_low: 0 };
    let mut text = String::new();
    for (start, end, loud) in pieces(&pcm) {
        if loud < SHORTEST {
            continue;
        }
        st.pieces += 1;
        st.speech_s += loud as f32 / 50.0;
        let t = session.run(&pcm[start..end], opts)?;
        let line = t.text.trim();
        if line.is_empty() {
            st.empty += 1;
            continue;
        }
        for w in line.split_whitespace() {
            st.words += 1;
            let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase();
            if COMMON.contains(&w.as_str()) {
                st.common += 1;
            }
        }
        for tok in &t.tokens {
            if tok.p.is_finite() {
                st.p_sum += tok.p as f64;
                st.p_n += 1;
                if tok.p < 0.5 {
                    st.p_low += 1;
                }
            }
        }
        text.push_str(&format!("[{:7.1}s] {line}\n", start as f32 / RATE as f32));
    }
    let out = wav.with_file_name(format!("transcript-{}.txt", wav.file_stem().unwrap().to_string_lossy().trim_start_matches("ssrc-")));
    std::fs::write(&out, text)?;
    Ok(st)
}

/// Splits audio into (start, end, loud frames) pieces at pauses, with 200 ms of padding each side.
fn pieces(pcm: &[f32]) -> Vec<(usize, usize, usize)> {
    let loud: Vec<bool> = pcm
        .chunks(FRAME)
        .map(|f| (f.iter().map(|s| s * s).sum::<f32>() / f.len() as f32).sqrt() > LOUD)
        .collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < loud.len() {
        if !loud[i] {
            i += 1;
            continue;
        }
        let first = i;
        let mut last = i;
        let mut n = 0;
        while i < loud.len() && i - last <= PAUSE && i - first < LONGEST {
            if loud[i] {
                last = i;
                n += 1;
            }
            i += 1;
        }
        let start = first.saturating_sub(10) * FRAME;
        let end = ((last + 11) * FRAME).min(pcm.len());
        out.push((start, end, n));
    }
    out
}
