//! Message bodies for every format and card, as Discord JSON (see prototypes/embeds.html).

use crate::db::Format;
use crate::people::Person;
use serde_json::{Value, json};

pub const RED: u32 = 0xf23f43;
pub const GREY: u32 = 0x4e5058;
const IS_COMPONENTS_V2: u64 = 1 << 15;
pub const EPHEMERAL: u64 = 1 << 6;

/// One speaker turn: consecutive lines from the same person.
#[derive(Clone, Debug)]
pub struct Turn {
    pub who: Person,
    pub lines: Vec<String>,
    /// unix seconds of the first line
    pub at: i64,
    /// unix seconds of the latest line
    pub last: i64,
    /// unix seconds when it disappears, if lines expire
    pub vanishes: Option<i64>,
}

impl Turn {
    pub fn chars(&self) -> usize {
        self.lines.iter().map(|l| l.len() + 3).sum()
    }
}

/// Escapes markdown so a transcript line is shown as said. Mentions can't ping (the bot sends
/// every message with mentions disabled), but `<`/`>` are escaped too so nothing renders as one.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for (i, c) in s.chars().enumerate() {
        if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '<' | '>' | '[' | ']') || (i == 0 && matches!(c, '#' | '-')) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Live-chat body for one turn in format A (Turns) or C (Cards).
pub fn turn(format: Format, t: &Turn) -> Value {
    let mut text = t.lines.iter().map(|l| esc(l)).collect::<Vec<_>>().join("\n");
    if let Some(v) = t.vanishes {
        text.push_str(&format!("\n-# Deleted <t:{v}:R>"));
    }
    match format {
        Format::C => json!({
            "flags": IS_COMPONENTS_V2,
            "components": [{
                "type": 17,
                "accent_color": t.who.color,
                "components": [{
                    "type": 9,
                    "components": [{ "type": 10, "content": format!("**{}** <t:{}:t>\n{text}", esc(&t.who.name), t.at) }],
                    "accessory": { "type": 11, "media": { "url": t.who.avatar } }
                }]
            }]
        }),
        _ => json!({
            "embeds": [{
                "color": t.who.color,
                "author": { "name": t.who.name, "icon_url": t.who.avatar },
                "description": text,
            }]
        }),
    }
}

/// A compact embed for formats B (Stack) and D (Live board).
pub fn tight(t: &Turn) -> Value {
    json!({
        "color": t.who.color,
        "description": format!("**{}**: {}", esc(&t.who.name), t.lines.iter().map(|l| esc(l)).collect::<Vec<_>>().join(" ")),
    })
}

pub fn stack(turns: &[Turn], vanishes: Option<i64>) -> Value {
    let mut body = json!({ "embeds": turns.iter().map(tight).collect::<Vec<_>>() });
    if let Some(v) = vanishes {
        body["content"] = json!(format!("-# Deleted <t:{v}:R>"));
    }
    body
}

pub fn board(turns: &[Turn], live: bool) -> Value {
    let head = if live { "**Live transcript**" } else { "**Transcript ended**" };
    let content = format!("{head} (last {} {})", turns.len(), if turns.len() == 1 { "turn" } else { "turns" });
    json!({ "content": content, "embeds": turns.iter().map(tight).collect::<Vec<_>>() })
}

/// What the start card says. Kept by the session so the card can be redrawn when the log
/// setting changes mid-call, and closed when it ends.
#[derive(Clone, Debug)]
pub struct StartInfo {
    pub channel: String,
    pub starter: u64,
    pub expire_secs: u32,
    pub keep_last: u32,
    pub clear_on_end: bool,
    /// the transcript goes to a log in this server (which channel is never shown here)
    pub logged: bool,
    pub left_out: usize,
    pub opt_in: bool,
    pub deafened: bool,
}

/// Small-print facts under a card, one short bullet per line.
fn bullets(items: &[String]) -> String {
    items.iter().map(|i| format!("-# • {i}")).collect::<Vec<_>>().join("\n")
}

fn lifetime(s: &StartInfo) -> Vec<String> {
    let mut v = vec![];
    match s.expire_secs {
        0 if s.clear_on_end => v.push("Lines are deleted when transcription ends".to_string()),
        0 if s.keep_last == 0 => v.push("Lines stay in this chat".to_string()),
        0 => {},
        t => v.push(format!("Lines are deleted after {}", span(t))),
    }
    if s.keep_last > 0 {
        v.push(format!("Only the last {} turns stay", s.keep_last));
    }
    v
}

