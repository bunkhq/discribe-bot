//! Slash commands and buttons. `/discribe` is for everyone; `/discribe-admin` needs Manage Server
//! by default (admins can re-scope both under Server Settings › Integrations). All replies are
//! ephemeral, in the server: the bot never DMs.
//!
//! `/discribe-admin set` is a group with one subcommand per setting, so Discord shows each
//! setting's own choices, channel picker or number range instead of a free-text value.

use crate::Bot;
use crate::db::{Consent, Format, LogFile, Notice, Settings, Starter, Stopper};
use crate::discord::{self, Target};
use crate::render::{self, ephemeral};
use crate::session::{self, StartRequest};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use serenity::all::{ChannelId, ChannelType, CommandDataOption, CommandDataOptionValue, CommandInteraction, ComponentInteraction, GuildId, Permissions, UserId};
use std::sync::Arc;
use tracing::warn;

const REPLY: u8 = 4;
const DEFER: u8 = 5;

/// (key, what it does). Keys are the `set` subcommand names; descriptions max 100 chars.
const SETTINGS: &[(&str, &str)] = &[
    ("format", "How transcript lines appear in the voice channel's chat"),
    ("expire", "How long lines stay in the voice channel's chat before they're deleted"),
    ("keep-last", "How many speaker turns stay in the voice channel's chat"),
    ("clear-on-end", "Delete the lines from the voice channel's chat when transcription ends"),
    ("include-bots", "Also transcribe other bots, like soundboards"),
    ("log-channel", "Text channel where full transcripts are logged"),
    ("log-chat", "Include the voice channel's text messages in the log"),
    ("log-file", "File type of the transcript posted to the log at the end"),
    ("consent", "Transcribe everyone unless they opt out, or only people who opt in"),
    ("join-notice", "Tell people who join a call that it's being transcribed"),
    ("leave-after-silence", "Leave the call after this many minutes without speech"),
    ("max-length", "End transcription after this many hours"),
    ("who-can-start", "Who can start transcription"),
    ("who-can-stop", "Who can stop or pause transcription"),
];

fn choices(list: &[(&str, &str)]) -> Value {
    json!(list.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>())
}

/// The `value` option for one setting.
fn value_option(key: &str) -> Value {
    let pick = |list: &[(&str, &str)]| json!({ "type": 3, "name": "value", "description": "Pick one", "required": true, "choices": choices(list) });
    let number = |lo: u32, hi: u32, what: &str| json!({ "type": 4, "name": "value", "description": what, "required": true, "min_value": lo, "max_value": hi });
    let onoff = || pick(&[("on", "on"), ("off", "off")]);
    match key {
        "format" => pick(&[("Turns (A, default)", "a"), ("Stack (B)", "b"), ("Cards (C)", "c"), ("Live board (D)", "d"), ("Off (log only)", "off")]),
        "expire" => pick(&[
            ("10 seconds", "10s"),
            ("30 seconds (default)", "30s"),
            ("1 minute", "1m"),
            ("5 minutes", "5m"),
            ("15 minutes", "15m"),
            ("1 hour", "1h"),
            ("24 hours", "24h"),
            ("Never", "never"),
        ]),
        "keep-last" => number(0, 100, "Number of turns. 0 keeps all of them"),
        "clear-on-end" | "include-bots" | "log-chat" => onoff(),
        "log-channel" => json!({ "type": 7, "name": "value", "description": "Text channel. Leave empty to turn logging off", "required": false, "channel_types": [0, 5] }),
        "log-file" => pick(&[("Markdown", "md"), ("Plain text", "txt"), ("Off", "off")]),
        "consent" => pick(&[("Opt-out: everyone unless they opt out (default)", "opt-out"), ("Opt-in: only people who opt in", "opt-in")]),
        "join-notice" => pick(&[("Once per person (default)", "once"), ("Every session", "every"), ("Off", "off")]),
        "leave-after-silence" => number(5, 120, "Minutes, 5 to 120 (default 30)"),
        "max-length" => number(1, 12, "Hours, 1 to 12 (default 4)"),
        "who-can-start" => pick(&[("Anyone in the call (default)", "anyone"), ("Only people with Manage Channels", "managers")]),
        "who-can-stop" => pick(&[("Whoever started it, plus Move Members (default)", "starter"), ("Anyone in the call", "anyone")]),
        _ => unreachable!("every setting has a value option"),
    }
}

