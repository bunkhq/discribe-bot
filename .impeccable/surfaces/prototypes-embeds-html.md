---
version: 1
slug: "prototypes-embeds-html"
primary_target: "prototypes/embeds.html"
related_targets: []
---

Scope: prototypes/embeds.html, a design review sheet for Discribe Bot's transcript messages. Mode: Operate (a reviewer compares formats and picks one).

Audience: the bot's owner and server admins deciding how live transcripts look in a voice channel's text chat and in a permanent log.

## Direction contract

THESIS: show the real thing, not a description of it. Every format is drawn as Discord draws it, in Discord's dark and light themes, fed by one scripted call so the formats compare line for line. Refuses the usual spec doc of bullet lists next to a single screenshot.
OWN-WORLD: Discord's own chat UI, pinned by the brief: #313338/#2b2d31 dark, #ffffff/#f2f3f5 light, Noto Sans standing in for gg sans, 4px embed stripes, Components V2 containers. The sheet's own chrome is quiet: neutral blue-grey, Hanken Grotesk, JetBrains Mono only for API and rate numbers.
STORY: the reviewer sees four live-chat formats, the session cards, temporary expiry, the permanent log and the color algorithm at work, then picks a format.
FIRST VIEWPORT: title and one-line purpose, theme switch (Dark / Light / Both), then prototype A rendered at Discord's real scale with its notes beside it.
FORM: seed: none (pinned). "Show them in a way that looks like Discord (an HTML mock in Discord's dark and light themes is fine)".
FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
