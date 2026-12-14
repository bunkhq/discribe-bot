//! DAVE voice-receive probe: the go/no-go spike for songbird.
//!
//! Run it, then join a voice channel in the dev server (`DISCORD_DEV_GUILD_ID`). The bot follows
//! only the application's owner (you), receives everyone's audio there through DAVE, and leaves
//! when you leave or the channel empties. It never joins a call you aren't in.
//! It prints a status line every 15 s, and on leaving (or Ctrl+C) writes
//! `probe-out/<guild>-<time>/report.md` plus one 16 kHz WAV per speaker. Listen to the WAVs:
//! clean speech means receive works; robotic, choppy or missing audio means it doesn't.
//!
//! It sends nothing to text channels and needs no privileged intents.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use serenity::all::{ChannelId, Client, Context, EventHandler, GatewayIntents, GuildId, Ready, UserId, VoiceState};
use serenity::async_trait;
use songbird::driver::{Channels, DecodeConfig, DecodeMode, SampleRate};
use songbird::events::{CoreEvent, Event, EventContext, EventHandler as VoiceEventHandler};
use songbird::{Config, SerenityInit, Songbird};
use tracing::{info, warn};
use tracing_subscriber::prelude::*;

const OUT_DIR: &str = "probe-out";
const TICK_SECS: f64 = 0.02;

// ---------- songbird warning/error counter ----------

/// songbird's warn/error log lines, counted by message with numbers blanked out.
fn log_counts() -> &'static Mutex<BTreeMap<String, u64>> {
    static C: OnceLock<Mutex<BTreeMap<String, u64>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

struct CountLayer;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CountLayer {
    fn on_event(&self, ev: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let m = ev.metadata();
        // tracing orders ERROR < WARN < INFO
        if !m.target().starts_with("songbird") || *m.level() > tracing::Level::WARN {
            return;
        }
        struct Msg(String);
        impl tracing::field::Visit for Msg {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = format!("{v:?}");
                } else if self.0.is_empty() || f.name() == "error" {
                    let _ = write!(self.0, " {}={v:?}", f.name());
                }
            }
        }
        let mut msg = Msg(String::new());
        ev.record(&mut msg);
        let key: String = msg.0.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect();
        let key = format!("{} {}", m.level(), key.trim());
        *log_counts().lock().unwrap().entry(key).or_default() += 1;
    }
}

// ---------- one probe session per guild ----------

struct Track {
    user: Option<u64>,
    /// 20 ms ticks where a packet arrived and decoded
    audio: u64,
    /// ticks where the packet was lost and opus concealed it
    concealed: u64,
    /// ticks where a packet arrived but produced no audio
    undecoded: u64,
    wav: Option<hound::WavWriter<BufWriter<File>>>,
}

struct Session {
    guild: GuildId,
    channel: ChannelId,
    started: Instant,
    dir: PathBuf,
    tracks: HashMap<u32, Track>,
    /// everyone seen in the channel during the session: user id -> display name
    names: HashMap<u64, String>,
    rtp: u64,
    left: u64,
    reconnects: u64,
    disconnects: u64,
    logs_at_start: BTreeMap<String, u64>,
}

impl Session {
    fn track(&mut self, ssrc: u32) -> &mut Track {
        let dir = &self.dir;
        self.tracks.entry(ssrc).or_insert_with(|| {
            let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
            let wav = hound::WavWriter::create(dir.join(format!("ssrc-{ssrc}.wav")), spec)
                .map_err(|e| warn!("wav for ssrc {ssrc}: {e}"))
                .ok();
            Track { user: None, audio: 0, concealed: 0, undecoded: 0, wav }
        })
    }

    fn name(&self, user: Option<u64>) -> String {
        match user {
            Some(u) => self.names.get(&u).cloned().unwrap_or_else(|| u.to_string()),
            None => "(no user mapped)".into(),
        }
    }