pub fn definitions() -> Value {
    let voice = |name: &str, what: &str| json!({ "type": 7, "name": name, "description": what, "required": false, "channel_types": [2, 13] });
    let scope = json!({ "type": 3, "name": "where", "description": "This server (default), or every server this bot is in (replaces per-server choices)", "required": false,
        "choices": choices(&[("This server", "here"), ("Every server", "everywhere")]) });
    let sub = |name: &str, description: &str, options: Vec<Value>| json!({ "type": 1, "name": name, "description": description, "options": options });
    let only_in = || voice("voice-channel", "Apply only to this voice channel");
    let set_subs = SETTINGS.iter().map(|(k, d)| sub(k, d, vec![value_option(k), only_in()])).collect::<Vec<_>>();
    let setting = json!({ "type": 3, "name": "setting", "description": "The setting to reset", "required": true,
        "choices": json!(SETTINGS.iter().map(|(k, _)| json!({ "name": k, "value": k })).collect::<Vec<_>>()) });
    json!([
        {
            "name": "discribe", "description": "Live transcription of voice channels", "contexts": [0], "integration_types": [0],
            "options": [
                sub("join", "Start transcribing your voice channel", vec![voice("channel", "A different voice channel to transcribe")]),
                sub("leave", "Stop transcribing and leave the call", vec![]),
                sub("pause", "Pause transcription without leaving the call", vec![]),
                sub("resume", "Resume a paused transcription", vec![]),
                sub("optout", "Stop Discribe from transcribing you", vec![scope.clone()]),
                sub("optin", "Let Discribe transcribe you", vec![scope]),
                sub("me", "See your Discribe settings and what it stores about you", vec![]),
                sub("color", "Set the color of your transcript lines", vec![json!({ "type": 3, "name": "value", "description": "A hex color like #ff8800, or auto to match your avatar", "required": true })]),
            ]
        },
        {
            "name": "discribe-admin", "description": "Manage Discribe in this server", "contexts": [0], "integration_types": [0],
            "default_member_permissions": Permissions::MANAGE_GUILD.bits().to_string(),
            "options": [
                sub("settings", "Show Discribe's settings", vec![voice("channel", "Show one voice channel's settings instead")]),
                { "type": 2, "name": "set", "description": "Change a Discribe setting", "options": set_subs },
                sub("reset", "Reset a setting to its default", vec![setting, only_in()]),
                sub("ignore", "Stop transcribing a member in this server (separate from their opt-out)", vec![json!({ "type": 6, "name": "user", "description": "The member", "required": true })]),
                sub("unignore", "Transcribe a member you ignored again", vec![json!({ "type": 6, "name": "user", "description": "The member", "required": true })]),
            ]
        }
    ])
}

struct Opts<'a>(&'a [CommandDataOption]);

impl Opts<'_> {
    fn get(&self, name: &str) -> Option<&CommandDataOptionValue> {
        self.0.iter().find(|o| o.name == name).map(|o| &o.value)
    }
    fn str(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(CommandDataOptionValue::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }
    fn channel(&self, name: &str) -> Option<ChannelId> {
        match self.get(name) {
            Some(CommandDataOptionValue::Channel(c)) => Some(*c),
            _ => None,
        }
    }
    fn user(&self, name: &str) -> Option<UserId> {
        match self.get(name) {
            Some(CommandDataOptionValue::User(u)) => Some(*u),
            _ => None,
        }
    }
    /// A `set` value as text for `set()`: strings as is, numbers, channels as `<#id>`, empty as none.
    fn value(&self) -> String {
        match self.get("value") {
            Some(CommandDataOptionValue::String(s)) => s.clone(),
            Some(CommandDataOptionValue::Integer(n)) => n.to_string(),
            Some(CommandDataOptionValue::Channel(c)) => format!("<#{c}>"),
            _ => "none".into(),
        }
    }
}

