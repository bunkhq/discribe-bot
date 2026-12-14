//! Discribe Bot: joins a voice channel on `/discribe join`, transcribes each speaker with a local
//! speech model, and writes the lines into the voice channel's chat, each colored from the
//! speaker's avatar the way the Discribe app colors captions.
//!
//! Usage:
//!   discribe-bot                 run the bot (reads discribe.toml and .env; asks for a token
//!                                on the first start)
//!   discribe-bot asr-worker …    internal: the speech recognition process the bot starts

mod asr;
mod commands;
mod config;
mod db;
mod discord;
mod models;
mod people;
mod render;
mod session;
mod setup;
mod voice;

use anyhow::{Context as _, Result};
use serenity::all::{
    ApplicationFlags, Cache, Client, Context, EventHandler, GatewayIntents, GuildId, Http, Interaction, Message, MessageId, Ready, UserId, VoiceState,
};
use serenity::async_trait;
use songbird::driver::{Channels, DecodeConfig, DecodeMode, SampleRate};
use songbird::{Config as VoiceConfig, SerenityInit, Songbird};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tracing::{info, warn};

pub struct Bot {
    pub cfg: config::Config,
    pub db: db::Db,
    pub asr: asr::Asr,
    pub songbird: Arc<Songbird>,
    pub web: reqwest::Client,
    pub sessions: Mutex<HashMap<GuildId, Arc<session::Session>>>,
    /// whether Discord grants this app the Message Content intent (logs quote chat only if so)
    pub message_content: bool,
    parts: OnceLock<(Arc<Http>, Arc<Cache>)>,
    me: OnceLock<UserId>,
}

impl Bot {
    pub fn http(&self) -> Arc<Http> {
        self.parts.get().expect("client built").0.clone()
    }
    pub fn cache(&self) -> Arc<Cache> {
        self.parts.get().expect("client built").1.clone()
    }
    pub fn me(&self) -> UserId {
        self.me.get().copied().unwrap_or_default()
    }
}

struct Handler(Arc<Bot>);

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        let _ = self.0.me.set(ready.user.id);
        let defs = commands::definitions();
        let res = match self.0.cfg.dev_guild {
            Some(g) => ctx.http.create_guild_commands(GuildId::new(g), &defs).await.map(|_| format!("in server {g}")),
            None => ctx.http.create_global_commands(&defs).await.map(|_| "globally (may take a while to appear)".to_string()),
        };
        match res {
            Ok(w) => info!("connected as {}; commands registered {w}", ready.user.name),
            Err(e) => warn!("couldn't register commands: {e}"),
        }
        let app = ready.application.id;
        let invite = format!("https://discord.com/oauth2/authorize?client_id={app}&scope=bot%20applications.commands&permissions=281784217619456&integration_type=0");
        if ready.guilds.is_empty() {
            info!("Discribe isn't in any server yet. Add it to one with this link:\n\n    {invite}\n");
        } else {
            info!("ready in {} server(s); add it to another with: {invite}", ready.guilds.len());
        }
    }

    async fn interaction_create(&self, _ctx: Context, interaction: Interaction) {
        let bot = self.0.clone();
        match interaction {
            Interaction::Command(c) => commands::command(&bot, &c).await,
            Interaction::Component(c) => commands::component(&bot, &c).await,
            _ => {},
        }
    }

    async fn voice_state_update(&self, _ctx: Context, old: Option<VoiceState>, new: VoiceState) {
        let Some(guild) = new.guild_id else { return };
        let joined = new.channel_id.is_some() && old.as_ref().and_then(|o| o.channel_id) != new.channel_id;
        if joined {
            let is_bot = new.member.as_ref().is_some_and(|m| m.user.bot);
            let into_session = self.0.sessions.lock().unwrap().get(&guild).is_some_and(|s| Some(s.voice.channel) == new.channel_id);
            if into_session {
                session::on_join(&self.0, guild, new.user_id, is_bot).await;
            }
        }
        session::on_voice_change(&self.0, guild).await;
    }

    async fn message(&self, _ctx: Context, msg: Message) {
        let Some(guild) = msg.guild_id else { return };
        if msg.author.id == self.0.me() {
            return;
        }
        let s = self.0.sessions.lock().unwrap().get(&guild).cloned();
        if let Some(s) = s
            && s.voice.channel == msg.channel_id
            // other bots' and webhooks' chat is logged only with include-bots
            && (!msg.author.bot || s.settings.include_bots())
        {
            s.chat(&self.0, msg.author.id.get(), msg.id, &msg.content, msg.timestamp.unix_timestamp()).await;
        }
    }
}

