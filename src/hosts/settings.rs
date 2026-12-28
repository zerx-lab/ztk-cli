//! Our entries in the `settings.json` of Claude Code or WorkBuddy CLI: the hooks, and leave to read the archived
//! originals. Trae's `hooks.json` has the same hooks and nothing else.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process;

use anyhow::Context;
use serde_json::{Map, Value, json};

use crate::hosts::Hook;
use crate::platform::{Private, posix, slashes};

/// Far above the lock wait and the ranking timeout. On a timeout the CLI keeps the original result.
const TIMEOUT_S: u64 = 30;

pub(super) enum Format {
    /// `settings.json`, with permission rules beside the hooks.
    Settings,
    /// `hooks.json`, with a version.
    Hooks,
}

/// The hooks of one CLI.
pub(super) struct Settings {
    pub format: Format,
    /// Ends every command of ours, whatever the binary is called.
    pub arguments: &'static str,
    /// Events we answer, with their matcher.
    pub events: &'static [(&'static str, Option<&'static str>)],
}

impl Settings {
    fn file(&self) -> &'static str {
        match self.format {
            Format::Settings => "settings.json",
            Format::Hooks => "hooks.json",
        }
    }

    /// The settings file as it was before the install, byte for byte; empty when there was none.
    fn backup(&self, folder: &Path) -> PathBuf {
        folder.join(format!("{}.before-ztk", self.file()))
    }

    pub fn status(&self, folder: &Path, home: &Path, binary: &Path) -> anyhow::Result<Hook> {
        let path = folder.join(self.file());
        let Some(settings) = load(&path)? else {
            return Ok(Hook::Missing);
        };
        let Some(runs) = self.installed_binary(&settings) else {
            return Ok(Hook::Missing);
        };
        let mut complete = settings.clone();
        self.add(&mut complete, home, binary).with_context(|| format!("cannot use {}", path.display()))?;
        Ok(if complete == settings { Hook::Installed } else { Hook::Stale(runs) })
    }

    pub fn install(&self, folder: &Path, home: &Path, binary: &Path) -> anyhow::Result<PathBuf> {
        let path = folder.join(self.file());
        let old = load(&path)?;
        let mut new = old.clone().unwrap_or_else(|| json!({}));
        self.add(&mut new, home, binary).with_context(|| format!("cannot change {}", path.display()))?;
        if old.as_ref() != Some(&new) {
            if old.as_ref().and_then(|old| self.installed_binary(old)).is_none() {
                let original = if old.is_some() { fs::read(&path)? } else { Vec::new() };
                write(&self.backup(folder), &original)?;
            }
            save(&path, &new)?;
        }
        Ok(path)
    }

    pub fn uninstall(&self, folder: &Path, home: &Path) -> anyhow::Result<Option<PathBuf>> {
        let path = folder.join(self.file());
        let Some(old) = load(&path)? else {
            return Ok(None);
        };
        let mut new = old.clone();
        self.remove(&mut new, home);
        if new == old {
            return Ok(None);
        }
        let backup = self.backup(folder);
        match self.original(&backup, &old, home) {
            Some(bytes) if bytes.is_empty() => {
                fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
            }
            Some(bytes) => write(&path, &bytes)?,
            None => save(&path, &new)?,
        }
        // The next install replaces one that stays behind.
        let _ = fs::remove_file(backup);
        Ok(Some(path))
    }

    /// The backup, if the settings have not changed since the install apart from our entries.
    fn original(&self, backup: &Path, current: &Value, home: &Path) -> Option<Vec<u8>> {
        let bytes = fs::read(backup).ok()?;
        let mut settings = if bytes.is_empty() { json!({}) } else { serde_json::from_slice(&bytes).ok()? };
        self.add(&mut settings, home, Path::new(&self.installed_binary(current)?)).ok()?;
        (settings == *current).then_some(bytes)
    }

    fn group(&self, matcher: Option<&str>, binary: &str) -> Value {
        let command = format!("{}{}", quote(binary), self.arguments);
        let hook = json!({ "type": "command", "command": command, "timeout": TIMEOUT_S });
        match matcher {
            Some(matcher) => json!({ "matcher": matcher, "hooks": [hook] }),
            None => json!({ "hooks": [hook] }),
        }
    }

    fn add(&self, settings: &mut Value, home: &Path, binary: &Path) -> anyhow::Result<()> {
        let binary = utf8(binary)?;
        let root = settings.as_object_mut().context("it does not hold an object")?;
        if let Format::Hooks = self.format {
            root.entry("version").or_insert_with(|| json!(1));
        }

        let hooks = root.entry("hooks").or_insert_with(|| json!({}));
        let hooks = hooks.as_object_mut().context("`hooks` is not an object")?;
        let wanted: Vec<_> = self.events.iter().map(|&(event, matcher)| (event, self.group(matcher, binary))).collect();
        self.strip(hooks, &wanted);
        for (event, group) in wanted {
            let groups = hooks.entry(event).or_insert_with(|| json!([]));
            let groups = groups.as_array_mut().with_context(|| format!("`hooks.{event}` is not a list"))?;
            if !groups.contains(&group) {
                groups.push(group);
            }
        }

        if let Format::Hooks = self.format {
            return Ok(());
        }
        let rule = Value::String(read_rule(home)?);
        let permissions = root.entry("permissions").or_insert_with(|| json!({}));
        let permissions = permissions.as_object_mut().context("`permissions` is not an object")?;
        let allow = permissions.entry("allow").or_insert_with(|| json!([]));
        let allow = allow.as_array_mut().context("`permissions.allow` is not a list")?;
        if !allow.contains(&rule) {
            allow.push(rule);
        }
        Ok(())
    }

    fn remove(&self, settings: &mut Value, home: &Path) {
        let rule = read_rule(home).ok();
        let is_ours = |entry: &Value| rule.is_some() && entry.as_str() == rule.as_deref();
        let Some(root) = settings.as_object_mut() else {
            return;
        };
        root.retain(|key, value| {
            let Some(section) = value.as_object_mut() else {
                return true;
            };
            let entries = section.len();
            match key.as_str() {
                "hooks" => self.strip(section, &[]),
                "permissions" => section.retain(|key, list| match list.as_array_mut() {
                    Some(list) if key == "allow" => {
                        let rules = list.len();
                        list.retain(|entry| !is_ours(entry));
                        list.len() == rules || !list.is_empty()
                    }
                    _ => true,
                }),
                _ => {}
            }
            section.len() == entries || !section.is_empty()
        });
    }

    /// Drops our hooks except one of each `wanted` group, and the containers this empties.
    fn strip(&self, hooks: &mut Map<String, Value>, wanted: &[(&str, Value)]) {
        hooks.retain(|event, groups| {
            let Some(groups) = groups.as_array_mut() else {
                return true;
            };
            let total = groups.len();
            let mut kept = false;
            groups.retain_mut(|group| {
                if !kept && wanted.iter().any(|(name, wanted)| *name == event.as_str() && *wanted == *group) {
                    kept = true;
                    return true;
                }
                let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let count = list.len();
                list.retain(|hook| self.binary_of(hook).is_none());
                list.len() == count || !list.is_empty()
            });
            groups.len() == total || !groups.is_empty()
        });
    }

    fn installed_binary(&self, settings: &Value) -> Option<String> {
        let events = settings.get("hooks")?.as_object()?;
        let groups = events.values().filter_map(Value::as_array).flatten();
        let mut hooks = groups.filter_map(|group| group.get("hooks")?.as_array()).flatten();
        hooks.find_map(|hook| self.binary_of(hook))
    }

    /// The binary a hook of ours runs; `None` for anyone else's.
    fn binary_of(&self, hook: &Value) -> Option<String> {
        let binary = hook.get("command")?.as_str()?.strip_suffix(self.arguments)?;
        let within = |mark: char| binary.strip_prefix(mark)?.strip_suffix(mark);
        Some(match within('\'') {
            Some(quoted) => quoted.replace(r"'\''", "'"),
            None => within('"').unwrap_or(binary).to_owned(),
        })
    }
}

