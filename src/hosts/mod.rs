//! Host adapters. pi and omp load `assets/ztk.ts`, which talks to `ztk serve`; WorkBuddy CLI runs `ztk hook codebuddy`.

pub mod codebuddy;
pub mod pi;
pub mod serve;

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
    /// `pi`, `omp` or `codebuddy`.
    fn name(&self) -> &'static str;
    /// Whether the host is on this machine.
    fn found(&self) -> bool;
    fn status(&self) -> anyhow::Result<Hook>;
    /// Adds our hook and leaves everything else as it was; returns the changed file. Running it twice changes nothing.
    fn install(&self) -> anyhow::Result<std::path::PathBuf>;
    /// Returns the changed file, `None` when it had no hook of ours.
    fn uninstall(&self) -> anyhow::Result<Option<std::path::PathBuf>>;
}

pub fn all() -> Vec<Box<dyn Host>> {
    vec![Box::new(pi::Pi), Box::new(pi::Omp), Box::new(codebuddy::CodeBuddy)]
}
