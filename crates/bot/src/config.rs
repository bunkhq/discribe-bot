//! Host settings: one `discribe.toml` next to the binary (or wherever `DISCRIBE_CONFIG` points),
//! plus environment variables, which win. Per-server settings live in SQLite (see `db.rs`).

use anyhow::{Context, Result, bail};
use std::path::Path;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct File {
    token: Option<String>,
    dev_guild: Option<u64>,
    model: Option<String>,
    backend: Option<String>,
    threads: Option<i32>,
    data_dir: Option<PathBuf>,
    max_sessions: Option<usize>,
}

#[derive(Clone)]
pub struct Config {
    /// The config file this came from (it may not exist yet; first-run setup creates it).
    pub path: PathBuf,
    /// Empty until set: first-run setup asks for it (see `setup.rs`). Never log it.
    pub token: String,
    /// Register commands in this server only (instant), instead of globally.
    pub dev_guild: Option<u64>,
    /// A catalog key (see `models.rs`) or a path to a GGUF file.
    pub model: String,
    /// "auto" (GPU when there is one) or "cpu".
    pub backend: String,
    pub threads: i32,
    pub data_dir: PathBuf,
    /// Calls transcribed at once on this machine.
    pub max_sessions: usize,
}

/// Where `discribe.toml` and `data/` go by default: the current folder if it already holds a
/// setup, otherwise the folder the program is in. (Double-clicking on macOS starts programs in
/// the home folder, which shouldn't fill up with Discribe's files.)
fn base_dir() -> PathBuf {
    let here = PathBuf::from(".");
    if here.join("discribe.toml").exists() || here.join("data").join("discribe.db").exists() {
        return here;
    }
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or(here)
}

impl Config {
    pub fn load() -> Result<Config> {
        let base = base_dir();
        let path = std::env::var_os("DISCRIBE_CONFIG").map(PathBuf::from).unwrap_or_else(|| base.join("discribe.toml"));
        let file: File = match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("reading {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());

        let token = env("DISCORD_BOT_TOKEN").or(file.token).map(|t| t.trim().to_string()).unwrap_or_default();
        let dev_guild = match env("DISCORD_DEV_GUILD_ID") {
            Some(v) => Some(v.trim().parse().context("DISCORD_DEV_GUILD_ID must be a server id")?),
            None => file.dev_guild,
        };
        let threads = match env("DISCRIBE_THREADS") {
            Some(v) => v.parse().context("DISCRIBE_THREADS must be a number")?,
            None => file.threads.unwrap_or_else(default_threads),
        };
        let max_sessions = file.max_sessions.unwrap_or(2);
        if max_sessions == 0 {
            bail!("max_sessions must be at least 1");
        }
        Ok(Config {
            path,
            token,
            dev_guild,
            model: env("DISCRIBE_MODEL").or(file.model).unwrap_or_else(|| "cohere-nano".into()),
            backend: env("DISCRIBE_BACKEND").or(file.backend).unwrap_or_else(|| "auto".into()),
            threads,
            data_dir: env("DISCRIBE_DATA").map(PathBuf::from).or(file.data_dir).map(|d| if d.is_relative() { base.join(d) } else { d }).unwrap_or_else(|| base.join("data")),
            max_sessions,
        })
    }
}

/// Writes `token = "…"` into the config file, replacing an existing token line and keeping
/// everything else; creates the file if there isn't one.
pub fn save_token(path: &Path, token: &str) -> Result<()> {
    if token.chars().any(|c| c.is_whitespace() || c == '"' || c == '\\') {
        bail!("that doesn't look like a bot token");
    }
    let line = format!("token = \"{token}\"");
    let text = match std::fs::read_to_string(path) {
        Ok(old) => {
            let mut found = false;
            let mut lines: Vec<String> = old
                .lines()
                .map(|l| {
                    let t = l.trim_start();
                    if !found && t.starts_with("token") && t["token".len()..].trim_start().starts_with('=') {
                        found = true;
                        line.clone()
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            if !found {
                lines.insert(0, line);
            }
            lines.join("\n") + "\n"
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => format!(
            "# Discribe Bot settings. Keep this file private: the token controls your bot.\n# More options: see discribe.example.toml.\n{line}\n"
        ),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Half the logical cores, at least 1: recognition shares the box with everything else.
fn default_threads() -> i32 {
    std::thread::available_parallelism().map(|n| (n.get() / 2).max(1) as i32).unwrap_or(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_the_token_and_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!("discribe-cfg-{}", std::process::id()));
        let path = dir.join("discribe.toml");
        let _ = std::fs::remove_file(&path);
        save_token(&path, "abc.def_ghi").unwrap();
        let first: File = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(first.token.as_deref(), Some("abc.def_ghi"));
        std::fs::write(&path, "model = \"parakeet\"\n# token = \"old\"\ntoken = \"old\"\nmax_sessions = 3\n").unwrap();
        save_token(&path, "new.one").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let f: File = toml::from_str(&text).unwrap();
        assert_eq!((f.token.as_deref(), f.model.as_deref(), f.max_sessions), (Some("new.one"), Some("parakeet"), Some(3)));
        assert!(text.contains("# token = \"old\""));
        assert!(save_token(&path, "has \"quotes\"").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
