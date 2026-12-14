//! Voice receive: maps SSRCs to people, drops opted-out and unknown speakers' audio on arrival,
//! and cuts everyone else's audio into utterances at pauses.
//!
//! Opt-out note: songbird decrypts and decodes every packet before handing it to us, so an
//! opted-out person's audio is dropped here, on the first event that carries it: it is never
//! buffered, transcribed or logged. Dropping it before decryption needs a songbird patch (planned
//! in the fork that also fixes the DAVE join transition).

use crate::db::Db;
use crate::session::Session;
use serenity::all::Cache;
use serenity::async_trait;
use songbird::events::{Event, EventContext, EventHandler};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const FRAME: usize = 320; // 20 ms at 16 kHz
/// RMS above this counts as sound (about -50 dBFS). Kept low on purpose: Discord clients only
/// send while their own voice detection hears something, quiet mics sit well under -42 dBFS
/// (the first gate skipped their lines), and Silero in the worker rejects what isn't speech.
const LOUD: f32 = 0.003;
/// A pause this long ends an utterance (600 ms).
const PAUSE: usize = 30;
/// Utterances are cut at 15 s even without a pause.
const LONGEST: usize = 750;
/// Fewer sounding frames than this (160 ms) is a click, not speech.
const SHORTEST: usize = 8;
/// Audio kept from just before speech starts (200 ms).
const PREROLL: usize = 10;

pub struct Utterance {
    pub pcm: Vec<f32>,
    /// unix seconds when it started
    pub at: i64,
}

#[derive(Default)]
pub struct Segmenter {
    buf: Vec<f32>,
    preroll: std::collections::VecDeque<Vec<f32>>,
    frames: usize,
    loud: usize,
    quiet_tail: usize,
    at: i64,
}

fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl Segmenter {
    /// One 20 ms frame of decoded audio.
    pub fn push(&mut self, pcm: &[i16]) -> Option<Utterance> {
        let frame: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32).sqrt();
        let loud = rms > LOUD;
        if self.buf.is_empty() {
            if !loud {
                self.preroll.push_back(frame);
                if self.preroll.len() > PREROLL {
                    self.preroll.pop_front();
                }
                return None;
            }
            self.at = now_unix();
            for f in self.preroll.drain(..) {
                self.buf.extend(f);
            }
        }
        self.buf.extend(frame);
        self.frames += 1;
        if loud {
            self.loud += 1;
            self.quiet_tail = 0;
        } else {
            self.quiet_tail += 1;
        }
        if self.quiet_tail >= PAUSE || self.frames >= LONGEST { self.finish() } else { None }
    }

    /// A tick where this speaker sent nothing.
    pub fn silent(&mut self) -> Option<Utterance> {
        if self.buf.is_empty() {
            return None;
        }
        self.quiet_tail += 1;
        if self.quiet_tail >= PAUSE { self.finish() } else { None }
    }

    /// Whatever is buffered, as an utterance now (the session is ending).
    pub fn flush(&mut self) -> Option<Utterance> {
        if self.buf.is_empty() { None } else { self.finish() }
    }

    fn finish(&mut self) -> Option<Utterance> {
        let mut pcm = std::mem::take(&mut self.buf);
        let loud = std::mem::take(&mut self.loud);
        self.frames = 0;
        self.quiet_tail = 0;
        self.preroll.clear();
        if loud < SHORTEST {
            return None;
        }
        // trim trailing quiet down to 200 ms
        let keep_tail = PREROLL * FRAME;
        let mut end = pcm.len();
        while end > keep_tail && pcm[end - FRAME.min(end)..end].iter().all(|s| s.abs() < LOUD) {
            end -= FRAME.min(end);
        }
        pcm.truncate((end + keep_tail).min(pcm.len()));
        Some(Utterance { pcm, at: self.at })
    }
}

pub struct Rx {
    pub session: Arc<Session>,
    pub db: Db,
    pub cache: Arc<Cache>,
}

#[async_trait]
impl EventHandler for Rx {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        let s = &self.session;
        if s.is_ended() {
            return Some(Event::Cancel);
        }
        match ctx {
            EventContext::SpeakingStateUpdate(sp) => {
                if let Some(u) = sp.user_id {
                    s.map_ssrc(sp.ssrc, u.0, &self.db, &self.cache);
                }
            },
            EventContext::VoiceTick(tick) => {
                let paused = s.is_paused();
                let mut done = Vec::new();
                {
                    let mut a = s.audio.lock().unwrap();
                    for (ssrc, data) in &tick.speaking {
                        // unknown speaker: we can't check their opt-out, so their audio is dropped
                        let Some(&user) = a.ssrc_user.get(ssrc) else { continue };
                        if paused || !a.allowed.get(&user).copied().unwrap_or(false) {
                            a.segs.remove(ssrc);
                            continue;
                        }
                        let Some(pcm) = &data.decoded_voice else { continue };
                        if let Some(u) = a.segs.entry(*ssrc).or_default().push(pcm) {
                            done.push((user, u));
                        }
                    }
                    for ssrc in &tick.silent {
                        let user = a.ssrc_user.get(ssrc).copied();
                        if let (Some(user), Some(seg)) = (user, a.segs.get_mut(ssrc))
                            && let Some(u) = seg.silent()
                        {
                            done.push((user, u));
                        }
                    }
                }
                if !done.is_empty() {
                    *s.last_speech.lock().unwrap() = Instant::now();
                }
                for d in done {
                    s.utterance(d);
                }
            },
            EventContext::ClientDisconnect(c) => s.forget_user(c.user_id.0),
            _ => {},
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize) -> Vec<i16> {
        (0..n).map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16).collect()
    }

    #[test]
    fn cuts_at_pauses_and_skips_clicks() {
        let mut s = Segmenter::default();
        let quiet = vec![0i16; FRAME];
        for _ in 0..5 {
            assert!(s.push(&quiet).is_none());
        }
        for _ in 0..50 {
            assert!(s.push(&tone(FRAME)).is_none());
        }
        let mut got = None;
        for _ in 0..PAUSE {
            got = got.or(s.push(&quiet));
        }
        let u = got.expect("an utterance after the pause");
        // 5 preroll frames + 1 s of speech + 200 ms tail
        assert_eq!(u.pcm.len(), (5 + 50 + PREROLL) * FRAME);

        for _ in 0..3 {
            s.push(&tone(FRAME));
        }
        let mut got = None;
        for _ in 0..PAUSE {
            got = got.or(s.silent());
        }
        assert!(got.is_none(), "60 ms is a click, not speech");
    }

    #[test]
    fn quiet_speakers_still_count() {
        // about -46 dBFS: under the old gate, which dropped this speaker entirely
        let quiet_voice: Vec<i16> = (0..FRAME).map(|i| ((i as f32 * 0.05).sin() * 220.0) as i16).collect();
        let mut s = Segmenter::default();
        for _ in 0..20 {
            assert!(s.push(&quiet_voice).is_none());
        }
        assert!(s.flush().is_some());
    }

    #[test]
    fn long_speech_is_cut() {
        let mut s = Segmenter::default();
        let mut n = 0;
        for _ in 0..LONGEST * 2 {
            if s.push(&tone(FRAME)).is_some() {
                n += 1;
            }
        }
        assert_eq!(n, 2);
    }
}
