//! Our one TypeScript file in a folder from which a host loads every file.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use super::{Hook, RULE};

/// Starts the line that names the binary to run.
const BINARY: &str = "const ZTK = ";
/// Starts the line that holds [`RULE`], in a script that does not ask `ztk` for it.
const RULE_LINE: &str = "const RULE = ";

pub(super) struct Script {
    pub source: &'static str,
    /// Starts the first line of every version of the script.
    pub marker: &'static str,
}

impl Script {
    /// The script that runs `binary`.
    fn text(&self, binary: &Path) -> anyhow::Result<String> {
        let binary = binary.to_str().with_context(|| format!("{} is not valid UTF-8", binary.display()))?;
        let line = |start: &str| self.source.lines().find(|line| line.starts_with(start));
        let named = line(BINARY).context("the script names no binary")?;
        let text = self.source.replacen(named, &format!("{BINARY}{};", serde_json::to_string(binary)?), 1);
        Ok(match line(RULE_LINE) {
            Some(rule) => text.replacen(rule, &format!("{RULE_LINE}{};", serde_json::to_string(RULE)?), 1),
            None => text,
        })
    }

    /// Our installed script, `None` without a file. A file of someone else is an error.
    fn installed(&self, path: &Path) -> anyhow::Result<Option<String>> {
        let text = match fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
        };
        if !text.starts_with(self.marker) {
            bail!("{} was not written by ztk; move it away first", path.display());
        }
        Ok(Some(text))
    }

    pub fn status(&self, path: &Path, binary: &Path) -> anyhow::Result<Hook> {
        let Some(text) = self.installed(path)? else {
            return Ok(Hook::Missing);
        };
        if text == self.text(binary)? {
            return Ok(Hook::Installed);
        }
        let runs = text.lines().find_map(|line| line.strip_prefix(BINARY)).map(|value| value.trim_end_matches(';'));
        Ok(Hook::Stale(runs.and_then(|value| serde_json::from_str(value).ok()).unwrap_or_default()))
    }

    pub fn install(&self, path: PathBuf, binary: &Path) -> anyhow::Result<PathBuf> {
        let text = self.text(binary)?;
        if self.installed(&path)?.is_none_or(|old| old != text) {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
            }
            fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
        }
        Ok(path)
    }

    pub fn uninstall(&self, path: PathBuf) -> anyhow::Result<Option<PathBuf>> {
        // A file of someone else is not our hook.
        if !matches!(self.installed(&path), Ok(Some(_))) {
            return Ok(None);
        }
        fs::remove_file(&path).with_context(|| format!("cannot delete {}", path.display()))?;
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCRIPT: Script =
        Script { source: "// ours, v2\nconst ZTK = \"ztk\";\nconst RULE = \"\";\nrun(ZTK);\n", marker: "// ours" };

    #[test]
    fn installs_updates_and_removes_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("extensions/ztk.ts");
        let (old, new) = (Path::new("/opt/a \"b\"/ztk"), Path::new("/usr/bin/ztk"));
        assert_eq!(SCRIPT.status(&path, new).unwrap(), Hook::Missing);

        SCRIPT.install(path.clone(), old).unwrap();
        assert_eq!(SCRIPT.status(&path, old).unwrap(), Hook::Installed);
        assert_eq!(SCRIPT.status(&path, new).unwrap(), Hook::Stale("/opt/a \"b\"/ztk".into()));

        SCRIPT.install(path.clone(), new).unwrap();
        assert_eq!(SCRIPT.status(&path, new).unwrap(), Hook::Installed);
        let text = fs::read_to_string(&path).unwrap();
        let rule = text.lines().find_map(|line| line.strip_prefix(RULE_LINE)).unwrap().trim_end_matches(';');
        assert_eq!(serde_json::from_str::<String>(rule).unwrap(), RULE);
        fs::write(&path, text + "// from an older version\n").unwrap();
        assert_eq!(SCRIPT.status(&path, new).unwrap(), Hook::Stale("/usr/bin/ztk".into()));

        assert_eq!(SCRIPT.uninstall(path.clone()).unwrap(), Some(path.clone()));
        assert!(!path.exists());
        assert_eq!(SCRIPT.uninstall(path).unwrap(), None);
    }

    #[test]
    fn leaves_a_foreign_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ztk.ts");
        fs::write(&path, "export default () => {};\n").unwrap();

        assert!(SCRIPT.status(&path, Path::new("/ztk")).is_err());
        assert!(SCRIPT.install(path.clone(), Path::new("/ztk")).is_err());
        assert_eq!(SCRIPT.uninstall(path.clone()).unwrap(), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "export default () => {};\n");
    }
}