    fn status_line(&self) -> String {
        let mut s = format!("[{:>4.0}s] rtp={} ", self.started.elapsed().as_secs_f64(), self.rtp);
        for (ssrc, t) in &self.tracks {
            let _ = write!(s, "| {} ssrc {ssrc}: {:.1}s audio, {} concealed, {} undecoded ", self.name(t.user), t.audio as f64 * TICK_SECS, t.concealed, t.undecoded);
        }
        s
    }

    fn finish(&mut self) -> String {
        for t in self.tracks.values_mut() {
            if let Some(w) = t.wav.take() {
                let _ = w.finalize();
            }
        }
        let secs = self.started.elapsed().as_secs_f64();
        let mut r = String::new();
        let _ = writeln!(r, "# DAVE receive probe\n");
        let _ = writeln!(r, "- guild {} channel {}", self.guild, self.channel);
        let _ = writeln!(r, "- {:.0} s in the call, {} RTP packets, {} people left mid-call, {} driver reconnects, {} driver disconnects\n", secs, self.rtp, self.left, self.reconnects, self.disconnects);
        let _ = writeln!(r, "| speaker | ssrc | audio | concealed | undecoded | verdict |\n|---|---|---|---|---|---|");
        let mut pass = true;
        let mut heard = std::collections::HashSet::new();
        let mut tracks: Vec<_> = self.tracks.iter().collect();
        tracks.sort_by_key(|(s, _)| **s);
        for (ssrc, t) in tracks {
            let total = (t.audio + t.concealed + t.undecoded).max(1);
            let conc = t.concealed as f64 / total as f64 * 100.0;
            let undec = t.undecoded as f64 / total as f64 * 100.0;
            let ok = t.audio > 0 && undec < 1.0 && conc < 5.0;
            pass &= ok;
            if let Some(u) = t.user {
                heard.insert(u);
            }
            let _ = writeln!(r, "| {} | {ssrc} | {:.1} s | {conc:.1}% | {undec:.1}% | {} |", self.name(t.user), t.audio as f64 * TICK_SECS, if ok { "ok" } else { "**check**" });
        }
        let silent: Vec<_> = self.names.iter().filter(|(u, _)| !heard.contains(u)).map(|(_, n)| n.clone()).collect();
        if !silent.is_empty() {
            let _ = writeln!(r, "\nNo audio at all from: {}. If any of them spoke, receive failed for them.", silent.join(", "));
        }
        let now = log_counts().lock().unwrap().clone();
        let mut logs = String::new();
        for (k, v) in &now {
            let d = v - self.logs_at_start.get(k).copied().unwrap_or(0);
            if d > 0 {
                let _ = writeln!(logs, "- {d} × `{k}`");
                if k.contains("DAVE decryption failed") && d > 50 || k.contains("Failed to decode") && d > 10 {
                    pass = false;
                }
            }
        }
        let _ = writeln!(r, "\n## songbird warnings and errors\n\n{}", if logs.is_empty() { "none\n".into() } else { logs });
        let _ = writeln!(r, "## Verdict: {}\n", if pass { "numbers look clean" } else { "**problems found**" });
        let _ = writeln!(r, "Numbers alone can pass on garbage audio. Listen to the WAVs in this folder: robotic, choppy, sped-up or silent speech means receive is broken.");
        r
    }
}

fn sessions() -> &'static Mutex<HashMap<GuildId, Arc<Mutex<Session>>>> {
    static S: OnceLock<Mutex<HashMap<GuildId, Arc<Mutex<Session>>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

struct Rx(Arc<Mutex<Session>>);

