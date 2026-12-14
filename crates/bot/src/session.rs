//! One transcription session per server: joining, the start and end cards, turning utterances
//! into lines, writing them in the chosen format at most once per 1.5 s, the log thread, and
//! leaving when everyone has gone.

use crate::Bot;
use crate::db::{Consent, Db, Format, LogFile, Settings};
use crate::discord::{self, Target};
use crate::people::Person;
use crate::render::{self, Turn};
use crate::voice::{Rx, Segmenter, Utterance};
use anyhow::{Context as _, Result, bail};
use serenity::all::{Cache, ChannelId, GuildId, MessageId, UserId};
use songbird::CoreEvent;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tracing::{info, warn};

const TICK: Duration = Duration::from_millis(1500);
/// A speaker's next line joins their open turn within this long.
const TURN_OPEN: Duration = Duration::from_secs(90);
const STATUS_LIVE: &str = "🔴 Transcribing...";
const STATUS_PAUSED: &str = "Transcription paused";
/// Marker utterance that tells the pipeline to finish up.
const DRAIN: i64 = i64::MIN;

pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Voice-thread state, behind a std mutex (songbird calls in from its own tasks).
#[derive(Default)]
pub struct Audio {
    pub ssrc_user: HashMap<u32, u64>,
    /// may this person be transcribed (cached from the database; refreshed on every change)
    pub allowed: HashMap<u64, bool>,
    pub segs: HashMap<u32, Segmenter>,
}

pub struct Session {
    pub guild: GuildId,
    pub voice: Target,
    pub channel_name: String,
    pub starter: UserId,
    pub started: Instant,
    pub started_unix: i64,
    pub settings: Settings,
    pub audio: Mutex<Audio>,
    pub last_speech: Mutex<Instant>,
    out: tokio::sync::Mutex<Output>,
    people: tokio::sync::Mutex<HashMap<u64, Person>>,
    utter_tx: mpsc::UnboundedSender<(u64, Utterance)>,
    /// set by the recognition pipeline once it has finished the last utterance
    drained: tokio::sync::Notify,
    /// end() has begun (guards against ending twice)
    ending: AtomicBool,
    /// end() has finished draining; nothing more is transcribed or written
    ended: AtomicBool,
    paused: AtomicBool,
    pub connected: AtomicBool,
    start_card: Mutex<Option<(MessageId, render::StartInfo)>>,
    prev_status: Option<String>,
}

#[derive(Default)]
struct Output {
    pending: Vec<(Person, String, i64)>,
    /// formats A and C: one message per turn, oldest first
    turns: VecDeque<(Turn, MessageId, Instant)>,
    /// format B: stacks of up to 10 turns
    stacks: Vec<Stack>,
    /// format D: the one live message and what it shows
    board: Option<MessageId>,
    board_turns: VecDeque<Turn>,
    log: Option<Log>,
    /// every log line so far (speech and chat), kept even without a log so one opened
    /// mid-session can catch up; lives only in memory for the session
    history: Vec<String>,
    /// chat messages in `history`
    chat: usize,
    transcript: Vec<String>,
    lines: usize,
    speakers: Vec<String>,
    /// every live-chat line message still standing, for clear-on-end
    live_ids: Vec<MessageId>,
    /// utterances sent to recognition, and how many came back without words (counts only)
    utterances: usize,
    no_words: usize,
}

struct Stack {
    msg: Option<MessageId>,
    turns: Vec<Turn>,
    dirty: bool,
    vanishes: Option<i64>,
}

struct Log {
    target: Target,
    card: Option<(Target, MessageId)>,
    /// lines of `Output::history` already posted
    sent: usize,
}

impl Session {
    pub fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn consent_mode(&self) -> Consent {
        self.settings.consent()
    }

    /// Whether this person may be transcribed here: their consent, the server's ignore list, and
    /// the bots setting. Unknown members count as people, not bots.
    pub fn may(&self, db: &Db, cache: &Cache, user: u64) -> bool {
        if db.is_ignored(self.guild.get(), user) {
            return false;
        }
        if !self.settings.include_bots() && crate::people::member(cache, self.guild, UserId::new(user)).is_some_and(|m| m.user.bot) {
            return false;
        }
        db.consent(user, self.guild.get()).allows(self.consent_mode())
    }