/// "30s", "5m", "2h", "90" (seconds), or never/off/0.
fn parse_span(v: &str) -> Result<u32> {
    let v = v.trim();
    if matches!(v, "never" | "off" | "0") {
        return Ok(0);
    }
    let (num, unit) = match v.find(|c: char| !c.is_ascii_digit()) {
        Some(i) => v.split_at(i),
        None => (v, "s"),
    };
    let n: u32 = num.parse().map_err(|_| anyhow!("Use a time like `30s`, `5m` or `2h`, or `never`."))?;
    let secs = match unit.trim() {
        "s" | "sec" | "secs" | "second" | "seconds" => n,
        "m" | "min" | "mins" | "minute" | "minutes" => n.saturating_mul(60),
        "h" | "hr" | "hour" | "hours" => n.saturating_mul(3600),
        _ => bail!("Use a time like `30s`, `5m` or `2h`, or `never`."),
    };
    if !(5..=86_400).contains(&secs) {
        bail!("Pick a time from 5 seconds to 24 hours, or `never`.");
    }
    Ok(secs)
}

async fn ignore(bot: &Bot, guild: GuildId, user: Option<UserId>, on: bool) -> Result<String> {
    let user = user.ok_or_else(|| anyhow!("Pick someone."))?;
    bot.db.set_ignored(guild.get(), user.get(), on)?;
    refresh(bot, Some(guild), user);
    Ok(if on {
        format!("I won't transcribe <@{user}> in this server anymore. This is separate from their own opt-out. Use `/discribe-admin unignore` to undo it.")
    } else {
        format!("I'll transcribe <@{user}> in this server again, unless they opted out themselves.")
    })
}

pub async fn command(bot: &Arc<Bot>, c: &CommandInteraction) {
    let Some(guild) = c.guild_id else { return }; // guild-only commands; never answer outside a server
    let Some(top) = c.data.options.first() else { return };
    // `set <setting>` arrives as a group holding one subcommand
    let (sub, opts) = match &top.value {
        CommandDataOptionValue::SubCommand(o) => (top.name.as_str(), o),
        CommandDataOptionValue::SubCommandGroup(inner) => match inner.first() {
            Some(CommandDataOption { name, value: CommandDataOptionValue::SubCommand(o), .. }) => (name.as_str(), o),
            _ => return,
        },
        _ => return,
    };
    let group = matches!(top.value, CommandDataOptionValue::SubCommandGroup(_)).then_some(top.name.as_str());
    let opts = Opts(opts);
    let perms = c.member.as_ref().and_then(|m| m.permissions).unwrap_or_else(Permissions::empty);
    let user = c.user.id;
    let http = bot.http();

    if c.data.name == "discribe" && sub == "join" {
        let target = opts.channel("channel");
        if let Err(e) = discord::reply(&http, c.id, &c.token, DEFER, json!({ "flags": render::EPHEMERAL })).await {
            warn!("defer: {e}");
            return;
        }
        let text = match join(bot, guild, user, perms, target).await {
            Ok(t) => t,
            Err(e) => e.to_string(),
        };
        let _ = discord::edit_reply(&http, &c.token, json!({ "content": text })).await;
        return;
    }

    let answer = match (c.data.name.as_str(), group, sub) {
        ("discribe", None, "leave") => stop(bot, guild, user, perms, Action::Leave).await,
        ("discribe", None, "pause") => stop(bot, guild, user, perms, Action::Pause).await,
        ("discribe", None, "resume") => stop(bot, guild, user, perms, Action::Resume).await,
        ("discribe", None, "optout") => opt_out(bot, guild, user, opts.str("where") == Some("everywhere")).await,
        ("discribe", None, "optin") => opt_in(bot, guild, user, opts.str("where") == Some("everywhere")).await,
        ("discribe", None, "me") => Ok(me(bot, guild, user)),
        ("discribe", None, "color") => color(bot, user, opts.str("value").unwrap_or_default()).await,
        ("discribe-admin", None, "settings") => Ok(show_settings(bot, guild, opts.channel("channel"))),
        ("discribe-admin", Some("set"), key) => set(bot, guild, key, Some(&opts.value()), opts.channel("voice-channel")).map(|t| live_log(bot, guild, opts.channel("voice-channel"), key, t)),
        ("discribe-admin", None, "reset") => {
            let key = opts.str("setting").unwrap_or_default();
            set(bot, guild, key, None, opts.channel("voice-channel")).map(|t| live_log(bot, guild, opts.channel("voice-channel"), key, t))
        },
        ("discribe-admin", None, "ignore") => ignore(bot, guild, opts.user("user"), true).await,
        ("discribe-admin", None, "unignore") => ignore(bot, guild, opts.user("user"), false).await,
        _ => Err(anyhow!("Unknown command. If Discord shows an old version, restart Discord to refresh it.")),
    };
    let text = answer.unwrap_or_else(|e| e.to_string());
    if let Err(e) = discord::reply(&http, c.id, &c.token, REPLY, ephemeral(text)).await {
        warn!("reply: {e}");
    }
}

