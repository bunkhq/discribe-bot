//! Who a speaker is: display name, avatar URL, and stripe color (the Discribe app's avatar color,
//! or the person's own override from `/discribe color`).

use crate::db::Db;
use serenity::all::{Cache, GuildId, Http, Member, UserId};
use std::time::Duration;
use tracing::debug;

#[derive(Clone, Debug)]
pub struct Person {
    pub id: u64,
    pub name: String,
    pub avatar: String,
    pub color: u32,
}

/// The same avatar the app uses (phoenix/state.rs): guild avatar, else user avatar, else the
/// default one, always as a 128 px PNG (animated avatars give their first frame).
pub fn avatar_url(guild: GuildId, m: &Member) -> String {
    if let Some(h) = &m.avatar {
        return format!("https://cdn.discordapp.com/guilds/{guild}/users/{}/avatars/{h}.png?size=128", m.user.id);
    }
    if let Some(h) = &m.user.avatar {
        return format!("https://cdn.discordapp.com/avatars/{}/{h}.png?size=128", m.user.id);
    }
    format!("https://cdn.discordapp.com/embed/avatars/{}.png", (m.user.id.get() >> 22) % 6)
}

pub fn member(cache: &Cache, guild: GuildId, user: UserId) -> Option<Member> {
    let g = cache.guild(guild)?;
    g.voice_states.get(&user).and_then(|v| v.member.clone()).or_else(|| g.members.get(&user).cloned())
}

pub async fn lookup(cache: &Cache, http: &Http, web: &reqwest::Client, db: &Db, guild: GuildId, user: UserId) -> Person {
    let m = match member(cache, guild, user) {
        Some(m) => Some(m),
        None => http.get_member(guild, user).await.ok(),
    };
    let Some(m) = m else {
        return Person { id: user.get(), name: format!("user {user}"), avatar: format!("https://cdn.discordapp.com/embed/avatars/{}.png", (user.get() >> 22) % 6), color: discribe_color::EMPTY };
    };
    let avatar = avatar_url(guild, &m);
    let color = match db.user_color(user.get()) {
        Some(c) => c,
        None => avatar_color(web, db, &avatar).await,
    };
    Person { id: user.get(), name: m.display_name().to_string(), avatar, color }
}

/// Cached by avatar URL, which changes whenever the picture does.
pub async fn avatar_color(web: &reqwest::Client, db: &Db, url: &str) -> u32 {
    if let Some(c) = db.avatar_color(url) {
        return c;
    }
    let bytes = match web.get(url).timeout(Duration::from_secs(10)).send().await {
        Ok(r) if r.status().is_success() => r.bytes().await.ok(),
        _ => None,
    };
    let Some(bytes) = bytes else {
        debug!("couldn't fetch an avatar; using the empty color");
        return discribe_color::EMPTY;
    };
    let rgb = tokio::task::spawn_blocking(move || color_of(&bytes)).await.unwrap_or(None);
    match rgb {
        Some(c) => {
            db.set_avatar_color(url, c);
            c
        },
        None => discribe_color::EMPTY,
    }
}

/// Decode, scale to 64x64 like the app (it uses WIC HighQualityCubic; CatmullRom is the closest
/// here), and run the app's `dominant()`.
pub fn color_of(bytes: &[u8]) -> Option<u32> {
    let img = image::load_from_memory(bytes).ok()?;
    let small = img.resize_exact(64, 64, image::imageops::FilterType::CatmullRom).to_rgba8();
    Some(discribe_color::dominant_rgba(small.as_raw()))
}
