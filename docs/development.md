# Development

## Building

You need Rust (stable), CMake and a C++ compiler. libopus and transcribe.cpp are built from source.

```sh
cargo build --release -p discribe-bot
cargo test -p discribe-bot
```

On Windows, Visual Studio Build Tools covers CMake and the compiler. `scripts/cargo.ps1` runs cargo at below-normal priority on 8 cores with Build Tools' CMake on PATH, and the `quick` profile builds faster than `release`:

```powershell
powershell -NoProfile -File scripts\cargo.ps1 build --profile quick -p discribe-bot
```

For local testing, put `DISCORD_BOT_TOKEN` and `DISCORD_DEV_GUILD_ID` in `.env` (see `.env.example`). With a dev server set, slash commands register there instantly instead of globally.

## Layout

| Path | What's there |
|---|---|
| `crates/bot` | the bot |
| `crates/color` | the avatar color algorithm, ported from Discribe's `avatar.rs` |
| `crates/probe` | a tool that records a DAVE-encrypted call to check voice receive works |
| `crates/asr-check` | runs a speech model over the probe's recordings and prints accuracy stats, never the text |
| `prototypes/embeds.html` | design prototypes for the transcript messages |
| `assets/discord/` | art for the Developer Portal (`avatar.png` 1024x1024, `banner.png` 1360x480, with `.svg` sources) |

Inside `crates/bot/src`:

| File | What it does |
|---|---|
| `main.rs` | startup and Discord events |
| `setup.rs` | first-start token setup |
| `session.rs` | one transcription: joining, posting lines, the log, ending |
| `voice.rs` | turns incoming audio into utterances |
| `asr.rs` | the speech recognition worker process |
| `commands.rs` | slash commands and buttons |
| `render.rs` | every message the bot posts |
| `discord.rs` | the only code that talks to Discord, and it can't DM anyone |
| `db.rs` | settings, opt-outs and colors in SQLite. No transcripts are stored |

## Rules the code keeps

- The bot never DMs anyone. `discord.rs` only sends to channels inside a server, and `clippy.toml` bans the DM methods.
- Audio is never written to disk, and transcripts are never stored outside Discord.
- A person's own opt-out can't be overridden by any admin setting.

## Releasing

Push a tag like `v0.1.0`. The release workflow builds Windows, Linux and macOS downloads, publishes them as a GitHub release, and pushes the Docker image to `ghcr.io/bunkhq/discribe-bot`.

## DAVE receive probe

The probe checks that a bot can hear a DAVE-encrypted call cleanly.

1. Fill in `.env` and invite the bot to your dev server.
2. Run `powershell -NoProfile -File scripts\cargo.ps1 run --profile quick -p discribe-probe`.
3. Join a voice channel there with a few people and talk. The bot follows the application's owner.
4. Read `probe-out/<guild>-<time>/report.md`. `probe-out/` holds real voices and is gitignored.
