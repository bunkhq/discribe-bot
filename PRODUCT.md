# Discribe Bot: product plan

Status: **the original design plan (2026-12-14), kept for reference.** The bot has been built since, and some details changed along the way:
- the default model is now Cohere Transcribe 2 Nano, through transcribe-cpp 0.6
- the voice status reads "🔴 Transcribing..."
- a person's latest opt-in or opt-out wins, and a choice for every server replaces their per-server ones

For how it works now, see the [README](README.md) and [docs](docs/).

Discribe Bot joins a Discord voice channel on command, transcribes what people say, and writes it into the voice channel's text chat as embeds colored from each speaker's avatar (the same color the Discribe desktop app uses). Admins decide whether those lines expire, whether sessions are kept in a log channel (with the text chat merged in), and who may start or stop it. Anyone can opt out, in one server or everywhere.

Design prototypes for every message the bot sends: [`prototypes/embeds.html`](prototypes/embeds.html) (open it in a browser; it has Discord's dark and light themes and a live port of the avatar color algorithm).

## Decisions so far

| Question | Decision |
|---|---|
| Languages | English only. Parakeet models on the CPU. |
| Consent | Opt-out, with notices that can't be turned off: the voice channel status, the session start card, and a one-time notice to people who join mid-call. Admins can switch their server to opt-in. |
| Hosting | **Self-hosted** (2026-12-14). Each server owner, or a community, runs their own copy under their own bot application, on their own PC, VPS or bot host, with the speech model of their choice. We make it as easy as possible to install and run, instead of operating one public bot. See [Self-hosting](#self-hosting). |
| Speech model | Parakeet Unified 0.6B by default, with the 110M model as the light option. Self-hosters can pick any model Discribe's catalog offers, a path to their own GGUF, or an HTTP endpoint (see [Self-hosting](#self-hosting)). |
| Live format | **A Turns** by default. A, B Stack, C Cards and D Live board are all admin options, per server or per voice channel (confirmed 2026-12-14). |
| Log format | Proposed: a session card in the log channel, the transcript as plain text in a thread, and a `.md` file attached at the end. |

## Self-hosting

Decided 2026-12-14: Discribe Bot ships as software people run themselves, not as one public bot we operate.

**What changes**
- **Each install is its own Discord application** with its own token, created by whoever hosts it. Most installs stay far below 100 servers and 10,000 users, so App Verification and the privileged-intent review rarely apply. Message Content is a toggle the host flips in their own Developer Portal.
- **Capacity is the host's machine.** The admission cap (concurrent sessions) is a host setting, filled in by a quick benchmark on first run, instead of a number we tune for a shared box. Section 6's table becomes sizing advice for hosts.
- **The host is responsible for their data.** Consent notices, retention and opt-outs stay built in and can't be disabled, but the privacy obligations sit with whoever runs the copy. We ship a privacy notice template they fill in.
- **Model choice is the host's.** Recognition goes through one backend interface with three kinds:
  1. Local transcribe-cpp models: any key from Discribe's catalog (downloaded and hash-checked on first use), or a path to a GGUF file.
  2. CPU, Vulkan, CUDA or Metal acceleration, picked at build time per release asset.
  3. An OpenAI-compatible `/v1/audio/transcriptions` endpoint, which covers a local whisper server, faster-whisper-server, and hosted APIs (Groq, OpenAI). The setup says plainly that voice then leaves the machine.

**Making it easy**
- One download per platform (Windows, macOS, Linux x86_64 and arm64), plus a Docker image. libopus is built in, so nothing else is installed.
- `discribe-bot setup`: a first-run wizard that asks for the token, checks the intents and permissions, picks and downloads a model, runs the benchmark, and prints the invite link.
- One `discribe.toml` for host settings: token, model, concurrency, data folder, log level. Per-server settings stay in the bot's slash commands, stored in SQLite in the data folder.
- `discribe-bot doctor` checks the token, intents, permissions in each server, the model file, and whether the CPU keeps up.
- Updates: a new release is a binary swap or a new image tag; the database migrates itself on start.
- Ready-made service files: a systemd unit, a Windows scheduled task, and a Pterodactyl egg for bot hosts like SparkedHost.

## 1. What the bot does

1. `/discribe join` in (or for) a voice channel. The bot connects, sets the channel's voice status to "🔴 Transcribing · /discribe optout to skip", and posts the start card.
2. For each person who hasn't opted out, audio is decrypted (DAVE), decoded, split into utterances by voice activity detection, and transcribed. Opted-out people's audio is dropped before decryption: it is never decrypted, decoded, transcribed or logged.
3. Finished lines go to the voice channel's chat in the server's chosen format. A line appears 0.5 to 1.5 s after the speaker pauses, never word by word.
4. If logging is on, lines and the voice channel's text chat go to the log thread, batched every 10 s.
5. When the last human leaves, the bot posts the end card, restores the previous voice channel status, and leaves. It also leaves after a configurable stretch with no speech, or when a session hits its length limit.

## 2. Permissions, scopes and intents

### Bot permissions

| Permission | Bit | Why | Needed |
|---|---|---|---|
| View Channel | `1 << 10` | See the voice channel, its chat, and the log channel | Required |
| Send Messages | `1 << 11` | Post lines and cards | Required |
| Embed Links | `1 << 14` | Embeds | Required |
| Read Message History | `1 << 16` | Find and clean up its own messages after a restart | Required |
| Connect | `1 << 20` | Join the voice channel | Required |
| Attach Files | `1 << 15` | Transcript file at the end of a logged session | Recommended |
| Speak | `1 << 21` | Optional join chime ("this call is being transcribed") | Recommended |
| Create Public Threads | `1 << 35` | One thread per session in the log channel | Recommended |
| Send Messages in Threads | `1 << 38` | Write the transcript into that thread | Recommended |
| Set Voice Channel Status | `1 << 48` | The red-dot status while listening. A connected bot needs only this, not Manage Channels. | Recommended |

- **Minimal integer: `1133568`.** It covers the required rows. The bot can transcribe, but it has no status indicator, no threads, no file and no chime.
- **Recommended integer: `281784217619456`.** It covers every row.
- **Not requested:** Administrator, Manage Messages (a bot can delete its own messages without it), Manage Channels, Move Members, Mention Everyone, Manage Webhooks. Ask for nothing else. Admins rightly distrust bots that want Administrator.

Invite URL (guild install only; turn off User Install in the Developer Portal):

```
https://discord.com/oauth2/authorize?client_id=<APP_ID>&scope=bot%20applications.commands&permissions=281784217619456&integration_type=0
```

Scopes: `bot` and `applications.commands`. Command contexts: guild only.

On every join and every settings change, the bot checks its permissions in the target channels. If one is missing, it says which one and where, instead of failing silently.

### Gateway intents

| Intent | Privileged | Why |
|---|---|---|
| `GUILDS` | No | Channels, roles, permission checks |
| `GUILD_VOICE_STATES` | No | Who is in the call, auto-leave, member objects with guild avatars |
| `GUILD_MESSAGES` | No | Receive messages from the voice channel's chat for the log |
| `MESSAGE_CONTENT` | **Yes** | Only for quoting text chat in the log |

`GUILD_MEMBERS` and `GUILD_PRESENCES` are not needed: voice state events carry the member, including their guild avatar.

**Thresholds (Discord change log, 2026-06-10).** Privileged intents are free to toggle until the app is accessible to **10,000 users**, counted across all its servers. A few big servers get you there fast. After that, you must apply within 90 days and re-apply every year. Separately, **App Verification** is still required to grow past **100 servers**: the team owner verifies their identity through Stripe, and the app needs a privacy policy and terms URL.

Message Content can be denied, because Discord rejects uses it considers possible without passive reading. The log must keep working without it: 💬 lines then read "message from Kohl" and link to the original instead of quoting it. Build that fallback from day one and switch on it from the intent flag Discord actually grants.

## 3. Commands and settings

Two top-level commands, so Discord's own permission system gives them sensible defaults. Admins can re-scope either one under Server Settings › Integrations.

- `/discribe`: for everyone (`default_member_permissions` unset)
- `/discribe-admin`: Manage Server by default (`default_member_permissions = MANAGE_GUILD`)

### `/discribe` (everyone)

| Command | Who can use it | What it does |
|---|---|---|
| `join [channel]` | Whoever the server's **Who can start** setting allows (default: anyone connected to that voice channel) | Start a session. If every slot is taken, shows the busy card and queues. |
| `leave` | The person who started the session, anyone with Move Members, or the server's **Who can stop** role | End the session now |
| `pause` / `resume` | Same as `leave` | Stop transcribing without leaving. The status changes to "⏸ Paused". |
| `optout [here\|everywhere]` | Anyone | Stop being transcribed or logged in this server or in every server. Takes effect on the next audio packet. |
| `optin [here\|everywhere]` | Anyone | Undo an opt-out. In opt-in servers, this is how someone joins in. |
| `me` | Anyone | Shows your opt-out state, your color, and what Discribe stores about you (ephemeral) |
| `color <#hex\|auto>` | Anyone | Override your stripe color, or go back to the avatar color |
| `forget [here\|everywhere]` | Anyone | Delete your lines from the live chat and log threads the bot wrote. Asks for confirmation first. |
| Message command **Remove this line** | The speaker, or anyone with Manage Messages | Delete one transcribed line, live or logged |

Buttons on the start card do the common ones in place: **Don't transcribe me** (`optout here`) and **Stop** (`leave`, permission-checked).

### `/discribe-admin` (Manage Server by default)

`/discribe-admin settings` opens an ephemeral Components V2 panel with select menus, so admins don't have to learn 30 subcommands. Every setting below is also reachable as `/discribe-admin set <setting> <value>` for scripting and screen readers. Settings are per server, and any of them can be overridden per voice channel.

| Group | Setting | Values (default in bold) |
|---|---|---|
| Access | Channels | **all voice channels** / allow list / deny list |
| | Who can start | **anyone in the call** / role(s) / Manage Channels only |
| | Who can stop or pause | **starter + Move Members** / role(s) / anyone in the call |
| | Bot manager role | none / role (gets `/discribe-admin` without Manage Server) |
| Session | Auto-join | **off** / join channel X when N people are in it |
| | Leave after silence | 5 to 120 min, **30** |
| | Max session length | 1 to 12 h, **4 h** |
| Live chat | Format | **A Turns** / B Stack / C Cards / D Live board / off (log only) |
| | Lines expire | **never** / after 1 to 1440 min / keep last N turns / both |
| | Partial lines (D only) | **off** / on |
| Log | Log channel | **none** / channel |
| | Layout | **thread per session** / straight into the channel |
| | Include text chat | **on** / off |
| | Attach transcript file | **.md** / .txt / off |
| | Log retention | **forever** / delete threads after N days |
| Consent | Mode | **opt-out** / opt-in |
| | Join notice | off / **once per person per server** / every session |
| | Join chime | **off** / on |
| Text | Profanity | **off** / mask slurs / mask all (reuses Discribe's `censor.rs`) |
| | Name fixes | list of heard-as to write-as pairs, e.g. "cole" → "Kohl" |
| | Stripe colors | **app-exact** / balanced (darker band that also reads on light theme) |

**The bot never sends a direct message to anyone, for any reason** (decided 2026-12-14). Every notice, confirmation and error goes into the server: the voice channel's chat, the log channel, or an ephemeral reply to the person's own command. The code enforces it: the one function that sends messages refuses DM channels, and no code path opens one.

Settings that can't be turned off: the start card, the voice channel status while listening (when the permission is granted), and a user's opt-out. **No admin setting can override a user's opt-out.** A global opt-out beats a server's opt-in mode. An opted-out person's text chat is left out of the log too.

## 4. Stack

**Recommendation: Rust**, with a go/no-go spike before anything else.

- serenity + poise for the gateway and commands, songbird 0.6.1 with the `receive` feature for voice, and transcribe-cpp for recognition (the same crate as the app).
- Reuse from Discribe: `avatar.rs` `dominant()`, `asr.rs`, `vad.rs` (Silero), `tidy.rs`, `censor.rs`/`slurs.rs` (including the second-model slur check), the pinned model list in `models.rs`, and the heard-as logic from `names.rs`. These are copies for now. A shared crate in the Discribe repo can come later.
- Speech recognition runs in a **separate worker process** from day one. A ggml crash or out-of-memory then can't drop everyone's voice connection, and moving recognition to another box later is a config change.

Why Rust rather than TypeScript: recognition, voice activity detection, text cleanup and the color algorithm already exist in Rust, and porting them would take longer than writing the slash-command code. A Rust bot also idles at about 20 MB instead of Node's 100+ MB, on a box where the model takes about 1 GB.

**The risk is voice receive under DAVE.** DAVE has been mandatory since 2026-03-01: a connection without it is closed with code 4017. Both ecosystems use the same Rust `davey` crate for the MLS cryptography. What differs is the receive code around it.

- **songbird:** DAVE support landed in 0.6.0 (2026-04-05). Receive under DAVE is lightly tested. PR #314 fixed an RTP-extension offset bug and a MAC alignment bug that mangle received audio. It was closed unmerged on 2026-10-04, and a comment on 2026-12-12 says the bug is still there. Issue #310 (receive stalls after a key change) is open.
- **@discordjs/voice:** the receive decrypt bug (discord.js #11449, March 2026) is fixed, and 0.19.2 with `@snazzah/davey` 0.1.12 reportedly works. The maintainers still describe receive as "it may work". `@snazzah/davey` must be listed as a production dependency.

**Spike (1 to 2 days):** a bot joins a DAVE call with 4 people for 30 minutes while people join and leave (each join or leave changes the MLS epoch). Pass if decrypt failures are rare and recover on their own, and the audio is clean. If songbird fails, fork it, apply the #314 fixes ourselves with a test, and offer them upstream. If that isn't solid within about 3 days, fall back: a thin TypeScript front (discord.js + @discordjs/voice) streams per-user PCM to the same Rust worker. Everything below the worker's socket is reused either way.

## 5. Architecture

```
Discord gateway + voice (UDP, DAVE)
        │
  bot process (Rust) ─ commands, sessions, permission checks, output scheduler, expiry, log writer
        │  per-user Opus ─► DAVE decrypt (skipped for opted-out users) ─► decode ─► 16 kHz mono
        │  ─► Silero VAD per speaker ─► utterances (max ~15 s)
        ▼  local socket, framed PCM + utterance boundaries
  asr worker (Rust, transcribe-cpp) ─ fair queue across guilds ─► text
        ▼
  post-process: tidy, profanity, name fixes ─► output scheduler (1 request per channel per 1.5 s) ─► Discord REST
        │
  SQLite (WAL): config, opt-outs, session state, message ids
```

**Output scheduler.** Each channel gets one request every 1.5 s at most, and that request carries everything that changed: lines appended to open turns, new turns, and expiry edits. That keeps the bot well under Discord's buckets (about 5 sends and 5 edits per 5 s per channel, and 50 requests per second for the whole bot). It reads the `X-RateLimit-*` headers instead of hardcoding limits. It never retries a 403 or 404: 10,000 invalid requests in 10 minutes gets the bot's IP temporarily banned by Cloudflare.

**Admission and fairness.** A global cap on live sessions comes from the measured capacity of the box (section 6). Each server gets one session by default, raised by the owner for big servers. A request over the cap gets the busy card and a queue position. If a session's recognition lag passes about 10 s, it switches to the small model until it catches up, and the start card shows "running behind".

**Storage.** SQLite in WAL mode is plenty until well past thousands of servers. Move to Postgres only if the bot ever runs as several processes. Tables: `guild_config`, `channel_override`, `optout(user_id, guild_id NULL = global)`, `user_pref`, `session` (active sessions, used to resume after a restart), `bot_message(channel_id, message_id, session_id, speaker_ids, delete_at)` for expiry and `forget`, and `avatar_color(avatar_hash → rgb)`. **The database holds no transcript text and no audio.** Transcripts live only in the Discord messages. The end-of-session file is built from an in-memory buffer, so it is lost if the bot crashes mid-session; the thread still has every line.

**Sharding.** Discord requires shards from 2,500 servers. One process with automatic sharding covers that for a long time, because the CPU runs out on recognition long before the gateway is a problem. Voice connections are per server and don't care about shards.

**Logging.** `tracing` writes JSON to stdout, which systemd's journal collects, plus a rotating file. Logs hold ids, timings and errors only: never transcript text, never audio, never message content.

**Monitoring.**
- A Prometheus `/metrics` endpoint on localhost: active sessions, queue depth, recognition speed vs real time, line lag (p50 and p95), 429 count, DAVE decrypt failures, reconnects.
- A heartbeat to healthchecks.io or Uptime Kuma.
- Alerts to a private Discord webhook in your own server.
- `/discribe-owner status` (owner-only, registered in your dev server only) for a quick look.

**Updates and restarts.**
- GitHub Actions builds a Linux x86_64 release binary for the VPS's distro and attaches it to a release.
- `deploy.sh` downloads it, checks the hash, swaps a `current` symlink, and runs `systemctl restart discribe-bot discribe-asr`.
- On SIGTERM, the bot posts "Restarting, back in about 20 s" in live sessions, flushes the logs, and leaves voice.
- On start, it rejoins the sessions recorded as active, so a deploy is a short gap rather than an ended session.
- Slash commands are re-registered only when their definitions' hash changes.
- Model files are downloaded at deploy time from the revisions pinned in Discribe's `models.rs`, and their size and hash are checked.

**Backups.** A nightly SQLite `.backup`, copied off the box with restic (to Backblaze B2 or similar). The database is small, because it holds only config and ids.

**Environments.** A second application, "Discribe Dev", runs against your test server (`DISCORD_DEV_GUILD_ID`). It can run on the current SparkedHost plan or on the same VPS as a second systemd unit.

## 6. Hosting and capacity

Recognition is the whole cost. Discribe's own benchmark figures (Handy's, in `models.rs`), CPU only on a Ryzen 7 4750U laptop chip:

| Model | English word error rate | Speed, whole chip |
|---|---|---|
| Parakeet Unified 0.6B (Q8) | 3.99% | ~14× real time |
| Parakeet TDT-CTC 110M | 6.11% | ~50× real time |

A call needs about 1× real time of recognition while someone is talking (people rarely talk over each other for long), plus headroom. Rough capacity, assuming one core is kept for the bot, Opus decoding and voice activity detection. **These are estimates; measure on the real box** with the app's bench (`DISCRIBE_BENCH_MODEL=… DISCRIBE_BENCH_WAV=… cargo test bench_decoding`) before setting the cap.

| Box | Price | 0.6B calls at once | 110M calls at once | Notes |
|---|---|---|---|---|
| SparkedHost Advanced+ (yours) | $4/mo | ~1, no headroom | ~3 | 1.1 shared vCPU, 3 GB, Pterodactyl. A native binary needs a generic egg or a Node wrapper that spawns it. Check outbound UDP and the fair-use policy for sustained CPU load. |
| SparkedHost Ultimate | $10/mo | ~3 | ~10 | Same caveats as Advanced+ |
| Contabo Cloud VPS 20 | ~€7–9/mo | ~5–7 | ~20 | 6 shared vCPU, 12 GB, root. Contabo oversubscribes, so measure CPU steal (`mpstat 1`) under load. |
| Contabo Cloud VPS 30 | ~€15–17/mo | ~7–10 | ~25+ | 8 shared vCPU, 24 GB |
| Contabo Cloud VDS S | ~$37/mo | dedicated cores | | Move here if steal on the VPS goes over ~10% |
| Hetzner CCX13 | ~€43/mo since June 2026 | | | Dedicated vCPU, but no longer cheap |

**Yes, get a VPS.** Pterodactyl bot plans are built for mostly idle JavaScript bots. This bot runs CPU-bound native code all the time and needs systemd, root and a second process. **Contabo Cloud VPS 20** is a sensible start for the bot, the recognition worker and SQLite together.
- Keep Advanced+ for the dev bot, or cancel it.
- Check AVX2 on any box (`grep -c avx2 /proc/cpuinfo`). ggml is several times slower without it. Some budget lines (SparkedHost's Budget VPS was listed on 2011-era Xeons) don't have it.

**Other CPU models worth benchmarking.** Error rates are English averages from each vendor. Speeds are from Discribe's catalog (CPU only, Ryzen 7 4750U) where the model is in it.

| Model | Size | English WER | CPU speed | Notes |
|---|---|---|---|---|
| Parakeet Unified 0.6B (default) | 0.6B | 3.99% | ~14× | Already in transcribe-cpp |
| Parakeet TDT 0.6B v2 | 0.6B | 4.11% | ~14× | Already in transcribe-cpp |
| Canary 180M Flash | 180M | 5.98% | ~22× | Already in transcribe-cpp. The middle tier. |
| Parakeet TDT-CTC 110M (overload tier) | 110M | 6.11% | ~50× | Already in transcribe-cpp |
| Qwen3-ASR 0.6B | 0.6B | 4.23% | ~5× | Too slow per dollar here |
| Cohere Transcribe 2 Nano | 450M | 5.22% | no CPU figures yet | Apache 2.0, 14 languages, word timestamps. Released 2026-12-07. GGUF builds via CrispASR and a Rust port (`cohere_transcribe_rs`) exist. Not in transcribe-cpp yet. Re-check in a month. |
| Cohere Transcribe 2 | 2B | 4.39% | heavy on CPU | Needs a GPU to be worth it |
| Moonshine v2 Small / Medium | 123M / 245M | 7.84% / 6.65% | very fast, true streaming | MIT, runs through sherpa-onnx. Streaming makes word-by-word partials cheap (format D). Less accurate, and it may repeat itself on hard audio. |
| Whisper Large v3 Turbo | 0.8B | 4.38% | ~1.4× | Far too slow on CPU |

Discord audio is conversational and messy, closer to meeting benchmarks (AMI) than to read speech. Rank models with a recording of real calls, not leaderboard averages. The worker should load any transcribe-cpp model by catalog key, so switching models is a config change.

**Hosted speech APIs** need almost no CPU, but they cost money for every minute spoken, and voice goes to another company. That has to be in the privacy policy and in the consent text. A server with 3 hours of talk a day is about 5,400 speech-minutes a month, which costs roughly $4 to $40 a month for that one server depending on the provider. These are last-known list prices from Groq and Deepgram; check current pricing. The worker interface should allow an API backend later, for a paid tier or for overflow. It shouldn't be the default.

## 7. Avatar colors

- Port `dominant()` (captions/app/src/avatar.rs:186) exactly.
  - Iterator `max_by` returns the **last** of equal maxima; keep that tie-break.
  - The app gets premultiplied BGRA and divides by alpha. Feed straight RGBA from the `image` crate and skip the division.
- Use the avatar URL the app uses (phoenix/state.rs:585):
  1. The guild avatar, `.png?size=128`.
  2. Otherwise the user avatar.
  3. Otherwise `embed/avatars/{(id >> 22) % 6}.png`.
- The app scales to 64×64 with WIC HighQualityCubic. On Linux, use the `image` crate's CatmullRom. The two resamplers differ slightly, so near-tie images can rarely land in a neighbouring hue bin.
  - Add a golden test: export the colors the app computes for about 50 real avatars on Windows, and assert that the bot matches each channel within ±2.
- Cache the color by avatar hash. Animated avatars use the first frame (the `.png` URL gives it).
- `fit_color` (settings.rs:280) does **not** apply. It fits text contrast against a backdrop the app knows, and the bot can't know a viewer's theme. An embed stripe isn't text.
  - Downside: grey-avatar stripes (lightness 0.75 to 0.88) nearly vanish on light theme. That is the reason for the optional "balanced" stripe setting.

## 8. Cautions

**Consent and law**
- In places that require every party's consent to recording (California, Illinois and others), and under GDPR in the EU, a transcript is personal data.
  - Silent opt-out is not enough. Hence the notices that can't be turned off, the opt-in mode, `forget`, and retention settings.
  - The server admin who starts it and you as the operator both carry risk. The privacy policy and terms should say who is responsible for what.
- Never store audio. Never train models on transcripts or messages.
- Never build voice-print speaker identification. Speakers come from Discord's SSRC-to-user mapping, which keeps the bot clear of biometric laws such as Illinois' BIPA.
- Discord users can be 13 to 17, and Discord made teen-by-default safety settings standard in 2026. Keep the defaults conservative.

**Discord policy**
- I couldn't fetch the Developer Policy page (HTTP 403), so this is from memory and needs checking against the current text. It requires a privacy policy, using data only for the bot's stated purpose, deleting data on request, no selling of data, and no training AI on message content without permission.
- Voice receive isn't documented or officially supported by Discord. A protocol change could break the product with no notice. Watch the change log and the songbird and discord.js trackers.
- DAVE makes the bot a member of the call's encryption group, so it shows up in the call's end-to-end encryption verification. Turning end-to-end encrypted speech into plain text in a channel undoes what people may expect from that, so the start card says so.

**Accuracy**
- Mistranscriptions get attributed to real people, permanently if logged. Hence Remove this line, `forget`, and a profanity option.
- Port Discribe's slur check (a second model must agree) before launch. A hallucinated slur in a big server is how a bot gets reported.
- Gate recognition on voice activity detection, so noise doesn't become invented sentences.

**Operations**
- If the bot is server-deafened, it receives nothing. Detect that from its voice state and say so on the start card.
- Voice channel status is shared with humans. Save the previous status and restore it when the bot leaves.
- Channel obfuscation went live for all bots on 2026-11-16: the bot can't see channels it lacks View Channel in. Settings pickers must only offer channels the bot can see, and must check its permissions there.
- Rate limits are per channel and global. Invalid requests (403, 404, 429) count toward the Cloudflare ban, so never retry them blindly.
- Verification at 100 servers needs the Stripe identity check, a privacy policy URL and a terms URL. Write both before going public.

## 9. Next steps (after approval)

1. Confirm the log layout (thread per session as default) from `prototypes/embeds.html`.
2. Get a VPS and run the recognition bench on it, so the session cap is measured instead of guessed.
3. DAVE receive spike, go/no-go (section 4).
4. Skeleton: commands, settings storage, session lifecycle, output scheduler, with recognition stubbed.
5. Wire in the recognition worker, color port with golden test, expiry, log threads.
6. Privacy policy, terms, dev bot, then a closed beta in a few servers.