#[async_trait]
impl VoiceEventHandler for Rx {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        let mut s = self.0.lock().unwrap();
        match ctx {
            EventContext::SpeakingStateUpdate(sp) => {
                if let Some(u) = sp.user_id {
                    s.track(sp.ssrc).user = Some(u.0);
                }
            },
            EventContext::VoiceTick(tick) => {
                for (ssrc, d) in &tick.speaking {
                    let t = s.track(*ssrc);
                    match (&d.packet, &d.decoded_voice) {
                        (Some(_), Some(pcm)) | (None, Some(pcm)) => {
                            if d.packet.is_some() { t.audio += 1 } else { t.concealed += 1 }
                            if let Some(w) = t.wav.as_mut() {
                                for &x in pcm {
                                    let _ = w.write_sample(x);
                                }
                            }
                        },
                        (Some(_), None) => t.undecoded += 1,
                        (None, None) => {},
                    }
                }
            },
            EventContext::RtpPacket(_) => s.rtp += 1,
            EventContext::ClientDisconnect(_) => s.left += 1,
            EventContext::DriverReconnect(_) => s.reconnects += 1,
            EventContext::DriverDisconnect(_) => s.disconnects += 1,
            _ => {},
        }
        None
    }
}

fn end_session(guild: GuildId) {
    let Some(s) = sessions().lock().unwrap().remove(&guild) else { return };
    let mut s = s.lock().unwrap();
    let report = s.finish();
    let path = s.dir.join("report.md");
    match std::fs::write(&path, &report) {
        Ok(()) => info!("report written to {}", path.display()),
        Err(e) => warn!("couldn't write {}: {e}", path.display()),
    }
    println!("\n{report}");
}

// ---------- gateway side: follow people into voice ----------

struct Handler {
    songbird: Arc<Songbird>,
    only_guild: Option<GuildId>,
    /// the application's owner; the probe only ever joins the call they are in
    owner: OnceLock<UserId>,
}

impl Handler {
    /// Join the owner's voice channel; leave when they leave it or it empties.
    async fn reconcile(&self, ctx: &Context, guild: GuildId) {
        if self.only_guild.is_some_and(|g| g != guild) {
            return;
        }
        let Some(&owner) = self.owner.get() else { return };
        let me = ctx.cache.current_user().id;
        let owner_ch = ctx.cache.guild(guild).and_then(|g| g.voice_states.get(&owner).and_then(|v| v.channel_id));
        let (humans, names) = {
            let Some(g) = ctx.cache.guild(guild) else { return };
            let mut humans: HashMap<ChannelId, usize> = HashMap::new();
            let mut names: HashMap<u64, (ChannelId, String)> = HashMap::new();
            for (uid, vs) in &g.voice_states {
                let Some(ch) = vs.channel_id else { continue };
                let member = vs.member.as_ref().or_else(|| g.members.get(uid));
                if *uid == me || member.is_some_and(|m| m.user.bot) {
                    continue;
                }
                *humans.entry(ch).or_default() += 1;
                let name = member.map(|m| m.display_name().to_string()).unwrap_or_else(|| uid.to_string());
                names.insert(uid.get(), (ch, name));
            }
            (humans, names)
        };

        let current = sessions().lock().unwrap().get(&guild).cloned();
        if let Some(s) = current {
            let ch = s.lock().unwrap().channel;
            {
                let mut s = s.lock().unwrap();
                for (u, (c, n)) in &names {
                    if *c == ch {
                        s.names.insert(*u, n.clone());
                    }
                }
            }
            if owner_ch != Some(ch) || humans.get(&ch).copied().unwrap_or(0) == 0 {
                info!("you left {ch} (or it emptied); leaving");
                let _ = self.songbird.remove(guild).await;
                end_session(guild);
            }
            return;
        }

        let Some(ch) = owner_ch else { return };
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let dir = PathBuf::from(OUT_DIR).join(format!("{guild}-{stamp}"));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            warn!("couldn't create {}: {e}", dir.display());
            return;
        }
        let session = Arc::new(Mutex::new(Session {
            guild,
            channel: ch,
            started: Instant::now(),
            dir,
            tracks: HashMap::new(),
            names: names.iter().filter(|(_, (c, _))| *c == ch).map(|(u, (_, n))| (*u, n.clone())).collect(),
            rtp: 0,
            left: 0,
            reconnects: 0,
            disconnects: 0,
            logs_at_start: log_counts().lock().unwrap().clone(),
        }));
        // claim the guild before awaiting, so a second voice update can't start a second join
        sessions().lock().unwrap().insert(guild, session.clone());
        info!("joining {ch} in {guild}");
        match self.songbird.join(guild, ch).await {
            Ok(call) => {
                let mut call = call.lock().await;
                for ev in [CoreEvent::SpeakingStateUpdate, CoreEvent::VoiceTick, CoreEvent::RtpPacket, CoreEvent::ClientDisconnect, CoreEvent::DriverReconnect, CoreEvent::DriverDisconnect] {
                    call.add_global_event(ev.into(), Rx(session.clone()));
                }
                drop(call);
                tokio::spawn(status_ticker(Arc::downgrade(&session)));
            },
            Err(e) => {
                warn!("couldn't join {ch}: {e:?}. Check the bot has View Channel and Connect there.");
                sessions().lock().unwrap().remove(&guild);
                let _ = self.songbird.remove(guild).await;
            },
        }
    }
}