pub async fn component(bot: &Arc<Bot>, c: &ComponentInteraction) {
    let Some(guild) = c.guild_id else { return };
    let perms = c.member.as_ref().and_then(|m| m.permissions).unwrap_or_else(Permissions::empty);
    let answer = match c.data.custom_id.as_str() {
        "dsc:optout" => opt_out(bot, guild, c.user.id, false).await,
        "dsc:optin" => opt_in(bot, guild, c.user.id, false).await,
        "dsc:stop" => stop(bot, guild, c.user.id, perms, Action::Leave).await,
        _ => return,
    };
    let text = answer.unwrap_or_else(|e| e.to_string());
    if let Err(e) = discord::reply(&bot.http(), c.id, &c.token, REPLY, ephemeral(text)).await {
        warn!("button reply: {e}");
    }
}

fn voice_channel_of(bot: &Bot, guild: GuildId, user: UserId) -> Option<ChannelId> {
    bot.cache().guild(guild)?.voice_states.get(&user)?.channel_id
}

async fn join(bot: &Arc<Bot>, guild: GuildId, user: UserId, perms: Permissions, picked: Option<ChannelId>) -> Result<String> {
    let here = voice_channel_of(bot, guild, user);
    let Some(channel) = picked.or(here) else {
        bail!("Join a voice channel first, or pick one with the `channel` option.");
    };
    let settings = bot.db.effective(guild.get(), channel.get());
    let manager = perms.manage_channels();
    if settings.start() == Starter::Managers && !manager {
        bail!("Only members with Manage Channels can start transcription in this server.");
    }
    if !manager && here != Some(channel) {
        bail!("Join <#{channel}> first to start transcribing it.");
    }
    session::start(bot, StartRequest { guild, channel, starter: user }).await
}

enum Action {
    Leave,
    Pause,
    Resume,
}

async fn stop(bot: &Arc<Bot>, guild: GuildId, user: UserId, perms: Permissions, action: Action) -> Result<String> {
    let Some(s) = bot.sessions.lock().unwrap().get(&guild).cloned() else {
        bail!("Nothing is being transcribed in this server.");
    };
    let in_call = voice_channel_of(bot, guild, user) == Some(s.voice.channel);
    let ok = perms.move_members()
        || match s.settings.stop() {
            Stopper::Starter => user == s.starter,
            Stopper::Anyone => in_call,
        };
    if !ok {
        bail!("Only <@{}>, who started it, or a member with Move Members can do that.", s.starter);
    }
    Ok(match action {
        Action::Leave => {
            let bot = bot.clone();
            let reason = format!("Stopped by <@{user}>.");
            tokio::spawn(async move { session::end(&bot, &s, &reason).await });
            "Stopping transcription.".into()
        },
        Action::Pause => {
            session::set_paused(bot, &s, true).await;
            "Paused. Use `/discribe resume` to continue.".into()
        },
        Action::Resume => {
            session::set_paused(bot, &s, false).await;
            "Transcription resumed.".into()
        },
    })
}