    pub fn map_ssrc(&self, ssrc: u32, user: u64, db: &Db, cache: &Cache) {
        let ok = self.may(db, cache, user);
        let mut a = self.audio.lock().unwrap();
        a.ssrc_user.insert(ssrc, user);
        a.allowed.insert(user, ok);
    }

    /// Re-reads whether one person may be transcribed; a no drops their buffered audio at once.
    pub fn refresh_consent(&self, user: u64, db: &Db, cache: &Cache) {
        let ok = self.may(db, cache, user);
        let mut a = self.audio.lock().unwrap();
        a.allowed.insert(user, ok);
        if !ok {
            let ssrcs: Vec<u32> = a.ssrc_user.iter().filter(|(_, u)| **u == user).map(|(s, _)| *s).collect();
            for s in ssrcs {
                a.segs.remove(&s);
            }
        }
    }

    pub fn allowed(&self, user: u64) -> bool {
        self.audio.lock().unwrap().allowed.get(&user).copied().unwrap_or(false)
    }

    pub fn forget_user(&self, user: u64) {
        let mut a = self.audio.lock().unwrap();
        let ssrcs: Vec<u32> = a.ssrc_user.iter().filter(|(_, u)| **u == user).map(|(s, _)| *s).collect();
        for s in ssrcs {
            a.segs.remove(&s);
            a.ssrc_user.remove(&s);
        }
    }

    pub fn utterance(&self, u: (u64, Utterance)) {
        let _ = self.utter_tx.send(u);
    }

    pub async fn set_color(&self, user: u64, color: u32) {
        if let Some(p) = self.people.lock().await.get_mut(&user) {
            p.color = color;
        }
    }

    async fn person(&self, bot: &Bot, user: u64) -> Person {
        if let Some(p) = self.people.lock().await.get(&user) {
            return p.clone();
        }
        let p = crate::people::lookup(&bot.cache(), &bot.http(), &bot.web, &bot.db, self.guild, UserId::new(user)).await;
        self.people.lock().await.insert(user, p.clone());
        p
    }

    /// A message from the voice channel's text chat, for the log.
    pub async fn chat(&self, bot: &Bot, author: u64, msg: MessageId, content: &str, at: i64) {
        if !self.settings.log_chat() || self.is_ended() {
            return;
        }
        // an opted-out (or ignored) person's text chat stays out of the log too
        if !self.may(&bot.db, &bot.cache(), author) {
            return;
        }
        let who = self.person(bot, author).await;
        let link = format!("https://discord.com/channels/{}/{}/{msg}", self.guild, self.voice.channel);
        let mut out = self.out.lock().await;
        let shown = if content.trim().is_empty() {
            format!("[message]({link})")
        } else {
            let c: String = content.chars().take(300).collect();
            format!("{} ([message]({link}))", render::esc(&c).replace('\n', " "))
        };
        out.history.push(format!("<t:{at}:T> **{}** in chat: {shown}", render::esc(&who.name)));
        out.chat += 1;
        let said = if content.trim().is_empty() { link } else { content.replace('\n', " ") };
        out.transcript.push(format!("`{}` **{}** in chat: {said}", render::hms(at), who.name));
    }
}

// ---------------------------------------------------------------- starting

pub struct StartRequest {
    pub guild: GuildId,
    pub channel: ChannelId,
    pub starter: UserId,
}

