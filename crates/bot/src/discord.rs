//! Everything the bot posts goes through here, and this module **refuses direct messages**.
//!
//! The bot never DMs anyone, for any reason. A message can only be sent to a [`Target`], and a
//! `Target` can only be made from a channel that the cache shows inside a server, or from a
//! thread the bot just created in one. There is no constructor for a DM channel, and
//! `clippy.toml` bans serenity's DM and raw-send methods everywhere else in the crate.
//!
//! Every payload also gets `allowed_mentions: {parse: []}`, so the bot never pings anyone, unless
//! the payload names who it may ping (only the join notice does, for the person who joined).
//!
//! Messages are sent as raw JSON, so Components V2 (format C) works with serenity 0.12, whose
//! models can't parse V2 messages. Only the new message's id is read back.

#![allow(clippy::disallowed_methods)] // this module is the one place allowed to call them

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};
use serenity::all::{Cache, ChannelId, CreateAttachment, GuildChannel, GuildId, Http, InteractionId, LightMethod, MessageId, Request, Route};

/// A channel inside a server. See the module docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub guild: GuildId,
    pub channel: ChannelId,
}

impl Target {
    /// `channel` if the cache shows it (or a thread) inside `guild`.
    pub fn verify(cache: &Cache, guild: GuildId, channel: ChannelId) -> Option<Target> {
        let g = cache.guild(guild)?;
        (g.channels.contains_key(&channel) || g.threads.iter().any(|t| t.id == channel)).then_some(Target { guild, channel })
    }

    /// A thread or channel serenity returned from a server endpoint.
    pub fn from_guild_channel(ch: &GuildChannel) -> Target {
        Target { guild: ch.guild_id, channel: ch.id }
    }
}

/// Adds `allowed_mentions: {parse: []}` unless the payload already says something stricter.
fn quiet(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.entry("allowed_mentions").or_insert_with(|| json!({ "parse": [] }));
    }
    v
}

fn id_of(v: &Value) -> Result<MessageId> {
    let id: u64 = v.get("id").and_then(Value::as_str).and_then(|s| s.parse().ok()).context("Discord's answer had no message id")?;
    Ok(MessageId::new(id))
}

pub async fn send(http: &Http, to: Target, body: Value) -> Result<MessageId> {
    let req = Request::new(Route::ChannelMessages { channel_id: to.channel }, LightMethod::Post).body(Some(serde_json::to_vec(&quiet(body))?));
    id_of(&http.fire::<Value>(req).await?)
}

pub async fn edit(http: &Http, to: Target, msg: MessageId, body: Value) -> Result<()> {
    let req = Request::new(Route::ChannelMessage { channel_id: to.channel, message_id: msg }, LightMethod::Patch).body(Some(serde_json::to_vec(&quiet(body))?));
    http.fire::<Value>(req).await?;
    Ok(())
}

/// Deletes one of the bot's own messages. Deleting sends nothing, so it takes a bare channel id
/// (expiry runs from ids saved before a restart).
pub async fn delete(http: &Http, channel: ChannelId, msg: MessageId) -> Result<()> {
    http.delete_message(channel, msg, None).await?;
    Ok(())
}

/// Text files get a UTF-8 byte order mark: without one, Discord's file preview reads them as
/// Latin-1 and any non-ASCII character (names, punctuation) shows up garbled.
pub async fn send_file(http: &Http, to: Target, body: Value, name: &str, mut data: Vec<u8>) -> Result<MessageId> {
    if (name.ends_with(".md") || name.ends_with(".txt")) && !data.starts_with(b"\xEF\xBB\xBF") {
        data.splice(0..0, *b"\xEF\xBB\xBF");
    }
    let file = CreateAttachment::bytes(data, name.to_string());
    let msg = http.send_message(to.channel, vec![file], &quiet(body)).await?;
    Ok(msg.id)
}

/// Starts a thread on one of the bot's messages; the thread is a new valid target.
pub async fn thread_from(http: &Http, to: Target, msg: MessageId, name: &str) -> Result<Target> {
    let name: String = name.chars().take(100).collect();
    let ch = http.create_thread_from_message(to.channel, msg, &json!({ "name": name, "auto_archive_duration": 1440 }), None).await?;
    if ch.guild_id != to.guild {
        bail!("thread landed outside the server");
    }
    Ok(Target::from_guild_channel(&ch))
}

/// The voice channel's status line ("" clears it).
pub async fn voice_status(http: &Http, to: Target, status: &str) -> Result<()> {
    http.edit_voice_status(to.channel, &json!({ "status": status }), None).await?;
    Ok(())
}

/// Answers a slash command or button inside a server. `ephemeral` replies are seen only by the
/// person who used it.
pub async fn reply(http: &Http, id: InteractionId, token: &str, kind: u8, data: Value) -> Result<()> {
    http.create_interaction_response(id, token, &json!({ "type": kind, "data": quiet(data) }), vec![]).await?;
    Ok(())
}

pub async fn edit_reply(http: &Http, token: &str, data: Value) -> Result<()> {
    http.edit_original_interaction_response(token, &quiet(data), vec![]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_pings() {
        assert_eq!(quiet(json!({ "content": "<@1>" }))["allowed_mentions"], json!({ "parse": [] }));
        let kept = quiet(json!({ "allowed_mentions": { "parse": [], "users": [] } }));
        assert_eq!(kept["allowed_mentions"], json!({ "parse": [], "users": [] }));
    }
}