/// Applies a consent change to every live session it affects.
fn refresh(bot: &Bot, guild: Option<GuildId>, user: UserId) {
    for s in session::all(bot) {
        if guild.is_none_or(|g| g == s.guild) {
            s.refresh_consent(user.get(), &bot.db, &bot.cache());
        }
    }
}

/// Your latest choice wins: one for every server replaces your per-server ones, and one for
/// this server applies here only (see `db::UserConsent`).
async fn choose(bot: &Bot, guild: GuildId, user: UserId, everywhere: bool, opt_in: bool) -> Result<String> {
    bot.db.set_consent(user.get(), if everywhere { 0 } else { guild.get() }, Some(opt_in))?;
    refresh(bot, (!everywhere).then_some(guild), user);
    Ok(match (everywhere, opt_in) {
        (true, false) => "Done. This bot won't transcribe you in any of its servers. This replaces choices you made in single servers.".into(),
        (true, true) => "Done. This bot will transcribe you in all of its servers, including opt-in ones. This replaces choices you made in single servers.".into(),
        (false, false) => "Done. You won't be transcribed in this server. Use `/discribe optin` to undo it.".into(),
        (false, true) => "Done. You'll be transcribed in this server. Use `/discribe optout` to undo it.".into(),
    })
}

async fn opt_out(bot: &Bot, guild: GuildId, user: UserId, everywhere: bool) -> Result<String> {
    choose(bot, guild, user, everywhere, false).await
}

async fn opt_in(bot: &Bot, guild: GuildId, user: UserId, everywhere: bool) -> Result<String> {
    choose(bot, guild, user, everywhere, true).await
}

fn me(bot: &Bot, guild: GuildId, user: UserId) -> String {
    let c = bot.db.consent(user.get(), guild.get());
    let mode = bot.db.guild_settings(guild.get()).consent();
    let state = if bot.db.is_ignored(guild.get(), user.get()) {
        "A server admin set Discribe to ignore you, so you aren't transcribed in this server."
    } else {
        match (c.here, c.everywhere) {
            (Some(false), _) => "You opted out in this server.",
            (Some(true), _) => "You opted in for this server.",
            (None, Some(false)) => "You opted out in every server this bot is in.",
            (None, Some(true)) => "You opted in for every server this bot is in.",
            (None, None) if c.allows(mode) => "You're transcribed in this server. You haven't opted out.",
            (None, None) => "This server only transcribes people who opt in, and you haven't.",
        }
    };
    let color = match bot.db.user_color(user.get()) {
        Some(v) => format!("Your line color is {}, set by you. Use `/discribe color auto` to match your avatar again.", discribe_color::hex(v)),
        None => "Your line color matches your avatar.".into(),
    };
    format!("{state} {color}\n-# • Discribe stores your opt-outs, your color, and whether you've seen the join notice\n-# • It never stores audio or transcripts")
}