/// Joins the voice channel and starts transcribing. Returns a sentence for the person who asked.
pub async fn start(bot: &Arc<Bot>, req: StartRequest) -> Result<String> {
    let cache = bot.cache();
    let http = bot.http();
    let voice = Target::verify(&cache, req.guild, req.channel).context("I can't see that channel.")?;
    let (channel_name, prev_status, humans, missing) = {
        let g = cache.guild(req.guild).context("I can't see this server yet. Try again in a few seconds.")?;
        let ch = g.channels.get(&req.channel).context("I can't see that channel.")?;
        let me = bot.me();
        let missing = match g.members.get(&me) {
            Some(m) => {
                let p = g.user_permissions_in(ch, m);
                let need = [
                    (p.view_channel(), "View Channel"),
                    (p.connect(), "Connect"),
                    (p.send_messages(), "Send Messages"),
                    (p.embed_links(), "Embed Links"),
                    (p.read_message_history(), "Read Message History"),
                ];
                need.iter().filter(|(ok, _)| !ok).map(|(_, n)| *n).collect::<Vec<_>>()
            },
            None => vec![],
        };
        let humans: Vec<u64> = g
            .voice_states
            .iter()
            .filter(|(u, v)| v.channel_id == Some(req.channel) && **u != me && !v.member.as_ref().is_some_and(|m| m.user.bot))
            .map(|(u, _)| u.get())
            .collect();
        (ch.name.clone(), ch.status.clone(), humans, missing)
    };
    if !missing.is_empty() {
        bail!("I need {} in <#{}>. Ask an admin to grant it.", missing.join(", "), req.channel);
    }
    {
        let sessions = bot.sessions.lock().unwrap();
        if let Some(s) = sessions.get(&req.guild) {
            bail!("I'm already transcribing <#{}> in this server.", s.voice.channel);
        }
        if sessions.len() >= bot.cfg.max_sessions {
            bail!(
                "I'm already transcribing {} calls, the most this host allows. Try again when one ends.",
                sessions.len()
            );
        }
    }

    let settings = bot.db.effective(req.guild.get(), req.channel.get());
    let mode = settings.consent();
    let (utter_tx, utter_rx) = mpsc::unbounded_channel();
    let audio = Audio::default();
    let session = Arc::new(Session {
        guild: req.guild,
        voice,
        channel_name: channel_name.clone(),
        starter: req.starter,
        started: Instant::now(),
        started_unix: now_unix(),
        settings: settings.clone(),
        audio: Mutex::new(audio),
        last_speech: Mutex::new(Instant::now()),
        out: tokio::sync::Mutex::new(Output::default()),
        people: tokio::sync::Mutex::new(HashMap::new()),
        utter_tx,
        drained: tokio::sync::Notify::new(),
        ending: AtomicBool::new(false),
        ended: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        connected: AtomicBool::new(false),
        start_card: Mutex::new(None),
        prev_status: prev_status.filter(|s| !s.is_empty()),
    });
    let mut left_out = 0;
    for u in &humans {
        session.refresh_consent(*u, &bot.db, &cache);
        left_out += usize::from(!session.allowed(*u));
    }
    {
        // claim the server before awaiting anything, so two joins can't race
        let mut sessions = bot.sessions.lock().unwrap();
        if sessions.contains_key(&req.guild) {
            bail!("I'm already joining a voice channel in this server.");
        }
        sessions.insert(req.guild, session.clone());
    }

    if let Err(e) = connect(bot, &session).await {
        bot.sessions.lock().unwrap().remove(&req.guild);
        session.ended.store(true, Ordering::Relaxed);
        let _ = bot.songbird.remove(req.guild).await;
        return Err(e);
    }
    session.connected.store(true, Ordering::Relaxed);
    info!(guild = %req.guild, channel = %req.channel, "session started");

    // the log first, so the start card can say whether there is one
    let mut logged = false;
    if let Some(log_ch) = settings.log_channel() {
        let log = open_log(bot, &session, ChannelId::new(log_ch)).await;
        logged = log.is_some();
        session.out.lock().await.log = log;
    }
    let deafened = cache.guild(req.guild).and_then(|g| g.voice_states.get(&bot.me()).map(|v| v.deaf)).unwrap_or(false);
    let info = render::StartInfo {
        channel: channel_name.clone(),
        starter: req.starter.get(),
        expire_secs: settings.expire_secs(),
        keep_last: settings.keep_last(),
        clear_on_end: settings.clear_on_end(),
        logged,
        left_out,
        opt_in: mode == Consent::OptIn,
        deafened,
    };
    match discord::send(&http, voice, render::start_card(&info)).await {
        Ok(id) => *session.start_card.lock().unwrap() = Some((id, info)),
        Err(e) => warn!("start card: {e}"),
    }
    if let Err(e) = discord::voice_status(&http, voice, STATUS_LIVE).await {
        info!("couldn't set the voice channel status ({e}); grant Set Voice Channel Status to show it");
    }

    tokio::spawn(pipeline(bot.clone(), session.clone(), utter_rx));
    tokio::spawn(ticker(bot.clone(), session.clone()));
    Ok(format!("Transcribing <#{}> now.", req.channel))
}