async fn status_ticker(s: Weak<Mutex<Session>>) {
    let mut every = tokio::time::interval(Duration::from_secs(15));
    every.tick().await;
    loop {
        every.tick().await;
        let Some(s) = s.upgrade() else { return };
        let line = s.lock().unwrap().status_line();
        info!("{line}");
    }
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        let owner = match ctx.http.get_current_application_info().await {
            Ok(app) => app.team.map(|t| t.owner_user_id).or(app.owner.map(|u| u.id)),
            Err(e) => {
                warn!("couldn't read the application's owner ({e}); the probe won't join anything");
                None
            },
        };
        let Some(owner) = owner else { return };
        let _ = self.owner.set(owner);
        info!("connected as {}; following owner {owner}. Join a voice channel{} and I'll follow", ready.user.name, if self.only_guild.is_some() { " in the dev server" } else { "" });
        for g in ctx.cache.guilds() {
            self.reconcile(&ctx, g).await;
        }
    }

    async fn cache_ready(&self, ctx: Context, guilds: Vec<GuildId>) {
        for g in guilds {
            self.reconcile(&ctx, g).await;
        }
    }

    async fn voice_state_update(&self, ctx: Context, _old: Option<VoiceState>, new: VoiceState) {
        if let Some(g) = new.guild_id {
            self.reconcile(&ctx, g).await;
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,songbird=warn,serenity=warn".into());
    tracing_subscriber::registry().with(filter).with(CountLayer).with(tracing_subscriber::fmt::layer()).init();

    let token = std::env::var("DISCORD_BOT_TOKEN").context("DISCORD_BOT_TOKEN is not set (copy .env.example to .env)")?;
    let only_guild = std::env::var("DISCORD_DEV_GUILD_ID").ok().filter(|s| !s.is_empty()).map(|s| s.parse::<u64>().map(GuildId::new)).transpose().context("DISCORD_DEV_GUILD_ID must be a server id")?;

    let config = Config::default().decode_mode(DecodeMode::Decode(DecodeConfig::new(Channels::Mono, SampleRate::Hz16000)));
    let songbird = Songbird::serenity_from_config(config);
    let intents = GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES;
    let mut client = Client::builder(&token, intents)
        .event_handler(Handler { songbird: songbird.clone(), only_guild, owner: OnceLock::new() })
        .register_songbird_with(songbird.clone())
        .await
        .context("building the Discord client")?;

    let sb = songbird.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        info!("Ctrl+C: leaving voice and writing reports");
        let guilds: Vec<GuildId> = sessions().lock().unwrap().keys().copied().collect();
        for g in guilds {
            let _ = sb.remove(g).await;
            end_session(g);
        }
        std::process::exit(0);
    });

    client.start().await.context("Discord gateway")?;
    Ok(())
}
