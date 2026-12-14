# Discribe Bot

![Discribe Bot](assets/discord/banner.png)

A Discord bot that turns voice chat into text. Add it to a call and it posts what each person says in the voice channel's chat, colored by their profile picture.

You run your own copy. Speech is recognized on your computer: audio never goes to anyone else and is never saved.

## Get it running

**1. Make a Discord bot.** Open the [Discord Developer Portal](https://discord.com/developers/applications), click **New Application** and give it a name. On the **Bot** page, click **Reset Token** and copy the token.

**2. Start Discribe.** Download it for your system from [Releases](https://github.com/bunkhq/discribe-bot/releases), unzip it, and run `discribe-bot`. Paste the token when it asks. The first start also downloads the speech model (about 530 MB).

**3. Add it to your server.** Discribe prints an invite link once it's running. Open the link and pick your server. Then join a voice channel and type `/discribe join`.

Discribe only works while it's running, so run it on a computer that stays on. It needs about 1 GB of free memory and 4 or more CPU cores.

### With Docker

```sh
docker run -d --name discribe --restart unless-stopped \
  -e DISCORD_BOT_TOKEN=your-token \
  -v discribe-data:/data \
  ghcr.io/bunkhq/discribe-bot
```

Then run `docker logs discribe` to get the invite link. There's also a `compose.yaml` in this repo.

## Using it

| Command | What it does |
|---|---|
| `/discribe join` | Start transcribing your voice channel |
| `/discribe leave` | Stop |
| `/discribe optout` | Don't transcribe me (in this server, or every server) |
| `/discribe-admin set` | Change how it works, like how long lines stay or where full transcripts are logged |

Everyone in the call sees that it's on, and anyone can opt out with one button. Admins can't override an opt-out.

## More

- [Hosting guide](docs/hosting.md): settings, keeping it running, updating, other speech models, troubleshooting
- [Development](docs/development.md): building from source and how the code is laid out

## License

MIT, see [LICENSE](LICENSE). The default speech model, Cohere Transcribe 2 Nano, is Apache 2.0. The Parakeet models are CC BY 4.0.