/// Registers the voice listeners *before* joining (so speakers already in the call get mapped),
/// then joins, retrying once: Discord's voice gateway sometimes times out the first attempt.
async fn connect(bot: &Arc<Bot>, s: &Arc<Session>) -> Result<()> {
    let call = bot.songbird.get_or_insert(s.guild);
    {
        let mut c = call.lock().await;
        c.remove_all_global_events();
        for ev in [CoreEvent::SpeakingStateUpdate, CoreEvent::VoiceTick, CoreEvent::ClientDisconnect] {
            c.add_global_event(ev.into(), Rx { session: s.clone(), db: bot.db.clone(), cache: bot.cache() });
        }
    }
    let mut last = None;
    for attempt in 1..=2 {
        let join = {
            let mut c = call.lock().await;
            c.join(s.voice.channel).await
        };
        match join {
            Ok(j) => match j.await {
                Ok(()) => {
                    let mut c = call.lock().await;
                    let _ = c.mute(true).await;
                    let _ = c.deafen(false).await;
                    return Ok(());
                },
                Err(e) => last = Some(e),
            },
            Err(e) => last = Some(e),
        }
        warn!(guild = %s.guild, attempt, "voice join failed: {:?}", last);
    }
    bail!("I couldn't connect to the voice channel ({}). Try again in a few seconds.", last.map(|e| e.to_string()).unwrap_or_default())
}

async fn open_log(bot: &Bot, s: &Session, ch: ChannelId) -> Option<Log> {
    let http = bot.http();
    let Some(to) = Target::verify(&bot.cache(), s.guild, ch) else {
        warn!(guild = %s.guild, "log channel {ch} not visible; not logging");
        return None;
    };
    let card = render::log_card(&s.channel_name, s.started_unix, true, &format!("Live transcript of <#{}>, started by <@{}>.", s.voice.channel, s.starter));
    let card_id = match discord::send(&http, to, card).await {
        Ok(id) => id,
        Err(e) => {
            warn!(guild = %s.guild, "log card: {e}; not logging");
            return None;
        },
    };
    let name = render::session_name(&s.channel_name, s.started_unix);
    let target = match discord::thread_from(&http, to, card_id, &name).await {
        Ok(t) => t,
        Err(e) => {
            info!(guild = %s.guild, "couldn't start a log thread ({e}); writing into the log channel");
            to
        },
    };
    Some(Log { target, card: Some((to, card_id)), sent: 0 })
}

/// An admin changed the log channel while this session runs. If the session had no log and now
/// should, open one (it catches up on everything said so far) and tell the call; if logging was
/// turned off, close the log. A switch from one log channel to another keeps the current log.
pub async fn log_changed(bot: &Bot, s: &Session) {
    if s.ending.load(Ordering::Relaxed) {
        return;
    }
    let want = bot.db.effective(s.guild.get(), s.voice.channel.get()).log_channel();
    let has = s.out.lock().await.log.is_some();
    let logged = match (want, has) {
        (Some(ch), false) => {
            let Some(log) = open_log(bot, s, ChannelId::new(ch)).await else { return };
            let mut out = s.out.lock().await;
            if out.log.is_some() || s.ending.load(Ordering::Relaxed) {
                // another change won the race, or the session is ending: drop this one's card
                drop(out);
                if let Some((to, card)) = log.card {
                    let _ = discord::delete(&bot.http(), to.channel, card).await;
                }
                return;
            }
            out.log = Some(log);
            true
        },
        (None, true) => {
            let log = s.out.lock().await.log.take();
            if let Some(Log { card: Some((to, card)), .. }) = log {
                let _ = discord::edit(&bot.http(), to, card, render::log_card(&s.channel_name, s.started_unix, false, "Logging was turned off partway through.")).await;
            }
            false
        },
        _ => return,
    };
    info!(guild = %s.guild, logged, "log setting changed mid-session");
    let card = {
        let mut c = s.start_card.lock().unwrap();
        c.as_mut().map(|(id, info)| {
            info.logged = logged;
            (*id, render::start_card(info))
        })
    };
    if let Some((id, body)) = card {
        let _ = discord::edit(&bot.http(), s.voice, id, body).await;
    }
}

// ---------------------------------------------------------------- running