/// Lets the Read tool open the originals behind our cuts, and nothing else. `//` starts an absolute path.
fn read_rule(home: &Path) -> anyhow::Result<String> {
    Ok(format!("Read(/{}/out/**)", posix(utf8(home)?)))
}

/// For sh, bash, zsh and fish: the CLI runs hooks in the user's shell.
pub(super) fn quote(path: &str) -> String {
    if cfg!(windows) { quote_windows(&slashes(path)) } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

/// For Git Bash, and for PowerShell, which runs hooks where Git Bash is missing. PowerShell runs a bare path but only
/// prints a quoted one, so quotes are left to paths that Git Bash needs them for.
fn quote_windows(path: &str) -> String {
    let is_plain = |c: char| c.is_alphanumeric() || "/:._-".contains(c);
    if path.chars().all(is_plain) { path.to_owned() } else { format!("\"{path}\"") }
}

fn utf8(path: &Path) -> anyhow::Result<&str> {
    path.to_str().with_context(|| format!("{} is not valid UTF-8", path.display()))
}

/// `None` without a file.
pub(super) fn load(path: &Path) -> anyhow::Result<Option<Value>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_slice(&bytes).map(Some).with_context(|| format!("{} is not valid JSON", path.display()))
}

pub(super) fn save(path: &Path, settings: &Value) -> anyhow::Result<()> {
    let mut text = serde_json::to_string_pretty(settings)?;
    text.push('\n');
    write(path, text.as_bytes())
}