/// Deletes expired lines (saved in the database, so a restart doesn't strand them).
async fn sweeper(bot: Arc<Bot>) {
    // short lines (30 s by default) should go close to on time
    let mut every = tokio::time::interval(Duration::from_secs(2));
    loop {
        every.tick().await;
        let http = bot.http();
        for (channel, msg) in bot.db.due(session::now_unix()) {
            let _ = discord::delete(&http, channel.into(), MessageId::new(msg)).await;
            bot.db.forget_message(msg);
        }
    }
}

async fn shutdown(bot: Arc<Bot>) {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    info!("shutting down: ending sessions");
    for s in session::all(&bot) {
        session::end(&bot, &s, "Discribe is restarting. Start it again with `/discribe join`.").await;
    }
    std::process::exit(0);
}

fn worker(args: &[String]) -> Result<()> {
    let [model, vad, backend, threads] = args else {
        anyhow::bail!("usage: discribe-bot asr-worker <model> <vad> <backend> <threads>");
    };
    asr::worker_main(model.as_ref(), vad.as_ref(), backend, threads.parse()?)
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = if args.first().map(String::as_str) == Some("asr-worker") {
        worker(&args[1..])
    } else {
        match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(rt) => rt.block_on(run()),
            Err(e) => Err(e.into()),
        }
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("\nError: {e:#}");
            // started by double-clicking on Windows: keep the window open long enough to read it
            if cfg!(windows) && args.is_empty() && setup::interactive() {
                eprint!("\nPress Enter to close.");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            std::process::ExitCode::FAILURE
        },
    }
}

async fn run() -> Result<()> {
    let _ = dotenvy::dotenv();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,serenity=warn,songbird=warn".into());
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let mut cfg = config::Config::load()?;
    // the token first: a typo shouldn't cost a 500 MB model download
    let app = setup::token(&mut cfg).await?;
    let db = db::Db::open(&cfg.data_dir.join("discribe.db"))?;

    let (dir, name) = (cfg.data_dir.clone(), cfg.model.clone());
    let model = tokio::task::spawn_blocking(move || models::resolve(&name, &dir)).await??;
    let dir = cfg.data_dir.clone();
    let vad = tokio::task::spawn_blocking(move || models::ensure(&models::SILERO, &dir)).await??;
    info!("model {}", model.display());
    let asr = asr::Asr::start(asr::WorkerArgs { model, vad, backend: cfg.backend.clone(), threads: cfg.threads });

    // Message Content is privileged: ask for it only if this app has it, so a host who hasn't
    // turned it on still gets a working bot (logs then link to messages instead of quoting).
    let flags = app.flags.unwrap_or_else(ApplicationFlags::empty);
    let message_content = flags.intersects(ApplicationFlags::GATEWAY_MESSAGE_CONTENT | ApplicationFlags::GATEWAY_MESSAGE_CONTENT_LIMITED);
    let mut intents = GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES | GatewayIntents::GUILD_MESSAGES;
    if message_content {
        intents |= GatewayIntents::MESSAGE_CONTENT;
    } else {
        info!("Message Content intent is off for this app; logs will link to chat messages instead of quoting them");
    }

    let songbird = Songbird::serenity_from_config(VoiceConfig::default().decode_mode(DecodeMode::Decode(DecodeConfig::new(Channels::Mono, SampleRate::Hz16000))));
    let bot = Arc::new(Bot {
        cfg: cfg.clone(),
        db,
        asr,
        songbird: songbird.clone(),
        web: reqwest::Client::builder().user_agent("discribe-bot").build()?,
        sessions: Mutex::new(HashMap::new()),
        message_content,
        parts: OnceLock::new(),
        me: OnceLock::new(),
    });

    let mut client = Client::builder(&cfg.token, intents)
        .event_handler(Handler(bot.clone()))
        .register_songbird_with(songbird)
        .await
        .context("building the Discord client")?;
    let _ = bot.parts.set((client.http.clone(), client.cache.clone()));

    tokio::spawn(sweeper(bot.clone()));
    tokio::spawn(shutdown(bot.clone()));
    client.start().await.context("Discord gateway")?;
    Ok(())
}
