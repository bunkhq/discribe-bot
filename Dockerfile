# Discribe Bot in a container. Settings, the database and the speech model live in /data, so
# mount a volume there to keep them across updates.
#
#   docker run -d --name discribe --restart unless-stopped \
#     -e DISCORD_BOT_TOKEN=your-token -v discribe-data:/data ghcr.io/bunkhq/discribe-bot

FROM rust:1-bookworm AS build
# CMake builds the bundled libopus and transcribe.cpp; the image already has a C++ compiler
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p discribe-bot

FROM debian:bookworm-slim
# Shown on the GitHub package page, which links back to the repo through `source`.
LABEL org.opencontainers.image.title="Discribe Bot" \
      org.opencontainers.image.description="Live captions for Discord voice calls, transcribed on your own computer and posted in the voice channel's chat." \
      org.opencontainers.image.source="https://github.com/bunkhq/discribe-bot" \
      org.opencontainers.image.licenses="MIT"
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/discribe-bot /usr/local/bin/discribe-bot
ENV DISCRIBE_DATA=/data DISCRIBE_CONFIG=/data/discribe.toml
VOLUME /data
WORKDIR /data
ENTRYPOINT ["discribe-bot"]