/// Replaces the file in one step and keeps its mode. A linked file stays linked.
fn write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let context = || format!("cannot write {}", path.display());
    let folder = path.parent().with_context(context)?;
    fs::create_dir_all(folder).with_context(context)?;
    let permissions = fs::metadata(&path).ok().map(|file| file.permissions());
    let temp = folder.join(format!(".settings.json.{}", process::id()));
    let written = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .private()
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            if let Some(permissions) = permissions {
                file.set_permissions(permissions)?;
            }
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp, &path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written.with_context(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/me/.ztk";
    const OLD: &str = "/opt/it's here/ztk";
    const NEW: &str = "/usr/bin/ztk";
    const HOOKS: Settings = Settings {
        format: Format::Settings,
        arguments: " hook codebuddy",
        events: &[("PostToolUse", Some("Bash|Read")), ("SessionStart", None)],
    };

    fn install(folder: &Path, binary: &str) -> anyhow::Result<PathBuf> {
        HOOKS.install(folder, Path::new(HOME), Path::new(binary))
    }

    fn uninstall(folder: &Path) -> Option<PathBuf> {
        HOOKS.uninstall(folder, Path::new(HOME)).unwrap()
    }

    fn status(folder: &Path, binary: &str) -> Hook {
        HOOKS.status(folder, Path::new(HOME), Path::new(binary)).unwrap()
    }

    fn settings(folder: &Path) -> Value {
        serde_json::from_slice(&fs::read(folder.join("settings.json")).unwrap()).unwrap()
    }

    #[test]
    fn installs_once_moves_and_uninstalls() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("config");
        assert_eq!(status(&folder, NEW), Hook::Missing);
        assert_eq!(uninstall(&folder), None);

        let path = install(&folder, OLD).unwrap();
        assert_eq!(status(&folder, OLD), Hook::Installed);
        assert_eq!(status(&folder, NEW), Hook::Stale(OLD.into()));
        let first = settings(&folder);
        assert_eq!(first["permissions"]["allow"], json!(["Read(//home/me/.ztk/out/**)"]));
        let command = if cfg!(windows) { "\"/opt/it's here/ztk\"" } else { r"'/opt/it'\''s here/ztk'" };
        assert_eq!(first["hooks"]["PostToolUse"][0]["hooks"][0]["command"], format!("{command} hook codebuddy"));
        assert_eq!(first["hooks"]["PostToolUse"][0]["hooks"][0]["timeout"], TIMEOUT_S);
        assert!(first["hooks"].get("PreToolUse").is_none());

        let bytes = fs::read(&path).unwrap();
        install(&folder, OLD).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);

        install(&folder, NEW).unwrap();
        assert_eq!(status(&folder, NEW), Hook::Installed);
        assert!(!fs::read_to_string(&path).unwrap().contains("/opt/"));
        for (event, _) in HOOKS.events {
            assert_eq!(settings(&folder)["hooks"][event].as_array().unwrap().len(), 1, "{event}");
        }

        assert_eq!(uninstall(&folder), Some(path));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[test]
    fn a_missing_entry_or_rule_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let path = install(dir.path(), NEW).unwrap();
        let whole = settings(dir.path());
        for pointer in ["/permissions/allow", "/hooks/SessionStart"] {
            let mut partial = whole.clone();
            *partial.pointer_mut(pointer).unwrap() = json!([]);
            fs::write(&path, partial.to_string()).unwrap();
            assert_eq!(status(dir.path(), NEW), Hook::Stale(NEW.into()), "{pointer}");
        }
    }

    #[test]
    fn foreign_settings_keep_their_value_order_and_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let foreign = json!({
            "zeta": 1.5,
            "hooks": {
                "Stop": [],
                "PostToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "other hook" }] }]
            },
            "model": "x",
            "permissions": { "deny": ["Bash(rm:*)"], "allow": ["Read"] },
            "alpha": null
        });
        let before = foreign.to_string();
        fs::write(&path, &before).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();

        install(dir.path(), OLD).unwrap();
        install(dir.path(), NEW).unwrap();
        let during = settings(dir.path());
        assert_eq!(during["hooks"]["PostToolUse"][0], foreign["hooks"]["PostToolUse"][0]);
        assert_eq!(during["hooks"]["PostToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(during["permissions"]["allow"][0], "Read");

        uninstall(dir.path());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o7777,
            0o640
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(uninstall(dir.path()), None);
    }

    #[test]
    fn a_hook_sharing_a_group_with_ours_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = install(dir.path(), NEW).unwrap();
        let mut shared = settings(dir.path());
        let other = json!({ "type": "command", "command": "other" });
        shared["hooks"]["SessionStart"][0]["hooks"].as_array_mut().unwrap().push(other.clone());
        fs::write(&path, shared.to_string()).unwrap();
        uninstall(dir.path());
        assert_eq!(settings(dir.path()), json!({ "hooks": { "SessionStart": [{ "hooks": [other] }] } }));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn files_we_cannot_edit_safely_are_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for text in ["", "{ \"a\": 1, }", "// note\n{}", "[]", r#"{"hooks":[]}"#, r#"{"hooks":{"PostToolUse":{}}}"#] {
            fs::write(&path, text).unwrap();
            assert!(install(dir.path(), NEW).is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn windows_paths_are_quoted_only_when_git_bash_needs_it() {
        assert_eq!(quote_windows("C:/Users/张三/ztk.exe"), "C:/Users/张三/ztk.exe");
        assert_eq!(quote_windows("C:/Users/John Doe/ztk.exe"), "\"C:/Users/John Doe/ztk.exe\"");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_stays_linked() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles.json");
        fs::write(&real, "{}").unwrap();
        let folder = dir.path().join("config");
        fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&real, folder.join("settings.json")).unwrap();
        install(&folder, NEW).unwrap();
        assert!(fs::symlink_metadata(folder.join("settings.json")).unwrap().is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains(NEW));
    }
}
