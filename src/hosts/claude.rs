//! Claude Code: command hooks in `~/.claude/settings.json`.
//!
//! Its hooks can replace the result of a call that succeeded, but not the error text of one that failed, such as a
//! command with a non-zero exit code.

mod result;
mod transcript;

use std::env;
use std::path::PathBuf;

use super::hook::{self, Cli};
use super::settings::{Format, Settings};
use super::{Hook, Host, found};
use crate::config::{self, Config};

const CLI: Cli = Cli {
    name: "claude",
    shapeable: result::shapeable,
    messages: transcript::messages,
    answer: result::answer,
    // From 30,000 characters on it saves a command's output to a file and shows 2,000 of them.
    max_bytes: 30_000,
};

const SETTINGS: Settings = Settings {
    format: Format::Settings,
    arguments: " hook claude",
    events: &[
        ("PostToolUse", Some("Bash|Read|Agent|Task|WebFetch|mcp__.*")),
        ("SessionStart", None),
        ("SubagentStart", None),
        ("PostCompact", None),
    ],
};

pub struct Claude;

impl Host for Claude {
    fn name(&self) -> &'static str {
        "claude"
    }
    fn found(&self) -> bool {
        found(&["claude"], &folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        SETTINGS.status(&folder(), &config::home(), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        SETTINGS.install(&folder(), &config::home(), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        SETTINGS.uninstall(&folder(), &config::home())
    }
}

fn folder() -> PathBuf {
    match env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => env::home_dir().unwrap_or_default().join(".claude"),
    }
}

/// Handles one hook event: its JSON in, the JSON to print out (`None` prints nothing).
pub fn hook(input: &str) -> anyhow::Result<Option<String>> {
    hook::answer(&CLI, &config::home(), Config::load()?, input)
}

#[cfg(test)]
mod tests;
