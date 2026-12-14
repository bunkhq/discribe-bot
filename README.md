# Discribe Bot

A Discord bot for Discribe. Scope and design are still to be written: see `PRODUCT.md`.

Discribe itself (the desktop caption overlay) lives in [bunkhq/discribe](https://github.com/bunkhq/discribe).

## Layout

- `assets/icon.svg`, `assets/icon.png`: project icon
- `assets/discord/`: art for the Discord Developer Portal
  - `avatar.png` (1024x1024): the bot's app icon and avatar
  - `banner.png` (1360x480): the bot's profile banner
  - matching `.svg` sources; re-render with `resvg -w 1024 -h 1024 avatar.svg avatar.png`

## Secrets

Copy `.env.example` to `.env` and fill it in. `.env` is ignored by git; never commit a bot token.