fn logged(logged: bool, live: bool) -> &'static str {
    match (logged, live) {
        (true, true) => "Transcript will be logged in this server",
        (true, false) => "Transcript was logged in this server",
        (false, true) => "Transcript won't be saved",
        (false, false) => "Transcript wasn't saved",
    }
}

/// The start card. A classic embed with buttons (not Components V2) so button clicks parse in
/// serenity 0.12.
pub fn start_card(s: &StartInfo) -> Value {
    let consent = if s.opt_in {
        "Only people who opt in are transcribed. Press **Transcribe me** below to opt in."
    } else {
        "Don't want to be transcribed? Press **Don't transcribe me** below."
    };
    let mut notes = lifetime(s);
    notes.push(logged(s.logged, true).into());
    match s.left_out {
        0 => {},
        1 => notes.push("1 person in this call isn't transcribed".into()),
        n => notes.push(format!("{n} people in this call aren't transcribed")),
    }
    notes.push("I'm in the call, so end-to-end encryption doesn't hide it from me".into());
    let mut desc = format!(
        "<@{}> started live transcription. What people say in this call is posted here as text.\n{consent}\n{}",
        s.starter,
        bullets(&notes)
    );
    if s.deafened {
        desc.push_str("\n**I'm server-deafened, so I can't hear anyone.** Undeafen me to start transcribing.");
    }
    json!({
        "embeds": [{ "color": RED, "title": format!("Transcribing {}", s.channel), "description": desc }],
        "components": [{ "type": 1, "components": [consent_button(s.opt_in), { "type": 2, "style": 4, "label": "Stop", "custom_id": "dsc:stop" }]}]
    })
}

pub fn start_card_closed(s: &StartInfo) -> Value {
    json!({
        "embeds": [{
            "color": GREY,
            "title": format!("Transcribed {}", s.channel),
            "description": format!("<@{}> started this transcription. It has ended.\n-# {}.", s.starter, logged(s.logged, false)),
        }],
        "components": []
    })
}

pub struct EndInfo<'a> {
    pub reason: &'a str,
    pub secs: u64,
    pub speakers: Vec<String>,
    pub lines: usize,
    pub logged: bool,
}

pub fn end_card(e: &EndInfo) -> Value {
    let lines = if e.lines == 1 { "1 line".to_string() } else { format!("{} lines", e.lines) };
    let mut stats = vec![format!("Ran for {}, {lines}", duration(e.secs))];
    stats.push(if e.speakers.is_empty() {
        "Nobody spoke".to_string()
    } else {
        format!("Speakers: {}", esc(&e.speakers.join(", ")).chars().take(1000).collect::<String>())
    });
    if e.logged {
        stats.push(logged(true, false).into());
    }
    json!({ "embeds": [{ "color": GREY, "title": "Transcription ended", "description": format!("{}\n{}", e.reason, bullets(&stats)) }]})
}

/// "Don't transcribe me" in opt-out servers, "Transcribe me" in opt-in ones.
fn consent_button(opt_in: bool) -> Value {
    if opt_in {
        json!({ "type": 2, "style": 2, "label": "Transcribe me", "custom_id": "dsc:optin" })
    } else {
        json!({ "type": 2, "style": 2, "label": "Don't transcribe me", "custom_id": "dsc:optout" })
    }
}

pub fn join_notice(user: u64, opt_in: bool) -> Value {
    let what = if opt_in {
        "This call is transcribed for people who opt in. Press **Transcribe me** to opt in."
    } else {
        "This call is being transcribed. Press **Don't transcribe me** if you don't want to be."
    };
    json!({
        "content": format!("-# <@{user}> {what}"),
        // the one message that pings: the person who just joined has to notice it
        "allowed_mentions": { "parse": [], "users": [user.to_string()] },
        "components": [{ "type": 1, "components": [consent_button(opt_in)] }]
    })
}

pub fn log_card(channel: &str, started: i64, live: bool, summary: &str) -> Value {
    json!({ "embeds": [{
        "color": if live { RED } else { GREY },
        "title": session_name(channel, started),
        "description": summary,
    }]})
}

/// "General VC 1, 2026-12-14 18:02 UTC": the log card title, thread name and file heading.
pub fn session_name(channel: &str, started: i64) -> String {
    format!("{channel}, {}", utc(started))
}

pub fn ephemeral(text: impl Into<String>) -> Value {
    json!({ "content": text.into(), "flags": EPHEMERAL })
}