async fn color(bot: &Bot, user: UserId, value: &str) -> Result<String> {
    let v = value.trim();
    if v.eq_ignore_ascii_case("auto") {
        bot.db.set_user_color(user.get(), None)?;
        return Ok("Your line color will match your avatar again from the next transcription.".into());
    }
    let hex = v.trim_start_matches('#');
    let rgb = (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten().ok_or_else(|| anyhow!("Use a hex color like `#ff8800`, or `auto`."))?;
    bot.db.set_user_color(user.get(), Some(rgb))?;
    for s in session::all(bot) {
        s.set_color(user.get(), rgb).await;
    }
    Ok(format!("Your line color is now {}.", discribe_color::hex(rgb)))
}

fn show_settings(bot: &Bot, guild: GuildId, channel: Option<ChannelId>) -> String {
    let server = bot.db.guild_settings(guild.get());
    let chan = channel.map(|c| bot.db.channel_settings(c.get())).unwrap_or_default();
    let e = chan.clone().over(&server);
    let mark = |set_here: bool| if set_here { " (set for this channel)" } else { "" };
    let onoff = |b: bool| if b { "on" } else { "off" };
    let lines = [
        format!("**format**: {}{}", render::display_format(e.format()), mark(chan.format.is_some())),
        format!("**expire**: {}{}", if e.expire_secs() == 0 { "never".into() } else { render::span(e.expire_secs()) }, mark(chan.expire_secs.is_some())),
        format!("**keep-last**: {}{}", if e.keep_last() == 0 { "all".into() } else { e.keep_last().to_string() }, mark(chan.keep_last.is_some())),
        format!("**clear-on-end**: {}{}", onoff(e.clear_on_end()), mark(chan.clear_on_end.is_some())),
        format!("**include-bots**: {}{}", onoff(e.include_bots()), mark(chan.include_bots.is_some())),
        format!("**log-channel**: {}{}", e.log_channel().map(|c| format!("<#{c}>")).unwrap_or_else(|| "none".into()), mark(chan.log_channel.is_some())),
        format!("**log-chat**: {}{}", onoff(e.log_chat()), mark(chan.log_chat.is_some())),
        format!("**log-file**: {}{}", match e.log_file() { LogFile::Md => "md", LogFile::Txt => "txt", LogFile::Off => "off" }, mark(chan.log_file.is_some())),
        format!("**consent**: {}{}", if e.consent() == Consent::OptIn { "opt-in" } else { "opt-out" }, mark(chan.consent.is_some())),
        format!("**join-notice**: {}{}", match e.notice() { Notice::Off => "off", Notice::Once => "once", Notice::Every => "every" }, mark(chan.notice.is_some())),
        format!("**leave-after-silence**: {}{}", render::minutes(e.silence_min()), mark(chan.silence_min.is_some())),
        format!("**max-length**: {} hours{}", e.max_hours(), mark(chan.max_hours.is_some())),
        format!("**who-can-start**: {}{}", if e.start() == Starter::Managers { "managers" } else { "anyone" }, mark(chan.start.is_some())),
        format!("**who-can-stop**: {}{}", if e.stop() == Stopper::Anyone { "anyone" } else { "starter" }, mark(chan.stop.is_some())),
    ];
    let head = match channel {
        Some(c) => format!("Settings for <#{c}>"),
        None => "Server settings. Change one with `/discribe-admin set`. Add the `voice-channel` option to change it for one voice channel only.".into(),
    };
    let mut msg = format!("{head}\n{}", lines.join("\n"));
    let ignored = bot.db.ignored_list(guild.get());
    if !ignored.is_empty() {
        msg.push_str(&format!("\n**ignored**: {}", ignored.iter().map(|u| format!("<@{u}>")).collect::<Vec<_>>().join(", ")));
    }
    if !bot.message_content {
        msg.push_str("\n-# The Message Content intent is off for this bot, so the log links to text messages instead of quoting them.");
    }
    msg
}

fn num(v: &str, lo: u32, hi: u32, what: &str) -> Result<u32> {
    match v.trim().parse::<u32>() {
        Ok(n) if (lo..=hi).contains(&n) => Ok(n),
        _ => bail!("{what} must be from {lo} to {hi}."),
    }
}

fn onoff(v: &str) -> Result<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" => Ok(true),
        "off" | "no" | "false" => Ok(false),
        _ => bail!("Use `on` or `off`."),
    }
}

/// The log channel is the one setting a running session picks up: it starts or stops logging
/// right away and updates its start card. Returns the reply, adjusted when that happens.
fn live_log(bot: &Arc<Bot>, guild: GuildId, only: Option<ChannelId>, key: &str, reply: String) -> String {
    if key != "log-channel" {
        return reply;
    }
    let live: Vec<_> = session::all(bot).into_iter().filter(|s| s.guild == guild && only.is_none_or(|c| c == s.voice.channel)).collect();
    if live.is_empty() {
        return reply;
    }
    for s in live {
        let bot = bot.clone();
        tokio::spawn(async move { session::log_changed(&bot, &s).await });
    }
    reply.replace("It applies from the next transcription.", "The current transcription uses it too.")
}