async fn pipeline(bot: Arc<Bot>, s: Arc<Session>, mut rx: mpsc::UnboundedReceiver<(u64, Utterance)>) {
    while let Some((user, u)) = rx.recv().await {
        if u.at == DRAIN {
            s.drained.notify_one();
            break;
        }
        if s.is_ended() {
            break;
        }
        if !s.allowed(user) || s.is_paused() {
            continue;
        }
        let text = bot.asr.transcribe(u.pcm).await;
        let text = text.trim();
        let words = text.chars().any(char::is_alphanumeric);
        {
            let mut out = s.out.lock().await;
            out.utterances += 1;
            out.no_words += usize::from(!words);
        }
        // opted out or paused while it was being recognized: drop it
        if !words || !s.allowed(user) || s.is_paused() {
            continue;
        }
        let who = s.person(&bot, user).await;
        let mut out = s.out.lock().await;
        out.lines += 1;
        if !out.speakers.contains(&who.name) {
            out.speakers.push(who.name.clone());
        }
        out.transcript.push(format!("`{}` **{}**: {text}", render::hms(u.at), who.name));
        out.history.push(format!("<t:{}:T> **{}**: {}", u.at, render::esc(&who.name), render::esc(text)));
        out.pending.push((who, text.to_string(), u.at));
    }
}

async fn ticker(bot: Arc<Bot>, s: Arc<Session>) {
    let mut every = tokio::time::interval(TICK);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut n: u64 = 0;
    loop {
        every.tick().await;
        if s.is_ended() {
            return;
        }
        flush_live(&bot, &s).await;
        n += 1;
        if n.is_multiple_of(7) {
            flush_log(&bot, &s).await;
        }
        if n.is_multiple_of(20) {
            let silent = s.last_speech.lock().unwrap().elapsed();
            let limit = Duration::from_secs(s.settings.silence_min() as u64 * 60);
            if silent > limit {
                let reason = format!("Nobody spoke for {}, so I left the call.", render::minutes(s.settings.silence_min()));
                end(&bot, &s, &reason).await;
                return;
            }
            if s.started.elapsed() > Duration::from_secs(s.settings.max_hours() as u64 * 3600) {
                let reason = format!("Reached the {}-hour limit.", s.settings.max_hours());
                end(&bot, &s, &reason).await;
                return;
            }
        }
    }
}

/// Groups lines into turns: consecutive lines from one person.
fn runs(pending: Vec<(Person, String, i64)>, vanishes: Option<i64>) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for (who, text, at) in pending {
        match out.last_mut() {
            Some(t) if t.who.id == who.id => {
                t.lines.push(text);
                t.last = at;
            },
            _ => out.push(Turn { who, lines: vec![text], at, last: at, vanishes }),
        }
    }
    out
}

