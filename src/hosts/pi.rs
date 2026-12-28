//! Installs `assets/ztk.ts` for pi and omp, which load every file of their `extensions` folder.

use std::env;
use std::path::{Path, PathBuf};

use super::script::Script;
use super::{Hook, Host, found};

const EXTENSION: Script =
    Script { source: include_str!("../../assets/ztk.ts"), marker: "// ztk extension for pi and omp." };

pub struct Pi;
pub struct Omp;

impl Host for Pi {
    fn name(&self) -> &'static str {
        "pi"
    }
    fn found(&self) -> bool {
        found(&["pi"], &pi_folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        EXTENSION.status(&extension_path(&pi_folder()), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        EXTENSION.install(extension_path(&pi_folder()), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        EXTENSION.uninstall(extension_path(&pi_folder()))
    }
}

impl Host for Omp {
    fn name(&self) -> &'static str {
        "omp"
    }
    fn found(&self) -> bool {
        found(&["omp"], &omp_folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        EXTENSION.status(&extension_path(&omp_folder()), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        EXTENSION.install(extension_path(&omp_folder()), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        EXTENSION.uninstall(extension_path(&omp_folder()))
    }
}

fn pi_folder() -> PathBuf {
    pi_folder_in(&env::home_dir().unwrap_or_default(), |name| env::var(name).ok())
}

/// omp's agent folder, which also holds its `config.yml`.
pub(crate) fn omp_folder() -> PathBuf {
    omp_folder_in(&env::home_dir().unwrap_or_default(), |name| env::var(name).ok())
}

fn pi_folder_in(home: &Path, var: impl Fn(&str) -> Option<String>) -> PathBuf {
    match var("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) if dir == "~" => home.to_owned(),
        Some(dir) => dir.strip_prefix("~/").map_or_else(|| PathBuf::from(&dir), |rest| home.join(rest)),
        None => home.join(".pi/agent"),
    }
}

/// As omp's `dirs.ts` resolves it: a named profile has its own folder and ignores `PI_CODING_AGENT_DIR`.
fn omp_folder_in(home: &Path, var: impl Fn(&str) -> Option<String>) -> PathBuf {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    let root = home.join(set("PI_CONFIG_DIR").as_deref().unwrap_or(".omp"));
    // An empty OMP_PROFILE chooses the default profile over PI_PROFILE.
    let profile = var("OMP_PROFILE").or_else(|| var("PI_PROFILE")).unwrap_or_default();
    match profile.trim() {
        "" | "default" => set("PI_CODING_AGENT_DIR").map_or_else(|| root.join("agent"), PathBuf::from),
        profile => root.join("profiles").join(profile).join("agent"),
    }
}

fn extension_path(agent: &Path) -> PathBuf {
    agent.join("extensions/ztk.ts")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_installs_as_ours() {
        let agent = tempfile::tempdir().unwrap();
        let path = EXTENSION.install(extension_path(agent.path()), Path::new("/usr/bin/ztk")).unwrap();
        assert_eq!(EXTENSION.status(&path, Path::new("/usr/bin/ztk")).unwrap(), Hook::Installed);
    }

    #[test]
    fn agent_folders_follow_the_variables() {
        let home = Path::new("/home/me");
        let vars = |set: &'static [(&str, &str)]| {
            move |name: &str| set.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())
        };
        assert_eq!(pi_folder_in(home, vars(&[])), home.join(".pi/agent"));
        assert_eq!(pi_folder_in(home, vars(&[("PI_CODING_AGENT_DIR", "~/x")])), home.join("x"));
        assert_eq!(pi_folder_in(home, vars(&[("PI_CONFIG_DIR", ".other")])), home.join(".pi/agent"));

        assert_eq!(omp_folder_in(home, vars(&[])), home.join(".omp/agent"));
        assert_eq!(omp_folder_in(home, vars(&[("PI_CONFIG_DIR", ".other")])), home.join(".other/agent"));
        assert_eq!(omp_folder_in(home, vars(&[("PI_CODING_AGENT_DIR", "/x")])), Path::new("/x"));
        let work = home.join(".omp/profiles/work/agent");
        assert_eq!(omp_folder_in(home, vars(&[("PI_PROFILE", "work"), ("PI_CODING_AGENT_DIR", "/x")])), work);
        let default = vars(&[("OMP_PROFILE", ""), ("PI_PROFILE", "work")]);
        assert_eq!(omp_folder_in(home, default), home.join(".omp/agent"));
    }
}