/// `value` None resets the setting.
fn set(bot: &Bot, guild: GuildId, key: &str, value: Option<&str>, channel: Option<ChannelId>) -> Result<String> {
    let mut s: Settings = match channel {
        Some(c) => bot.db.channel_settings(c.get()),
        None => bot.db.guild_settings(guild.get()),
    };
    let v = value.map(|v| v.trim().to_ascii_lowercase());
    let v = v.as_deref();
    match key {
        "format" => {
            s.format = v
                .map(|v| match v {
                    "a" | "turns" => Ok(Format::A),
                    "b" | "stack" => Ok(Format::B),
                    "c" | "cards" => Ok(Format::C),
                    "d" | "board" | "live" => Ok(Format::D),
                    "off" | "none" => Ok(Format::Off),
                    _ => Err(anyhow!("Use a, b, c, d or off.")),
                })
                .transpose()?
        },
        "expire" => s.expire_secs = v.map(parse_span).transpose()?,
        "clear-on-end" => s.clear_on_end = v.map(onoff).transpose()?,
        "include-bots" => s.include_bots = v.map(onoff).transpose()?,
        "keep-last" => s.keep_last = v.map(|v| if v == "all" || v == "0" { Ok(0) } else { num(v, 1, 100, "Turns") }).transpose()?,
        "log-channel" => {
            s.log_channel = match v {
                None => None,
                Some("none" | "off") => Some(0),
                Some(v) => {
                    let id: u64 = v.trim_start_matches("<#").trim_end_matches('>').parse().map_err(|_| anyhow!("Pick a text channel, or leave it empty to turn logging off."))?;
                    check_log_channel(bot, guild, ChannelId::new(id))?;
                    Some(id)
                },
            }
        },
        "log-chat" => s.log_chat = v.map(onoff).transpose()?,
        "log-file" => {
            s.log_file = v
                .map(|v| match v {
                    "md" | "markdown" => Ok(LogFile::Md),
                    "txt" | "text" => Ok(LogFile::Txt),
                    "off" | "none" => Ok(LogFile::Off),
                    _ => Err(anyhow!("Use md, txt or off.")),
                })
                .transpose()?
        },
        "consent" => {
            s.consent = v
                .map(|v| match v {
                    "opt-out" | "optout" => Ok(Consent::OptOut),
                    "opt-in" | "optin" => Ok(Consent::OptIn),
                    _ => Err(anyhow!("Use opt-out or opt-in.")),
                })
                .transpose()?
        },
        "join-notice" => {
            s.notice = v
                .map(|v| match v {
                    "off" => Ok(Notice::Off),
                    "once" => Ok(Notice::Once),
                    "every" | "always" => Ok(Notice::Every),
                    _ => Err(anyhow!("Use off, once or every.")),
                })
                .transpose()?
        },
        "leave-after-silence" => s.silence_min = v.map(|v| num(v, 5, 120, "Minutes")).transpose()?,
        "max-length" => s.max_hours = v.map(|v| num(v, 1, 12, "Hours")).transpose()?,
        "who-can-start" => {
            s.start = v
                .map(|v| match v {
                    "anyone" => Ok(Starter::Anyone),
                    "managers" => Ok(Starter::Managers),
                    _ => Err(anyhow!("Use anyone or managers.")),
                })
                .transpose()?
        },
        "who-can-stop" => {
            s.stop = v
                .map(|v| match v {
                    "starter" => Ok(Stopper::Starter),
                    "anyone" => Ok(Stopper::Anyone),
                    _ => Err(anyhow!("Use starter or anyone.")),
                })
                .transpose()?
        },
        _ => bail!("Unknown setting."),
    }
    match channel {
        Some(c) => bot.db.set_channel_settings(guild.get(), c.get(), &s)?,
        None => bot.db.set_guild_settings(guild.get(), &s)?,
    }
    let scope = channel.map(|c| format!(" for <#{c}>")).unwrap_or_default();
    Ok(match value {
        Some(_) => format!("Saved `{key}`{scope}. It applies from the next transcription."),
        None => format!("Reset `{key}`{scope}. It applies from the next transcription."),
    })
}