async fn flush_live(bot: &Bot, s: &Session) {
    let http = bot.http();
    let mut out = s.out.lock().await;
    let format = s.settings.format();
    let expire = s.settings.expire_secs() as i64;
    let now = now_unix();
    // the live board drops expired turns even when nobody is talking
    let prune = format == Format::D && expire > 0 && out.board_turns.front().is_some_and(|t| t.last + expire <= now);
    if out.pending.is_empty() && !prune {
        return;
    }
    let pending = std::mem::take(&mut out.pending);
    // a line vanishes `expire` after the turn's latest update, so a turn being added to stays up
    let vanishes = (expire > 0).then(|| now + expire);
    let keep = s.settings.keep_last() as usize;
    let to = s.voice;
    let open_secs = TURN_OPEN.as_secs() as i64;
    let new = runs(pending, vanishes);

    match format {
        Format::Off => {},
        Format::A | Format::C => {
            let limit = if format == Format::A { 3800 } else { 3500 };
            for (i, run) in new.into_iter().enumerate() {
                if i == 0
                    && let Some((open, msg, opened)) = out.turns.back_mut()
                    && open.who.id == run.who.id
                    && opened.elapsed() < TURN_OPEN
                    && open.chars() + run.chars() < limit
                    && open.vanishes.is_none_or(|v| v > now)
                {
                    open.lines.extend(run.lines);
                    open.who = run.who;
                    open.last = run.last;
                    open.vanishes = vanishes;
                    if let Some(v) = vanishes {
                        bot.db.expire_at(to.channel.get(), msg.get(), v);
                    }
                    if let Err(e) = discord::edit(&http, to, *msg, render::turn(format, open)).await {
                        warn!(guild = %s.guild, "edit turn: {e}");
                    }
                    continue;
                }
                match discord::send(&http, to, render::turn(format, &run)).await {
                    Ok(id) => {
                        if let Some(v) = vanishes {
                            bot.db.expire_at(to.channel.get(), id.get(), v);
                        }
                        out.live_ids.push(id);
                        out.turns.push_back((run, id, Instant::now()));
                    },
                    Err(e) => warn!(guild = %s.guild, "send turn: {e}"),
                }
                let cap = if keep > 0 { keep } else { 50 };
                while out.turns.len() > cap {
                    let (_, old, _) = out.turns.pop_front().unwrap();
                    if keep > 0 {
                        let _ = discord::delete(&http, to.channel, old).await;
                        bot.db.forget_message(old.get());
                        out.live_ids.retain(|m| *m != old);
                    }
                }
            }
        },
        Format::B => {
            for run in new {
                let fits = |st: &Stack, add: usize| st.turns.len() < 10 && st.turns.iter().map(Turn::chars).sum::<usize>() + add < 5500;
                let alive = |st: &Stack| st.vanishes.is_none_or(|v| v > now);
                match out.stacks.last_mut() {
                    Some(st) if alive(st) && st.turns.last().is_some_and(|t| t.who.id == run.who.id && now - t.last < open_secs) && fits(st, run.chars()) => {
                        let t = st.turns.last_mut().unwrap();
                        t.lines.extend(run.lines);
                        t.who = run.who;
                        t.last = run.last;
                        st.dirty = true;
                    },
                    Some(st) if alive(st) && fits(st, run.chars()) => {
                        st.turns.push(run);
                        st.dirty = true;
                    },
                    _ => out.stacks.push(Stack { msg: None, turns: vec![run], dirty: true, vanishes }),
                }
            }
            let mut sent = Vec::new();
            for st in out.stacks.iter_mut().filter(|st| st.dirty) {
                st.dirty = false;
                st.vanishes = vanishes;
                let body = render::stack(&st.turns, st.vanishes);
                match st.msg {
                    Some(id) => {
                        if let Some(v) = vanishes {
                            bot.db.expire_at(to.channel.get(), id.get(), v);
                        }
                        if let Err(e) = discord::edit(&http, to, id, body).await {
                            warn!(guild = %s.guild, "edit stack: {e}");
                        }
                    },
                    None => match discord::send(&http, to, body).await {
                        Ok(id) => {
                            st.msg = Some(id);
                            sent.push(id);
                            if let Some(v) = vanishes {
                                bot.db.expire_at(to.channel.get(), id.get(), v);
                            }
                        },
                        Err(e) => warn!(guild = %s.guild, "send stack: {e}"),
                    },
                }
            }
            out.live_ids.extend(sent);
            // keep the last N turns: drop whole stacks that only hold older ones
            if keep > 0 {
                while out.stacks.len() > 1 && out.stacks[1..].iter().map(|s| s.turns.len()).sum::<usize>() >= keep {
                    let old = out.stacks.remove(0);
                    if let Some(id) = old.msg {
                        let _ = discord::delete(&http, to.channel, id).await;
                        bot.db.forget_message(id.get());
                        out.live_ids.retain(|m| *m != id);
                    }
                }
            }
            if out.stacks.len() > 20 {
                out.stacks.remove(0);
            }
        },
        Format::D => {
            let n = match keep {
                1..=10 => keep,
                _ => 6,
            };
            for run in new {
                match out.board_turns.back_mut() {
                    Some(t) if t.who.id == run.who.id && now - t.last < open_secs => {
                        t.lines.extend(run.lines);
                        // the board shows a sentence or two per turn, not the whole monologue
                        let len = t.lines.len();
                        if len > 4 {
                            t.lines.drain(..len - 4);
                        }
                        t.who = run.who;
                        t.last = run.last;
                    },
                    _ => out.board_turns.push_back(run),
                }
                while out.board_turns.len() > n {
                    out.board_turns.pop_front();
                }
            }
            if expire > 0 {
                out.board_turns.retain(|t| t.last + expire > now);
            }
            let turns: Vec<Turn> = out.board_turns.iter().cloned().collect();
            let body = render::board(&turns, true);
            match out.board {
                Some(id) => {
                    if let Err(e) = discord::edit(&http, to, id, body).await {
                        warn!(guild = %s.guild, "edit board: {e}");
                    }
                },
                None => match discord::send(&http, to, body).await {
                    Ok(id) => {
                        out.board = Some(id);
                        out.live_ids.push(id);
                    },
                    Err(e) => warn!(guild = %s.guild, "send board: {e}"),
                },
            }
        },
    }
}

