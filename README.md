<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/header-dark.svg">
    <img src="assets/readme/header-light.svg" alt="Discribe Bot" width="440">
  </picture>
</p>

<p align="center">
  <b>Live captions for Discord voice calls, posted right in the call's chat.</b><br>
  It runs on your own computer. Audio never leaves it and is never saved.
</p>

<br>

<p align="center">
  <img src="assets/readme/preview.svg" alt="A voice channel's chat. Discribe posts a card saying the call is being transcribed, with Don't transcribe me and Stop buttons, then one colored line per speaker." width="820">
</p>

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/flow-dark.svg">
    <img src="assets/readme/flow-light.svg" alt="Your voice call, then your computer, where speech becomes text, then the call's text chat." width="760">
  </picture>
</p>

Discribe joins your voice channel like anyone else. Each person's speech is turned into text by a speech model on your computer, then posted in the voice channel's chat, colored to match their profile picture. You run your own copy, so nobody else ever hears your calls.

## Get it running

You need a computer that stays on while you want captions, with about 1 GB of free memory, 4 or more CPU cores, and 600 MB of disk space.

### 1. Make a Discord bot

Open the [Discord Developer Portal](https://discord.com/developers/applications), click **New Application** and give it a name. On the **Bot** page, click **Reset Token** and copy the token.

### 2. Download and start Discribe

| Your computer | Download |
|---|---|
| Windows | [discribe-bot-windows-x64.zip](https://github.com/bunkhq/discribe-bot/releases/latest/download/discribe-bot-windows-x64.zip) |
| Mac with Apple silicon | [discribe-bot-macos-arm64.tar.gz](https://github.com/bunkhq/discribe-bot/releases/latest/download/discribe-bot-macos-arm64.tar.gz) |
| Linux | [discribe-bot-linux-x64.tar.gz](https://github.com/bunkhq/discribe-bot/releases/latest/download/discribe-bot-linux-x64.tar.gz) |

Unzip it and run `discribe-bot`. Paste your token when it asks. The first start also downloads the speech model, which takes a few minutes.

### 3. Add it to your server

Once it's running, Discribe prints an invite link. Open it and pick your server. Then join a voice channel and type `/discribe join`.

> [!TIP]
> Windows or macOS may warn you the first time you open it, because the download isn't signed. The [hosting guide](docs/hosting.md#troubleshooting) shows how to get past that.

## Running it with Docker instead

Skip this if you don't already use Docker. The download above is the same bot.

Docker runs programs in a sealed-off box that has everything they need, which is handy on a home server or NAS. With the command below, Discribe runs in the background as a container called `discribe`. Its settings and speech model live in a storage volume called `discribe-data`, so they stay put when you update. It starts again by itself after a reboot.

```sh
docker run -d --name discribe --restart unless-stopped \
  -e DISCORD_BOT_TOKEN=your-token \
  -v discribe-data:/data \
  ghcr.io/bunkhq/discribe-bot
```

Run `docker logs discribe` to see the invite link. Prefer Compose? There's a [`compose.yaml`](compose.yaml) in this repo.

## Using it

| Command | What it does |
|---|---|
| `/discribe join` | Start transcribing your voice channel |
| `/discribe leave` | Stop transcribing and leave the call |
| `/discribe pause` and `resume` | Pause transcribing without leaving |
| `/discribe optout` | Don't transcribe me, in this server or every server |
| `/discribe-admin set` | Change how it works, like how long lines stay or where full transcripts are logged |

## Privacy, in short

- Speech is turned into text on the computer running Discribe. Audio is never stored.
- Full transcripts are only saved if an admin picks a log channel. By default, lines are deleted from the chat after 30 seconds.
- Everyone in the call sees that it's on, and anyone can opt out with one button. Admins can't override an opt-out.
- Discribe never sends anyone a direct message.

## More

- [Hosting guide](docs/hosting.md): settings, keeping it running, updating, other speech models, troubleshooting
- [Development](docs/development.md): building from source and how the code is laid out

## License

MIT, see [LICENSE](LICENSE). The default speech model, Cohere Transcribe 2 Nano, is Apache 2.0. The Parakeet models are CC BY 4.0.