/// "30 seconds", "1 minute", "90 seconds", "5 minutes", "2 hours".
pub fn span(secs: u32) -> String {
    match secs {
        1 => "1 second".into(),
        s if s < 60 || (s < 3600 && s % 60 != 0) => format!("{s} seconds"),
        3600 => "1 hour".into(),
        s if s % 3600 == 0 => format!("{} hours", s / 3600),
        s if s % 60 == 0 => minutes(s / 60),
        s => format!("{s} seconds"),
    }
}

pub fn minutes(m: u32) -> String {
    match m {
        1 => "1 minute".into(),
        m if m % 60 == 0 && m >= 120 => format!("{} hours", m / 60),
        60 => "1 hour".into(),
        m => format!("{m} minutes"),
    }
}

pub fn duration(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// "2026-12-14 21:04 UTC" (thread names can't hold Discord timestamps).
pub fn utc(unix: i64) -> String {
    let (y, mo, d) = civil(unix.div_euclid(86_400));
    let s = unix.rem_euclid(86_400);
    format!("{y}-{mo:02}-{d:02} {:02}:{:02} UTC", s / 3600, s % 3600 / 60)
}

pub fn hms(unix: i64) -> String {
    let s = unix.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

/// Days since 1970-01-01 to (year, month, day), Howard Hinnant's algorithm.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn display_format(f: Format) -> &'static str {
    match f {
        Format::A => "A (Turns)",
        Format::B => "B (Stack)",
        Format::C => "C (Cards)",
        Format::D => "D (Live board)",
        Format::Off => "off (log only)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> Person {
        Person { id: 1, name: "mara".into(), avatar: "https://x/a.png".into(), color: 0x123456 }
    }

    #[test]
    fn escapes_markdown_and_mentions() {
        assert_eq!(esc("*hi* <@1>"), "\\*hi\\* \\<@1\\>");
        assert_eq!(esc("# not a heading"), "\\# not a heading");
        assert_eq!(esc("a - b"), "a - b");
    }

    #[test]
    fn spans() {
        assert_eq!(span(30), "30 seconds");
        assert_eq!(span(60), "1 minute");
        assert_eq!(span(90), "90 seconds");
        assert_eq!(span(300), "5 minutes");
        assert_eq!(span(3600), "1 hour");
        assert_eq!(span(7200), "2 hours");
        assert_eq!(span(5400), "90 minutes");
    }

    #[test]
    fn dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_797_261_542), "2026-12-14 15:19 UTC");
        assert_eq!(hms(1_797_261_542), "15:19:02");
    }

    #[test]
    fn formats() {
        let t = Turn { who: person(), lines: vec!["one".into(), "two".into()], at: 10, last: 12, vanishes: Some(70) };
        let a = turn(Format::A, &t);
        assert_eq!(a["embeds"][0]["color"], 0x123456);
        assert_eq!(a["embeds"][0]["description"], "one\ntwo\n-# Deleted <t:70:R>");
        let c = turn(Format::C, &t);
        assert_eq!(c["flags"], IS_COMPONENTS_V2);
        assert_eq!(c["components"][0]["accent_color"], 0x123456);
        assert_eq!(tight(&t)["description"], "**mara**: one two");
        assert_eq!(board(std::slice::from_ref(&t), true)["embeds"].as_array().unwrap().len(), 1);
    }

    /// The user asked for no `·` dividers, and cards must never name or link the log channel.
    #[test]
    fn cards_hide_the_log_and_skip_dividers() {
        let s = StartInfo {
            channel: "General".into(),
            starter: 7,
            expire_secs: 30,
            keep_last: 0,
            clear_on_end: false,
            logged: true,
            left_out: 2,
            opt_in: false,
            deafened: false,
        };
        let e = EndInfo { reason: "Stopped by <@7>.", secs: 90, speakers: vec!["mara".into()], lines: 3, logged: true };
        for v in [start_card(&s), start_card_closed(&s), end_card(&e), join_notice(7, false), board(&[], false)] {
            let text = v.to_string();
            assert!(!text.contains('·'), "{text}");
            assert!(!text.contains("<#") && !text.contains("discord.com/channels"), "{text}");
        }
        assert!(start_card(&s).to_string().contains("will be logged in this server"));
        // the join notice pings only the person who joined; nothing else pings anyone
        assert_eq!(join_notice(7, false)["allowed_mentions"], json!({ "parse": [], "users": ["7"] }));
        assert!(start_card(&s).get("allowed_mentions").is_none());
        assert!(end_card(&e).to_string().contains("was logged in this server"));
    }
}