async fn flush_log(bot: &Bot, s: &Session) {
    let http = bot.http();
    let (target, chunks) = {
        let mut guard = s.out.lock().await;
        let out = &mut *guard;
        let Some(log) = out.log.as_mut() else { return };
        if log.sent >= out.history.len() {
            return;
        }
        let mut chunks = vec![String::new()];
        for line in &out.history[log.sent..] {
            let line: String = line.chars().take(1900).collect();
            if chunks.last().unwrap().len() + line.len() + 1 > 1900 {
                chunks.push(String::new());
            }
            let c = chunks.last_mut().unwrap();
            if !c.is_empty() {
                c.push('\n');
            }
            c.push_str(&line);
        }
        log.sent = out.history.len();
        (log.target, chunks)
    };
    for c in chunks {
        if let Err(e) = discord::send(&http, target, serde_json::json!({ "content": c, "flags": 1 << 2 })).await {
            warn!(guild = %s.guild, "log write: {e}");
        }
    }
}

// ---------------------------------------------------------------- pausing and ending

pub async fn set_paused(bot: &Bot, s: &Session, paused: bool) {
    s.paused.store(paused, Ordering::Relaxed);
    if paused {
        s.audio.lock().unwrap().segs.clear();
    }
    let status = if paused { STATUS_PAUSED } else { STATUS_LIVE };
    let _ = discord::voice_status(&bot.http(), s.voice, status).await;
}

/// Ends a session: final writes, end card, status restored, voice left. Safe to call twice.
pub async fn end(bot: &Bot, s: &Session, reason: &str) {
    if s.ending.swap(true, Ordering::Relaxed) {
        return;
    }
    let http = bot.http();
    bot.sessions.lock().unwrap().remove(&s.guild);
    if let Err(e) = bot.songbird.remove(s.guild).await {
        info!(guild = %s.guild, "leaving voice: {e:?}");
    }
    info!(guild = %s.guild, "session ended: {reason}");

    // last words: finish what each speaker was still saying, and wait (up to 10 s) for
    // recognition to catch up, so pressing Stop doesn't eat the final lines
    let leftovers: Vec<(u64, Utterance)> = {
        let mut a = s.audio.lock().unwrap();
        let users = a.ssrc_user.clone();
        let allowed = a.allowed.clone();
        a.segs
            .drain()
            .filter_map(|(ssrc, mut seg)| {
                let user = *users.get(&ssrc)?;
                allowed.get(&user).copied().unwrap_or(false).then_some(())?;
                Some((user, seg.flush()?))
            })
            .collect()
    };
    if !s.is_paused() {
        for l in leftovers {
            s.utterance(l);
        }
    }
    let _ = s.utter_tx.send((0, Utterance { pcm: Vec::new(), at: DRAIN }));
    let _ = tokio::time::timeout(Duration::from_secs(10), s.drained.notified()).await;
    s.ended.store(true, Ordering::Relaxed);

    flush_live(bot, s).await;
    flush_log(bot, s).await;
    let secs = s.started.elapsed().as_secs();
    let mut out = s.out.lock().await;

    let now = now_unix();
    let expire = s.settings.expire_secs() as i64;
    if let Some(id) = out.board {
        let turns: Vec<Turn> = out.board_turns.iter().cloned().collect();
        let _ = discord::edit(&http, s.voice, id, render::board(&turns, false)).await;
        if expire > 0 {
            bot.db.expire_at(s.voice.channel.get(), id.get(), now + expire);
        }
    }
    if s.settings.clear_on_end() {
        // the sweeper deletes them within seconds; lines that already expired aren't touched
        if expire > 0 {
            bot.db.expire_channel_now(s.voice.channel.get(), now);
        } else {
            for id in &out.live_ids {
                bot.db.expire_at(s.voice.channel.get(), id.get(), now);
            }
        }
    }
    info!(guild = %s.guild, utterances = out.utterances, without_words = out.no_words, lines = out.lines, "session stats");

    let mut logged = false;
    if let Some(log) = out.log.take() {
        let speakers = if out.speakers.is_empty() { "Nobody spoke.".to_string() } else { format!("Speakers: {}.", render::esc(&out.speakers.join(", "))) };
        let summary = format!("Ran for {}. {speakers} {} lines, {} chat messages.", render::duration(secs), out.lines, out.chat);
        let ext = match s.settings.log_file() {
            LogFile::Md => Some("md"),
            LogFile::Txt => Some("txt"),
            LogFile::Off => None,
        };
        if let Some(ext) = ext {
            // markdown needs a hard break (two spaces) to keep one line per entry
            let mut file = format!("# {}\n\n", render::session_name(&s.channel_name, s.started_unix));
            file.push_str(&out.transcript.join("  \n"));
            file.push('\n');
            if ext == "txt" {
                file = file.replace("**", "").replace('`', "").replace("  \n", "\n").replacen("# ", "", 1);
            }
            let slug: String = s.channel_name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
            let name = format!("{slug}-{}.{ext}", render::utc(s.started_unix).replace([' ', ':'], "-").replace("-UTC", ""));
            if let Err(e) = discord::send_file(&http, log.target, serde_json::json!({ "content": "Full transcript:" }), &name, file.into_bytes()).await {
                warn!(guild = %s.guild, "log file: {e}");
            }
        }
        if let Some((to, card)) = log.card {
            let _ = discord::edit(&http, to, card, render::log_card(&s.channel_name, s.started_unix, false, &summary)).await;
        }
        logged = true;
    }

    let card = render::end_card(&render::EndInfo { reason, secs, speakers: out.speakers.clone(), lines: out.lines, logged });
    if let Err(e) = discord::send(&http, s.voice, card).await {
        warn!(guild = %s.guild, "end card: {e}");
    }
    let start = s.start_card.lock().unwrap().take();
    if let Some((id, info)) = start {
        let _ = discord::edit(&http, s.voice, id, render::start_card_closed(&info)).await;
    }
    let _ = discord::voice_status(&http, s.voice, s.prev_status.as_deref().unwrap_or("")).await;
}

