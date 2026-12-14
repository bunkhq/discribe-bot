//! First start: make sure there's a working bot token before anything else (like the model
//! download) happens. In a terminal it walks the host through getting one and saves it; without
//! a terminal (Docker, a service) it explains what to set and exits.

use crate::config::{self, Config};
use anyhow::{Result, bail};
use serenity::all::{CurrentApplicationInfo, Http};
use serenity::http::HttpError;
use std::io::{IsTerminal, Write};
use std::time::Duration;
use tracing::warn;

const STEPS: &str = "Discribe needs a Discord bot to run as. To make one:
  1. Open https://discord.com/developers/applications and click New Application.
  2. Open the Bot page, click Reset Token, and copy the token.";

/// Someone is at a terminal who can answer questions.
pub fn interactive() -> bool {
    std::io::stdin().is_terminal()
}

enum Check {
    Ok(Box<CurrentApplicationInfo>),
    Rejected,
}

/// Asks Discord who this token belongs to. Network trouble is retried a few times, so a blip
/// at startup doesn't kill the bot.
async fn check(token: &str) -> Result<Check> {
    let http = Http::new(token);
    let mut wait = Duration::from_secs(2);
    for attempt in 1..=5 {
        match http.get_current_application_info().await {
            Ok(app) => return Ok(Check::Ok(Box::new(app))),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(r))) if r.status_code.as_u16() == 401 => return Ok(Check::Rejected),
            Err(e) if attempt < 5 => {
                warn!("couldn't reach Discord ({e}); trying again in {} s", wait.as_secs());
                tokio::time::sleep(wait).await;
                wait *= 2;
            },
            Err(e) => bail!("couldn't reach Discord: {e}"),
        }
    }
    unreachable!()
}

/// Reads one line from the terminal, cleaned of the usual paste debris.
fn ask(prompt: &str) -> Result<String> {
    loop {
        print!("{prompt}");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? == 0 {
            bail!("no token given");
        }
        let t = line.trim().trim_matches(['"', '\'']).trim();
        let t = t.strip_prefix("Bot ").unwrap_or(t).trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
    }
}

/// Returns the bot's application once Discord accepts the token. A token typed in here is saved
/// to the config file so the next start just works.
pub async fn token(cfg: &mut Config) -> Result<CurrentApplicationInfo> {
    let mut typed = false;
    loop {
        if cfg.token.is_empty() {
            if !interactive() {
                bail!("no bot token.\n{STEPS}\nThen set DISCORD_BOT_TOKEN, or put `token = \"...\"` in {}.", cfg.path.display());
            }
            println!("\n{STEPS}\n");
            cfg.token = ask("Paste the token here and press Enter: ")?;
            typed = true;
        }
        match check(&cfg.token).await? {
            Check::Ok(app) => {
                if typed {
                    config::save_token(&cfg.path, &cfg.token)?;
                    println!("Token works. Saved it to {}; keep that file private.\n", cfg.path.display());
                }
                return Ok(*app);
            },
            Check::Rejected if interactive() => {
                println!("\nDiscord didn't accept that token. Click Reset Token again and copy the new one.");
                cfg.token.clear();
                typed = false;
            },
            Check::Rejected => bail!("Discord rejected the bot token. Get a new one from the Bot page (Reset Token) and update it."),
        }
    }
}
