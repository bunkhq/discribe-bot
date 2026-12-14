# Hosting guide

Everything Discribe keeps sits next to the program: `discribe.toml` (your settings and bot token) and a `data` folder (the database and speech model). With Docker, both are in the `/data` volume.

Keep `discribe.toml` private. Anyone with the token controls your bot. If it leaks, click **Reset Token** on the Bot page and paste the new one in.

## Settings

Most settings are per server, and admins change them with `/discribe-admin set` in Discord. The few settings for the machine itself go in `discribe.toml`. [`discribe.example.toml`](../discribe.example.toml) lists them all with explanations. You can also set them as environment variables, which win over the file:

| Variable | Setting |
|---|---|
| `DISCORD_BOT_TOKEN` | the bot token |
| `DISCRIBE_MODEL` | speech model (see below) |
| `DISCRIBE_THREADS` | CPU threads for speech recognition (default: half your cores) |
| `DISCRIBE_DATA` | where the data folder is |
| `DISCRIBE_CONFIG` | where `discribe.toml` is |

## Keeping it running

Discribe has to stay running to work. Some ways to keep it up:

**Docker:** `--restart unless-stopped` (already in the examples) brings it back after crashes and reboots.

**Linux (systemd):** save this as `/etc/systemd/system/discribe.service`, with the paths changed to where you unzipped it and `User` set to an account that owns that folder, then run `sudo systemctl enable --now discribe`.

```ini
[Unit]
Description=Discribe Bot
After=network-online.target
Wants=network-online.target

[Service]
WorkingDirectory=/opt/discribe-bot
ExecStart=/opt/discribe-bot/discribe-bot
Restart=on-failure
User=discribe

[Install]
WantedBy=multi-user.target
```

Run it once by hand first so it can ask for the token, or put the token in `discribe.toml` yourself.

**Windows:** run it once to set the token. Then, to start it with Windows, put a shortcut to `discribe-bot.exe` in the Startup folder (press Win+R and type `shell:startup`).

## Updating

Download the new release and replace the program. Your `discribe.toml` and `data` folder stay as they are. With Docker, run `docker pull ghcr.io/bunkhq/discribe-bot` and recreate the container.

## Speech models

The default is Cohere Transcribe 2 Nano, which is accurate and runs about 10 times faster than real time on 8 CPU cores. Others are available with `model = "..."` in `discribe.toml`:

| Model | Size | Notes |
|---|---|---|
| `cohere-nano` | 530 MB | default |
| `parakeet` | 730 MB | Parakeet Unified 0.6B, also very good |
| `parakeet-tdt_ctc-110m` | 135 MB | for small servers, but makes more mistakes |

Models download on first use. Only English is transcribed.

## Optional: quoting text chat in logs

If you set a log channel, Discribe can also log what people type in the voice channel's chat. To quote those messages, turn on **Message Content Intent** on the Bot page. Without it, the log links to the messages instead.

## Troubleshooting

**The commands don't show up.** New commands can take a few minutes to appear. Restart Discord if they still don't.

**"I need ... in #channel".** Use the invite link again, or give Discribe's role the permissions it lists in that voice channel.

**Windows says it protected your PC.** Click **More info**, then **Run anyway**. The download isn't signed with a paid certificate.

**macOS says it can't check the app for malware.** Run `xattr -d com.apple.quarantine discribe-bot` in the folder, then start it again.

**It can't keep up.** If lines show up late in busy calls, lower `max_sessions` in `discribe.toml` or use a smaller model.