/// The log channel must be a text channel the bot can see and write in.
fn check_log_channel(bot: &Bot, guild: GuildId, ch: ChannelId) -> Result<()> {
    let cache = bot.cache();
    Target::verify(&cache, guild, ch).ok_or_else(|| anyhow!("I can't see <#{ch}>. Give me View Channel there."))?;
    let g = cache.guild(guild).ok_or_else(|| anyhow!("I can't see this server yet. Try again in a few seconds."))?;
    let c = g.channels.get(&ch).ok_or_else(|| anyhow!("I can't see <#{ch}>."))?;
    if !matches!(c.kind, ChannelType::Text | ChannelType::News) {
        bail!("Pick a text channel for the log.");
    }
    if let Some(me) = g.members.get(&bot.me()) {
        let p = g.user_permissions_in(c, me);
        let mut missing = vec![];
        for (ok, name) in [(p.view_channel(), "View Channel"), (p.send_messages(), "Send Messages"), (p.embed_links(), "Embed Links")] {
            if !ok {
                missing.push(name);
            }
        }
        if !missing.is_empty() {
            bail!("I'm missing {} in <#{ch}>.", missing.join(", "));
        }
        // without thread permissions the log goes straight into the channel (session.rs open_log)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans() {
        assert_eq!(parse_span("30s").unwrap(), 30);
        assert_eq!(parse_span("30").unwrap(), 30);
        assert_eq!(parse_span("5m").unwrap(), 300);
        assert_eq!(parse_span("2 hours").unwrap(), 7200);
        assert_eq!(parse_span("never").unwrap(), 0);
        assert!(parse_span("2s").is_err());
        assert!(parse_span("25h").is_err());
        assert!(parse_span("soon").is_err());
    }

    /// Discord rejects the whole command set if any name or description breaks its limits.
    #[test]
    fn definitions_fit_discord_limits() {
        fn walk(v: &Value) {
            if let Some(name) = v.get("name").and_then(Value::as_str) {
                assert!(!name.is_empty() && name.len() <= 32, "name {name}");
            }
            if let Some(d) = v.get("description").and_then(Value::as_str) {
                assert!(!d.is_empty() && d.chars().count() <= 100, "description {d}");
            }
            if let Some(opts) = v.get("options").and_then(Value::as_array) {
                assert!(opts.len() <= 25);
                // required options must come before optional ones
                let first_optional = opts.iter().position(|o| o["required"] != true).unwrap_or(opts.len());
                assert!(opts[first_optional..].iter().all(|o| o["required"] != true), "required after optional");
                opts.iter().for_each(walk);
            }
            if let Some(cs) = v.get("choices").and_then(Value::as_array) {
                assert!(cs.len() <= 25);
                for c in cs {
                    assert!(c["name"].as_str().unwrap().chars().count() <= 100);
                }
            }
        }
        definitions().as_array().unwrap().iter().for_each(walk);
        // every setting the parser knows has a subcommand
        for (k, _) in SETTINGS {
            value_option(k);
        }
    }

    /// Each choice value a `set` subcommand offers must parse.
    #[test]
    fn choice_values_parse() {
        for (k, _) in SETTINGS {
            let opt = value_option(k);
            for c in opt["choices"].as_array().into_iter().flatten() {
                let v = c["value"].as_str().unwrap();
                let ok = match *k {
                    "format" => matches!(v, "a" | "b" | "c" | "d" | "off"),
                    "expire" => parse_span(v).is_ok(),
                    "clear-on-end" | "include-bots" | "log-chat" => onoff(v).is_ok(),
                    "log-file" => matches!(v, "md" | "txt" | "off"),
                    "consent" => matches!(v, "opt-out" | "opt-in"),
                    "join-notice" => matches!(v, "off" | "once" | "every"),
                    "who-can-start" => matches!(v, "anyone" | "managers"),
                    "who-can-stop" => matches!(v, "starter" | "anyone"),
                    _ => false,
                };
                assert!(ok, "{k} = {v}");
            }
        }
    }
}