/// The voice channel changed: leave when no humans are left, or when the bot was moved out.
pub async fn on_voice_change(bot: &Bot, guild: GuildId) {
    let Some(s) = bot.sessions.lock().unwrap().get(&guild).cloned() else { return };
    if !s.connected.load(Ordering::Relaxed) {
        return;
    }
    let me = bot.me();
    let cache = bot.cache();
    let (humans, mine) = {
        let Some(g) = cache.guild(guild) else { return };
        let humans = g
            .voice_states
            .iter()
            .filter(|(u, v)| v.channel_id == Some(s.voice.channel) && **u != me && !v.member.as_ref().is_some_and(|m| m.user.bot))
            .count();
        (humans, g.voice_states.get(&me).and_then(|v| v.channel_id))
    };
    if mine != Some(s.voice.channel) {
        end(bot, &s, "I was disconnected from the call.").await;
    } else if humans == 0 {
        let reason = "Everyone left the call, so I left too.".to_string();
        end(bot, &s, &reason).await;
    }
}

/// Someone joined the session's channel: refresh their consent, and post the notice once.
pub async fn on_join(bot: &Bot, guild: GuildId, user: UserId, is_bot: bool) {
    let Some(s) = bot.sessions.lock().unwrap().get(&guild).cloned() else { return };
    if is_bot || user == bot.me() {
        return;
    }
    s.refresh_consent(user.get(), &bot.db, &bot.cache());
    let opted_in_mode = s.consent_mode() == Consent::OptIn;
    let consent = bot.db.consent(user.get(), guild.get());
    if consent.choice().is_some() || bot.db.is_ignored(guild.get(), user.get()) {
        return; // they already chose (or an admin did); no need to tell them
    }
    let show = match s.settings.notice() {
        crate::db::Notice::Off => false,
        crate::db::Notice::Once => bot.db.first_notice(guild.get(), user.get()),
        crate::db::Notice::Every => true,
    };
    if !show {
        return;
    }
    // the heads-up is clutter once it's been seen: the sweeper deletes it after two minutes
    match discord::send(&bot.http(), s.voice, render::join_notice(user.get(), opted_in_mode)).await {
        Ok(id) => bot.db.expire_at(s.voice.channel.get(), id.get(), now_unix() + 120),
        Err(e) => warn!(guild = %guild, "join notice: {e}"),
    }
}

/// Every live session, for shutdown.
pub fn all(bot: &Bot) -> Vec<Arc<Session>> {
    bot.sessions.lock().unwrap().values().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: u64) -> Person {
        Person { id, name: format!("p{id}"), avatar: String::new(), color: 0 }
    }

    #[test]
    fn runs_group_consecutive_lines() {
        let r = runs(vec![(p(1), "a".into(), 1), (p(1), "b".into(), 2), (p(2), "c".into(), 3), (p(1), "d".into(), 4)], None);
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].lines, vec!["a", "b"]);
        assert_eq!(r[2].lines, vec!["d"]);
    }
}
