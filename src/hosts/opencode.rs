//! opencode 2: installs `assets/opencode.ts`, which runs `ztk hook opencode` for every finished tool call.

use std::env;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

use super::hook::with_engine;
use super::script::Script;
use super::{Hook, Host, found};
use crate::archive::Archive;
use crate::config::{self, Config};
use crate::proto::{Reply, ToolResult};
use crate::types::Message;

const PLUGIN: Script =
    Script { source: include_str!("../../assets/opencode.ts"), marker: "// ztk plugin for opencode." };

pub struct OpenCode;

impl Host for OpenCode {
    fn name(&self) -> &'static str {
        "opencode"
    }
    fn found(&self) -> bool {
        found(&["opencode"], &folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        PLUGIN.status(&plugin_path(), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        PLUGIN.install(plugin_path(), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        PLUGIN.uninstall(plugin_path())
    }
}

fn plugin_path() -> PathBuf {
    folder().join("plugins/ztk.ts")
}

fn folder() -> PathBuf {
    folder_in(&env::home_dir().unwrap_or_default(), |name| env::var(name).ok())
}

fn folder_in(home: &Path, var: impl Fn(&str) -> Option<String>) -> PathBuf {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    match set("OPENCODE_CONFIG_DIR") {
        Some(dir) => dir.into(),
        None => set("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from).join("opencode"),
    }
}

/// What the plugin sends for one finished call.
#[derive(Deserialize)]
struct Input {
    session: String,
    cwd: PathBuf,
    /// The model's context with the calls of its last reply; empty when the plugin does not know it.
    messages: Vec<Message>,
    result: ToolResult,
}

/// Answers with a [`Reply`] that holds the cut, or `None` to leave the result alone.
pub fn hook(input: &str) -> anyhow::Result<Option<String>> {
    hook_in(&config::home(), Config::load()?, input)
}

fn hook_in(home: &Path, config: Config, input: &str) -> anyhow::Result<Option<String>> {
    let Input { session, cwd, messages, result } =
        serde_json::from_str(input).context("reading the plugin's request")?;
    // No event tells of a new session. Housekeeping must not fail the hook.
    let _ = Archive::prune_daily(home, config.keep_days);
    let messages = (!messages.is_empty()).then_some(messages);
    let event = result.into_event(cwd.clone());
    let shaped = with_engine(home, config, ("opencode", &session, &cwd), messages, |engine| engine.shape(event))?;
    match shaped.flatten() {
        Some(text) => Ok(Some(serde_json::to_string(&Reply { text: Some(text), ..Reply::default() })?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests;
