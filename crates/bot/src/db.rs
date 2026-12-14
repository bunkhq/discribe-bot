//! SQLite storage: settings, opt-outs, colors and message ids. **No transcript text and no audio
//! are ever stored here**; transcripts live only in the Discord messages the bot writes.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    A,
    B,
    C,
    D,
    Off,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Consent {
    OptOut,
    OptIn,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Notice {
    Off,
    Once,
    Every,
}

/// Who can start a session.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Starter {
    /// anyone connected to that voice channel
    Anyone,
    /// people with Manage Channels
    Managers,
}

/// Who can stop or pause a session.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Stopper {
    /// the person who started it, or anyone with Move Members
    Starter,
    /// anyone in the call
    Anyone,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum LogFile {
    Md,
    Txt,
    Off,
}

/// Settings for a server, or overrides for one voice channel. `None` = inherit.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Settings {
    pub format: Option<Format>,
    /// seconds a line stays after its last update; 0 = never
    pub expire_secs: Option<u32>,
    /// delete the session's lines from the live chat when it ends (the log keeps them)
    pub clear_on_end: Option<bool>,
    /// transcribe other bots (music bots, soundboards); off by default
    pub include_bots: Option<bool>,
    /// keep only the last N turns in the chat; 0 = all
    pub keep_last: Option<u32>,
    /// 0 = no log
    pub log_channel: Option<u64>,
    pub log_chat: Option<bool>,
    pub log_file: Option<LogFile>,
    pub consent: Option<Consent>,
    pub notice: Option<Notice>,
    pub silence_min: Option<u32>,
    pub max_hours: Option<u32>,
    pub start: Option<Starter>,
    pub stop: Option<Stopper>,
}

impl Settings {
    /// `self` with every unset field taken from `base`.
    pub fn over(self, base: &Settings) -> Settings {
        Settings {
            format: self.format.or(base.format),
            expire_secs: self.expire_secs.or(base.expire_secs),
            clear_on_end: self.clear_on_end.or(base.clear_on_end),
            include_bots: self.include_bots.or(base.include_bots),
            keep_last: self.keep_last.or(base.keep_last),
            log_channel: self.log_channel.or(base.log_channel),
            log_chat: self.log_chat.or(base.log_chat),
            log_file: self.log_file.or(base.log_file),
            consent: self.consent.or(base.consent),
            notice: self.notice.or(base.notice),
            silence_min: self.silence_min.or(base.silence_min),
            max_hours: self.max_hours.or(base.max_hours),
            start: self.start.or(base.start),
            stop: self.stop.or(base.stop),
        }
    }
    pub fn format(&self) -> Format {
        self.format.unwrap_or(Format::A)
    }
    pub fn expire_secs(&self) -> u32 {
        self.expire_secs.unwrap_or(30)
    }
    pub fn clear_on_end(&self) -> bool {
        self.clear_on_end.unwrap_or(false)
    }
    pub fn include_bots(&self) -> bool {
        self.include_bots.unwrap_or(false)
    }
    pub fn keep_last(&self) -> u32 {
        self.keep_last.unwrap_or(0)
    }
    pub fn log_channel(&self) -> Option<u64> {
        self.log_channel.filter(|c| *c != 0)
    }
    pub fn log_chat(&self) -> bool {
        self.log_chat.unwrap_or(true)
    }
    pub fn log_file(&self) -> LogFile {
        self.log_file.unwrap_or(LogFile::Md)
    }
    pub fn consent(&self) -> Consent {
        self.consent.unwrap_or(Consent::OptOut)
    }
    pub fn notice(&self) -> Notice {
        self.notice.unwrap_or(Notice::Once)
    }
    pub fn silence_min(&self) -> u32 {
        self.silence_min.unwrap_or(30).clamp(5, 120)
    }
    pub fn max_hours(&self) -> u32 {
        self.max_hours.unwrap_or(4).clamp(1, 12)
    }
    pub fn start(&self) -> Starter {
        self.start.unwrap_or(Starter::Anyone)
    }
    pub fn stop(&self) -> Stopper {
        self.stop.unwrap_or(Stopper::Starter)
    }
}

/// A user's own consent choices, as stored. `Some(true)` = opted in, `Some(false)` = opted out.
///
/// The latest choice wins: a choice for every server wipes the person's per-server choices
/// (see `Db::set_consent`), so any per-server choice still stored was made after it and applies
/// to that one server. With no choice at all, the server's consent mode decides. No admin
/// setting can override a person's own opt-out; admins can only exclude more (the ignore list).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UserConsent {
    pub everywhere: Option<bool>,
    /// this server
    pub here: Option<bool>,
}

