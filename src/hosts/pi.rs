//! Installs `assets/ztk.ts` for pi and omp, which load every file of their `extensions` folder.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use super::{Hook, Host};

const EXTENSION: &str = include_str!("../../assets/ztk.ts");
/// Starts the first line of every version of the extension.
const MARKER: &str = "// ztk extension for pi and omp.";
/// Starts the line that names the binary to run.
const BINARY: &str = "const ZTK = ";

pub struct Pi;
pub struct Omp;

impl Host for Pi {
    fn name(&self) -> &'static str {
        "pi"
    }
    fn found(&self) -> bool {
        found("pi", &pi_folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        status_in(&pi_folder(), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        install_in(&pi_folder(), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        uninstall_in(&pi_folder())
    }
}

impl Host for Omp {
    fn name(&self) -> &'static str {
        "omp"
    }
    fn found(&self) -> bool {
        found("omp", &omp_folder())
    }
    fn status(&self) -> anyhow::Result<Hook> {
        status_in(&omp_folder(), &env::current_exe()?)
    }
    fn install(&self) -> anyhow::Result<PathBuf> {
        install_in(&omp_folder(), &env::current_exe()?)
    }
    fn uninstall(&self) -> anyhow::Result<Option<PathBuf>> {
        uninstall_in(&omp_folder())
    }
}

fn found(binary: &str, agent: &Path) -> bool {
    agent.is_dir() || env::var_os("PATH").is_some_and(|path| on_path(binary, &path))
}

fn on_path(binary: &str, path: &OsStr) -> bool {
    env::split_paths(path).any(|dir| dir.join(binary).is_file())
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

/// The extension that runs `binary`.
fn extension(binary: &Path) -> anyhow::Result<String> {
    let binary = binary.to_str().with_context(|| format!("{} is not valid UTF-8", binary.display()))?;
    let line = EXTENSION.lines().find(|line| line.starts_with(BINARY)).context("the extension names no binary")?;
    Ok(EXTENSION.replacen(line, &format!("{BINARY}{};", serde_json::to_string(binary)?), 1))
}

/// Our installed extension, `None` without a file. A file of someone else is an error.
fn installed(path: &Path) -> anyhow::Result<Option<String>> {
    let text = match fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    if !text.starts_with(MARKER) {
        bail!("{} was not written by ztk; move it away first", path.display());
    }
    Ok(Some(text))
}

fn status_in(agent: &Path, binary: &Path) -> anyhow::Result<Hook> {
    let Some(text) = installed(&extension_path(agent))? else {
        return Ok(Hook::Missing);
    };
    if text == extension(binary)? {
        return Ok(Hook::Installed);
    }
    let runs = text.lines().find_map(|line| line.strip_prefix(BINARY)).map(|value| value.trim_end_matches(';'));
    Ok(Hook::Stale(runs.and_then(|value| serde_json::from_str(value).ok()).unwrap_or_default()))
}

fn install_in(agent: &Path, binary: &Path) -> anyhow::Result<PathBuf> {
    let path = extension_path(agent);
    let text = extension(binary)?;
    if installed(&path)?.is_none_or(|old| old != text) {
        let dir = agent.join("extensions");
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
        fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(path)
}

fn uninstall_in(agent: &Path) -> anyhow::Result<Option<PathBuf>> {
    let path = extension_path(agent);
    // A file of someone else is not our hook.
    if !matches!(installed(&path), Ok(Some(_))) {
        return Ok(None);
    }
    fs::remove_file(&path).with_context(|| format!("cannot delete {}", path.display()))?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_updates_and_removes_its_own_file() {
        let agent = tempfile::tempdir().unwrap();
        let (old, new) = (Path::new("/opt/a \"b\"/ztk"), Path::new("/usr/bin/ztk"));
        assert_eq!(status_in(agent.path(), new).unwrap(), Hook::Missing);

        let path = install_in(agent.path(), old).unwrap();
        assert_eq!(status_in(agent.path(), old).unwrap(), Hook::Installed);
        assert_eq!(status_in(agent.path(), new).unwrap(), Hook::Stale("/opt/a \"b\"/ztk".into()));

        install_in(agent.path(), new).unwrap();
        assert_eq!(status_in(agent.path(), new).unwrap(), Hook::Installed);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text + "// from an older version\n").unwrap();
        assert_eq!(status_in(agent.path(), new).unwrap(), Hook::Stale("/usr/bin/ztk".into()));

        assert_eq!(uninstall_in(agent.path()).unwrap(), Some(path.clone()));
        assert!(!path.exists());
        assert_eq!(uninstall_in(agent.path()).unwrap(), None);
    }

    #[test]
    fn leaves_a_foreign_file_alone() {
        let agent = tempfile::tempdir().unwrap();
        let path = extension_path(agent.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "export default () => {};\n").unwrap();

        assert!(status_in(agent.path(), Path::new("/ztk")).is_err());
        assert!(install_in(agent.path(), Path::new("/ztk")).is_err());
        assert_eq!(uninstall_in(agent.path()).unwrap(), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "export default () => {};\n");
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

    #[test]
    fn finds_a_binary_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = env::join_paths([Path::new("/nonexistent"), dir.path()]).unwrap();
        assert!(!on_path("omp", &path));
        fs::write(dir.path().join("omp"), "").unwrap();
        assert!(on_path("omp", &path));
    }
}
