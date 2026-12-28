//! Host adapters. pi and omp load `assets/ztk.ts`, which talks to `ztk serve`; Claude Code and WorkBuddy CLI run
//! `ztk hook` themselves, and opencode does through `assets/opencode.ts`. Trae's hooks send the output of terminal
//! commands through `ztk pipe`.

use std::env;
use std::ffi::OsStr;
use std::path::Path;

pub mod claude;
pub mod codebuddy;
mod hook;
pub mod opencode;
pub mod pi;
mod script;
pub mod serve;
mod settings;
pub mod trae;

/// Tells the model what the markers of a cut mean; hosts add it to the system prompt.
pub const RULE: &str = include_str!("../../assets/rule.md");

/// What a host's configuration says about our hook.
#[derive(Clone, Debug, PartialEq)]
pub enum Hook {
    Missing,
    /// Our hook, but it runs this other binary.
    Stale(String),
    Installed,
}

/// One installed or installable host.
pub trait Host {
    /// `pi`, `omp`, `claude`, `opencode`, `codebuddy` or `trae`.
    fn name(&self) -> &'static str;
    /// Whether the host is on this machine.
    fn found(&self) -> bool;
    fn status(&self) -> anyhow::Result<Hook>;
    /// Adds our hook and leaves everything else as it was; returns the changed file. Running it twice changes nothing.
    fn install(&self) -> anyhow::Result<std::path::PathBuf>;
    /// Returns the changed file, `None` when it had no hook of ours.
    fn uninstall(&self) -> anyhow::Result<Option<std::path::PathBuf>>;
    /// What the user still has to do after an install.
    fn note(&self) -> Option<&'static str> {
        None
    }
}

pub fn all() -> Vec<Box<dyn Host>> {
    vec![
        Box::new(pi::Pi),
        Box::new(pi::Omp),
        Box::new(claude::Claude),
        Box::new(opencode::OpenCode),
        Box::new(codebuddy::CodeBuddy),
        Box::new(trae::Trae),
    ]
}

/// Whether the host's folder exists or one of its programs is on the `PATH`.
fn found(programs: &[&str], folder: &Path) -> bool {
    folder.is_dir() || env::var_os("PATH").is_some_and(|path| on_path(programs, &path))
}

fn on_path(programs: &[&str], path: &OsStr) -> bool {
    // npm writes a `.cmd` for its programs.
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    let names = programs.iter().flat_map(|program| endings.iter().map(move |ending| format!("{program}{ending}")));
    let names: Vec<String> = names.collect();
    env::split_paths(path).any(|dir| names.iter().any(|name| dir.join(name).is_file()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn finds_a_binary_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = env::join_paths([Path::new("/nonexistent"), dir.path()]).unwrap();
        assert!(!on_path(&["other", "omp"], &path));
        fs::write(dir.path().join(if cfg!(windows) { "omp.cmd" } else { "omp" }), "").unwrap();
        assert!(on_path(&["other", "omp"], &path));
    }
}