impl UserConsent {
    /// The person's own choice that applies in this server, if they made one.
    pub fn choice(&self) -> Option<bool> {
        self.here.or(self.everywhere)
    }

    /// Whether this person may be transcribed in a server with this consent mode.
    pub fn allows(&self, mode: Consent) -> bool {
        self.choice().unwrap_or(mode == Consent::OptOut)
    }
}

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let c = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        c.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS guild_config (guild_id INTEGER PRIMARY KEY, json TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS channel_override (channel_id INTEGER PRIMARY KEY, guild_id INTEGER NOT NULL, json TEXT NOT NULL);
             -- guild_id 0 = every server. state: 0 = opted out, 1 = opted in
             CREATE TABLE IF NOT EXISTS consent (user_id INTEGER NOT NULL, guild_id INTEGER NOT NULL, state INTEGER NOT NULL, PRIMARY KEY (user_id, guild_id));
             CREATE TABLE IF NOT EXISTS user_pref (user_id INTEGER PRIMARY KEY, color INTEGER);
             CREATE TABLE IF NOT EXISTS avatar_color (avatar TEXT PRIMARY KEY, rgb INTEGER NOT NULL);
             -- people an admin told Discribe to ignore in one server (not an opt-out: it's the server's choice)
             CREATE TABLE IF NOT EXISTS ignored (guild_id INTEGER NOT NULL, user_id INTEGER NOT NULL, PRIMARY KEY (guild_id, user_id));
             CREATE TABLE IF NOT EXISTS notice_seen (guild_id INTEGER NOT NULL, user_id INTEGER NOT NULL, PRIMARY KEY (guild_id, user_id));
             -- the bot's own live-chat messages that expire; ids only
             CREATE TABLE IF NOT EXISTS bot_message (channel_id INTEGER NOT NULL, message_id INTEGER PRIMARY KEY, delete_at INTEGER NOT NULL);",
        )?;
        Ok(Db(Arc::new(Mutex::new(c))))
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let c = self.0.lock().unwrap();
        Ok(f(&c)?)
    }

    fn json(&self, sql: &str, id: u64) -> Settings {
        self.with(|c| c.query_row(sql, [id as i64], |r| r.get::<_, String>(0)).optional())
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    }

    pub fn guild_settings(&self, guild: u64) -> Settings {
        self.json("SELECT json FROM guild_config WHERE guild_id = ?1", guild)
    }

    pub fn channel_settings(&self, channel: u64) -> Settings {
        self.json("SELECT json FROM channel_override WHERE channel_id = ?1", channel)
    }

    /// Channel overrides on top of the server's settings.
    pub fn effective(&self, guild: u64, channel: u64) -> Settings {
        self.channel_settings(channel).over(&self.guild_settings(guild))
    }

    pub fn set_guild_settings(&self, guild: u64, s: &Settings) -> Result<()> {
        let j = serde_json::to_string(s)?;
        self.with(|c| c.execute("INSERT INTO guild_config (guild_id, json) VALUES (?1, ?2) ON CONFLICT(guild_id) DO UPDATE SET json = ?2", params![guild as i64, j]))?;
        Ok(())
    }

    pub fn set_channel_settings(&self, guild: u64, channel: u64, s: &Settings) -> Result<()> {
        let j = serde_json::to_string(s)?;
        self.with(|c| c.execute("INSERT INTO channel_override (channel_id, guild_id, json) VALUES (?1, ?2, ?3) ON CONFLICT(channel_id) DO UPDATE SET json = ?3", params![channel as i64, guild as i64, j]))?;
        Ok(())
    }

    pub fn consent(&self, user: u64, guild: u64) -> UserConsent {
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT guild_id, state FROM consent WHERE user_id = ?1 AND guild_id IN (0, ?2)")?;
            let rows = q.query_map(params![user as i64, guild as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            let mut out = UserConsent::default();
            for row in rows {
                match row? {
                    (0, s) => out.everywhere = Some(s == 1),
                    (_, s) => out.here = Some(s == 1),
                }
            }
            Ok(out)
        })
        .unwrap_or(UserConsent { everywhere: Some(false), here: Some(false) }) // can't read it: treat as opted out
    }

    /// `guild` 0 = every server. `state` None clears that choice. A choice for every server
    /// replaces all of the person's per-server choices, in one transaction.
    pub fn set_consent(&self, user: u64, guild: u64, state: Option<bool>) -> Result<()> {
        self.with(|c| {
            let tx = c.unchecked_transaction()?;
            if guild == 0 && state.is_some() {
                tx.execute("DELETE FROM consent WHERE user_id = ?1", params![user as i64])?;
            }
            match state {
                Some(s) => tx.execute("INSERT INTO consent (user_id, guild_id, state) VALUES (?1, ?2, ?3) ON CONFLICT(user_id, guild_id) DO UPDATE SET state = ?3", params![user as i64, guild as i64, s as i64])?,
                None => tx.execute("DELETE FROM consent WHERE user_id = ?1 AND guild_id = ?2", params![user as i64, guild as i64])?,
            };
            tx.commit()
        })?;
        Ok(())
    }

    pub fn user_color(&self, user: u64) -> Option<u32> {
        self.with(|c| c.query_row("SELECT color FROM user_pref WHERE user_id = ?1", [user as i64], |r| r.get::<_, Option<i64>>(0)).optional())
            .ok()
            .flatten()
            .flatten()
            .map(|v| v as u32)
    }

    pub fn set_user_color(&self, user: u64, color: Option<u32>) -> Result<()> {
        self.with(|c| match color {
            Some(v) => c.execute("INSERT INTO user_pref (user_id, color) VALUES (?1, ?2) ON CONFLICT(user_id) DO UPDATE SET color = ?2", params![user as i64, v as i64]),
            None => c.execute("DELETE FROM user_pref WHERE user_id = ?1", [user as i64]),
        })?;
        Ok(())
    }

    pub fn avatar_color(&self, avatar: &str) -> Option<u32> {
        self.with(|c| c.query_row("SELECT rgb FROM avatar_color WHERE avatar = ?1", [avatar], |r| r.get::<_, i64>(0)).optional()).ok().flatten().map(|v| v as u32)
    }

    pub fn set_avatar_color(&self, avatar: &str, rgb: u32) {
        let _ = self.with(|c| c.execute("INSERT OR REPLACE INTO avatar_color (avatar, rgb) VALUES (?1, ?2)", params![avatar, rgb as i64]));
    }

    /// True the first time it is called for this person in this server.
    pub fn first_notice(&self, guild: u64, user: u64) -> bool {
        self.with(|c| c.execute("INSERT OR IGNORE INTO notice_seen (guild_id, user_id) VALUES (?1, ?2)", params![guild as i64, user as i64])).map(|n| n == 1).unwrap_or(false)
    }

    pub fn expire_at(&self, channel: u64, message: u64, delete_at: i64) {
        let _ = self.with(|c| c.execute("INSERT OR REPLACE INTO bot_message (channel_id, message_id, delete_at) VALUES (?1, ?2, ?3)", params![channel as i64, message as i64, delete_at]));
    }

    /// Everything still waiting to expire in this channel goes now.
    pub fn expire_channel_now(&self, channel: u64, now: i64) {
        let _ = self.with(|c| c.execute("UPDATE bot_message SET delete_at = ?2 WHERE channel_id = ?1 AND delete_at > ?2", params![channel as i64, now]));
    }

    pub fn is_ignored(&self, guild: u64, user: u64) -> bool {
        self.with(|c| c.query_row("SELECT 1 FROM ignored WHERE guild_id = ?1 AND user_id = ?2", params![guild as i64, user as i64], |_| Ok(())).optional())
            .map(|r| r.is_some())
            .unwrap_or(true) // can't read it: leave them out
    }

    pub fn set_ignored(&self, guild: u64, user: u64, ignored: bool) -> Result<()> {
        self.with(|c| {
            if ignored {
                c.execute("INSERT OR IGNORE INTO ignored (guild_id, user_id) VALUES (?1, ?2)", params![guild as i64, user as i64])
            } else {
                c.execute("DELETE FROM ignored WHERE guild_id = ?1 AND user_id = ?2", params![guild as i64, user as i64])
            }
        })?;
        Ok(())
    }

    pub fn ignored_list(&self, guild: u64) -> Vec<u64> {
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT user_id FROM ignored WHERE guild_id = ?1 LIMIT 100")?;
            let rows = q.query_map([guild as i64], |r| Ok(r.get::<_, i64>(0)? as u64))?;
            rows.collect()
        })
        .unwrap_or_default()
    }

    pub fn forget_message(&self, message: u64) {
        let _ = self.with(|c| c.execute("DELETE FROM bot_message WHERE message_id = ?1", [message as i64]));
    }

    /// Messages whose time is up: (channel, message).
    pub fn due(&self, now: i64) -> Vec<(u64, u64)> {
        self.with(|c| {
            let mut q = c.prepare_cached("SELECT channel_id, message_id FROM bot_message WHERE delete_at <= ?1 LIMIT 50")?;
            let rows = q.query_map([now], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)))?;
            rows.collect()
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_choice_beats_server_mode() {
        for mode in [Consent::OptOut, Consent::OptIn] {
            // an opt-out holds whatever the server's mode
            assert!(!UserConsent { everywhere: None, here: Some(false) }.allows(mode));
            assert!(!UserConsent { everywhere: Some(false), here: None }.allows(mode));
            // so does an opt-in, made by the person themselves
            assert!(UserConsent { everywhere: None, here: Some(true) }.allows(mode));
            assert!(UserConsent { everywhere: Some(true), here: None }.allows(mode));
            // a server choice made after the global one applies to that server
            assert!(!UserConsent { everywhere: Some(true), here: Some(false) }.allows(mode));
            assert!(UserConsent { everywhere: Some(false), here: Some(true) }.allows(mode));
        }
        // no choice: the server's mode decides
        assert!(UserConsent::default().allows(Consent::OptOut));
        assert!(!UserConsent::default().allows(Consent::OptIn));
    }

    #[test]
    fn global_choice_replaces_server_choices() {
        let db = Db::open(&std::env::temp_dir().join(format!("discribe-consent-{}.db", std::process::id()))).unwrap();
        db.set_consent(1, 2, Some(true)).unwrap();
        db.set_consent(1, 3, Some(false)).unwrap();
        // opting out everywhere wipes the opt-in for server 2
        db.set_consent(1, 0, Some(false)).unwrap();
        assert_eq!(db.consent(1, 2), UserConsent { everywhere: Some(false), here: None });
        assert!(!db.consent(1, 2).allows(Consent::OptOut));
        // a later choice for one server applies there only
        db.set_consent(1, 2, Some(true)).unwrap();
        assert!(db.consent(1, 2).allows(Consent::OptIn));
        assert!(!db.consent(1, 4).allows(Consent::OptOut));
        // opting in everywhere wipes it again, including the old opt-out for server 3
        db.set_consent(1, 0, Some(true)).unwrap();
        assert_eq!(db.consent(1, 3), UserConsent { everywhere: Some(true), here: None });
        assert!(db.consent(1, 3).allows(Consent::OptIn));
        // someone else is untouched
        db.set_consent(9, 2, Some(false)).unwrap();
        db.set_consent(1, 0, Some(false)).unwrap();
        assert_eq!(db.consent(9, 2).here, Some(false));
    }

    #[test]
    fn channel_overrides_win() {
        let guild = Settings { format: Some(Format::B), expire_secs: Some(600), ..Default::default() };
        let chan = Settings { format: Some(Format::D), ..Default::default() };
        let e = chan.over(&guild);
        assert_eq!(e.format(), Format::D);
        assert_eq!(e.expire_secs(), 600);
        assert_eq!(e.keep_last(), 0);
        // defaults: temporary lines, bots ignored, lines kept after the session
        let d = Settings::default();
        assert_eq!(d.expire_secs(), 30);
        assert!(!d.include_bots());
        assert!(!d.clear_on_end());
    }

    #[test]
    fn roundtrip() {
        let db = Db::open(&std::env::temp_dir().join(format!("discribe-test-{}.db", std::process::id()))).unwrap();
        db.set_consent(1, 2, Some(false)).unwrap();
        assert!(!db.consent(1, 2).allows(Consent::OptOut));
        assert!(db.consent(1, 3).allows(Consent::OptOut));
        db.set_consent(1, 0, Some(false)).unwrap();
        assert!(!db.consent(1, 3).allows(Consent::OptOut));
        db.set_consent(1, 0, None).unwrap();
        db.set_consent(1, 2, None).unwrap();
        assert!(db.consent(1, 2).allows(Consent::OptOut));
        assert!(db.first_notice(5, 6));
        assert!(!db.first_notice(5, 6));
        assert!(!db.is_ignored(5, 7));
        db.set_ignored(5, 7, true).unwrap();
        assert!(db.is_ignored(5, 7) && !db.is_ignored(6, 7));
        assert_eq!(db.ignored_list(5), vec![7]);
        db.set_ignored(5, 7, false).unwrap();
        assert!(!db.is_ignored(5, 7));
    }
}
