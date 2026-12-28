//! Originals of shaped results, as plain files any host's read tool can open: `<home>/out/<session>/<n>.log`.

use std::fs::{self, DirBuilder, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use anyhow::{Context, anyhow};
use regex::{Captures, Regex};

use crate::config;
use crate::platform::{Private, posix, slashes};
use crate::store::{self, Store};
use crate::types::Sink;

pub struct Archive {
    pub dir: PathBuf,
}

impl Archive {
    /// `session` is the store's row id.
    pub fn new(session: i64) -> Archive {
        Archive::new_in(&config::home(), session)
    }

    /// `home` must be absolute: the agent gets the file's address.
    pub fn new_in(home: &Path, session: i64) -> Archive {
        Archive { dir: home.join("out").join(session.to_string()) }
    }

    /// Whether a path or command names a file under `<home>/out`, or is `ztk show N`: such a result is the original
    /// asked back, never cut. `cwd` is where the call ran.
    pub fn is_page_back_in(home: &Path, subject: &str, cwd: &Path) -> bool {
        pages_back(subject, home, cwd, std::env::home_dir().as_deref())
    }

    /// Deletes session folders untouched for `days`; returns how many.
    pub fn prune(days: u32) -> anyhow::Result<usize> {
        Archive::prune_in(&config::home(), days)
    }

    /// A session updated within the period keeps its folder, however old the files are.
    pub fn prune_in(home: &Path, days: u32) -> anyhow::Result<usize> {
        let out = home.join("out");
        let entries = match fs::read_dir(&out) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
            entries => entries.with_context(|| format!("cannot list {}", out.display()))?,
        };
        let cutoff = store::days_ago(days);
        let store = Store::open_in(home)?;
        let mut deleted = 0;
        for entry in entries {
            let entry = entry?;
            let Some(session) = entry.file_name().to_str().and_then(|name| name.parse::<i64>().ok()) else {
                continue;
            };
            let meta = match entry.metadata() {
                // Another prune was faster.
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                meta => meta?,
            };
            if !meta.is_dir()
                || store::millis(meta.modified()?) >= cutoff
                || store.updated_at(session)?.is_some_and(|at| at >= cutoff)
            {
                continue;
            }
            match fs::remove_dir_all(entry.path()) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                removed => {
                    removed.with_context(|| format!("cannot delete {}", entry.path().display()))?;
                    deleted += 1;
                }
            }
        }
        Ok(deleted)
    }

    /// `prune_in` at most once a day across processes; otherwise reads one small file and returns 0.
    pub fn prune_daily(home: &Path, days: u32) -> anyhow::Result<usize> {
        let path = home.join("pruned_at");
        let now = store::millis(SystemTime::now());
        let is_recent = |stamp: &str| stamp.parse::<i64>().is_ok_and(|at| (0..86_400_000).contains(&(now - at)));
        if fs::read_to_string(&path).is_ok_and(|stamp| is_recent(&stamp)) {
            return Ok(0);
        }
        config::private_dir(home)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .private()
            .open(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(0),
            Err(TryLockError::Error(e)) => return Err(e).context("cannot lock the prune stamp"),
        }
        // Another process may have pruned between the first look and the lock.
        let mut stamp = String::new();
        file.read_to_string(&mut stamp)?;
        if is_recent(&stamp) {
            return Ok(0);
        }
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(now.to_string().as_bytes())?;
        Archive::prune_in(home, days)
    }

    fn last_number(&self) -> std::io::Result<u64> {
        let mut last = 0u64;
        for entry in fs::read_dir(&self.dir)? {
            let name = entry?.file_name();
            let number = name.to_str().and_then(|name| name.strip_suffix(".log")?.parse().ok());
            last = last.max(number.unwrap_or(0));
        }
        Ok(last)
    }
}

/// Quotes, and the variables an agent may write a ztk path with.
static EXPAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"['"]|\$\{(HOME|ZTK_HOME)\}|\$(HOME|ZTK_HOME)(?-u:\b)"#).expect("a valid pattern"));

/// `ztk show 12:30-80` as the command itself, after any `NAME=value`.
static SHOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\A\s*(?:[A-Za-z_][A-Za-z0-9_]*=\S*\s+)*(?:\S*/)?ztk(?:\.exe)?\s+show\s+(?:--\s+)?[0-9]+(?::[0-9-]*)?(?:\s|\z)",
    )
    .expect("a valid pattern")
});

fn pages_back(subject: &str, home: &Path, cwd: &Path, user_home: Option<&Path>) -> bool {
    // One spelling for all: the colon of a drive would end a word below.
    let plain = |path: &Path| path.to_str().map_or_else(|| path.to_path_buf(), |path| PathBuf::from(&*posix(path)));
    let (home, cwd, user_home) = (&*plain(home), plain(cwd), user_home.map(plain));
    let user_home = user_home.as_deref();
    let subject = EXPAND.replace_all(subject, |found: &Captures| {
        let value = match found.get(1).or_else(|| found.get(2)).map(|name| name.as_str()) {
            None => return String::new(),
            Some("HOME") => user_home,
            Some(_) => Some(home),
        };
        value.and_then(Path::to_str).unwrap_or(&found[0]).to_owned()
    });
    let subject = posix(&subject);
    let out = home.join("out");
    // Finds a folder with spaces in its name too, which the words below do not.
    if out.to_str().is_some_and(|out| occurs(&subject, &slashes(out))) {
        return true;
    }
    let mut dir = cwd;
    for command in subject.split([';', '|', '&', '(', ')', '`', '\n']) {
        if SHOW.is_match(command) {
            return true;
        }
        let mut words = command.split(is_delimiter).filter(|word| !word.is_empty()).peekable();
        let is_cd = words.next_if(|word| matches!(*word, "cd" | "pushd")).is_some();
        let mut target = None;
        for word in words {
            let path = resolve(&dir, word, user_home);
            if path.starts_with(&out) {
                return true;
            }
            target.get_or_insert(path);
        }
        if is_cd && let Some(target) = target.or_else(|| user_home.map(Path::to_path_buf)) {
            dir = target;
        }
    }
    false
}

/// `word` as an absolute path, by its text alone.
fn resolve(dir: &Path, word: &str, user_home: Option<&Path>) -> PathBuf {
    let path = match (word.strip_prefix('~'), user_home) {
        (Some(""), Some(user_home)) => user_home.to_path_buf(),
        (Some(rest), Some(user_home)) if rest.starts_with('/') => user_home.join(rest.trim_start_matches('/')),
        _ => dir.join(word),
    };
    let mut plain = PathBuf::with_capacity(path.as_os_str().len());
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

/// Whether `folder` occurs with nothing on either side that would extend a component.
fn occurs(subject: &str, folder: &str) -> bool {
    subject.match_indices(folder).any(|(at, _)| {
        let after = subject[at + folder.len()..].chars().next();
        after.is_none_or(|c| c == '/' || is_delimiter(c)) && subject[..at].chars().next_back().is_none_or(is_delimiter)
    })
}

fn is_delimiter(c: char) -> bool {
    c.is_whitespace() || "'\"`=:;,|&<>()[]{}".contains(c)
}

impl Sink for Archive {
    /// Writes the next number, readable by its owner only, and returns the absolute path, with forward slashes: a
    /// shell on Windows may take a backslash for an escape. Safe for parallel processes.
    fn save(&self, text: &str, _tool: &str) -> anyhow::Result<String> {
        let last = match self.last_number() {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                DirBuilder::new()
                    .recursive(true)
                    .private()
                    .create(&self.dir)
                    .with_context(|| format!("cannot create {}", self.dir.display()))?;
                0
            }
            last => last.with_context(|| format!("cannot list {}", self.dir.display()))?,
        };
        let mut number = last + 1;
        let (path, mut file) = loop {
            let path = self.dir.join(format!("{number}.log"));
            match OpenOptions::new().write(true).create_new(true).private().open(&path) {
                Ok(file) => break (path, file),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => number += 1,
                Err(e) => return Err(e).with_context(|| format!("cannot create {}", path.display())),
            }
        };
        if let Err(e) = file.write_all(text.as_bytes()) {
            let _ = fs::remove_file(&path);
            return Err(e).with_context(|| format!("cannot write {}", path.display()));
        }
        let path = path.to_str().ok_or_else(|| anyhow!("{} is not UTF-8", path.display()))?;
        Ok(slashes(path).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// Sets the time of the last change to the epoch.
    fn make_old(dir: &Path) {
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        options.read(true);
        // FILE_FLAG_BACKUP_SEMANTICS: Windows opens a folder only with it.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(options.write(true), 0x0200_0000);
        options.open(dir).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
    }

    fn pages_back_from(cwd: &str, subject: &str) -> bool {
        pages_back(subject, Path::new("/Users/me/.ztk"), Path::new(cwd), Some(Path::new("/Users/me")))
    }

    #[test]
    fn page_back_in_every_spelling() {
        for subject in [
            "/Users/me/.ztk/out/3/12.log",
            "/Users/me/.ztk/out/3/12.log:40-80",
            "~/.ztk/out/3/12.log:raw",
            "$HOME/.ztk/out/3/12.log",
            "sed -n '40,80p' /Users/me/.ztk/out/3/12.log | head",
            "cat ~/.ztk/out/3/12.log",
            "cat \"$HOME/.ztk/out/3/12.log\"",
            "cat \"$HOME\"/.ztk/out/3/12.log",
            "cat ${HOME}/.ztk/out/3/12.log",
            "wc -l <'/Users/me/.ztk/out/3/12.log'",
            "F=~/.ztk/out/3/12.log; tail $F",
            "grep -rn error ~/.ztk/out",
            "cat /a/Users/me/.ztk/out/x ~/.ztk/out/3/12.log",
            "cat $ZTK_HOME/out/3/12.log",
            "cat \"${ZTK_HOME}/out/3/12.log\"",
            "cat \"${ZTK_HOME}\"/out/3/12.log",
            "cat ~/x/../.ztk/out/3/12.log",
            "cd ~/.ztk && sed -n 40,80p out/3/12.log",
            "cd \"$ZTK_HOME\"; cat ./out/3/12.log",
            "cd ~\ncd .ztk/out\ncat 3/12.log",
            "cd && cat .ztk/out/3/12.log",
            "ztk show 12",
            "ztk show 12:30-80 | grep error",
            "cd /w && RUST_LOG=off ~/.cargo/bin/ztk show 12:30",
            "echo \"$(ztk show 12)\"",
        ] {
            assert!(pages_back_from("/w", subject), "{subject}");
        }
    }

    #[test]
    fn page_back_needs_whole_components() {
        for subject in [
            "",
            "/Users/me/.ztk/output/3.log",
            "/Users/me/.ztk/out.bak/3.log",
            "/Users/me/.ztk/out-old",
            "/backup/Users/me/.ztk/out/3/12.log",
            "cat /srv~/.ztk/out/3/12.log",
            "cat x$HOME/.ztk/out/3/12.log",
            "cat .ztk/out/3/12.log",
            "/Users/you/.ztk/out/3/12.log",
            "/Users/me/.ztk/config.toml",
            "cd ~/.ztk && cat config.toml",
            "cd /srv && cat out/3/12.log",
            "cat $ZTK_HOMES/out/3/12.log",
            "cat ~/.ztk/out/../config.toml.bak/../../x",
            "ztk stats",
            "ztk show",
            "echo ztk show 12",
            "cargo run -- ztk show 12",
            "myztk show 12",
        ] {
            assert!(!pages_back_from("/w", subject), "{subject}");
        }
    }

    #[test]
    fn page_back_relative_to_the_working_folder() {
        assert!(pages_back_from("/Users/me", "cat .ztk/out/3/12.log"));
        assert!(pages_back_from("/Users/me", ".ztk/out/3/12.log:40-80"));
        assert!(pages_back_from("/Users/me/code", "cat ../.ztk/out/3/12.log"));
        assert!(pages_back_from("/Users/me/.ztk/out/3", "tail 12.log"));
        assert!(!pages_back_from("/Users/me/code", "cat .ztk/out/3/12.log"));
        assert!(!pages_back_from("/Users/me", "cat out/3/12.log"));
    }

    #[cfg(windows)]
    #[test]
    fn page_back_on_windows() {
        let check = |subject| {
            pages_back(subject, Path::new(r"C:\Users\me\.ztk"), Path::new(r"D:\w"), Some(Path::new(r"C:\Users\me")))
        };
        for subject in [
            r"C:\Users\me\.ztk\out\3\12.log",
            "C:/Users/me/.ztk/out/3/12.log:40-80",
            "sed -n 40,80p /c/Users/me/.ztk/out/3/12.log",
            r#"Get-Content "C:\Users\me\.ztk\out\3\12.log""#,
            r"type ~\.ztk\out\3\12.log",
            r"C:\Users\me\AppData\Local\Programs\ztk\ztk.exe show 12",
            r"cd C:\Users\me\.ztk && sed -n 40,80p out/3/12.log",
        ] {
            assert!(check(subject), "{subject}");
        }
        for subject in [r"C:\Users\me\.ztk\output\3.log", r"D:\w\out\3\12.log", r"C:\Users\me\.ztk\ztk.db"] {
            assert!(!check(subject), "{subject}");
        }
    }

    #[test]
    fn page_back_outside_the_user_home() {
        let check = |subject, user_home: Option<&str>| {
            pages_back(subject, Path::new("/srv/my ztk"), Path::new("/w"), user_home.map(Path::new))
        };
        assert!(check("cat '/srv/my ztk/out/1/1.log'", Some("/Users/me")));
        assert!(check("/srv/my ztk/out/1/1.log", None));
        assert!(check("cat \"$ZTK_HOME/out/1/1.log\"", None));
        assert!(!check("cat ~/out/1/1.log $HOME/out/1/1.log", None));
        let root = |subject| pages_back(subject, Path::new("/srv/ztk"), Path::new("/w"), Some(Path::new("/")));
        assert!(root("cat ~/srv/ztk/out/1/1.log"));
    }

    #[test]
    fn parallel_writers_never_share_a_number() {
        let home = tempfile::tempdir().unwrap();
        let write = |who: &str| -> Vec<(String, String)> {
            let archive = Archive::new_in(home.path(), 7);
            (0..50)
                .map(|i| {
                    let text = format!("{who} {i}\n");
                    (archive.save(&text, "bash").unwrap(), text)
                })
                .collect()
        };
        let saved = std::thread::scope(|scope| {
            let a = scope.spawn(|| write("a"));
            let b = scope.spawn(|| write("b"));
            [a.join().unwrap(), b.join().unwrap()].concat()
        });
        assert_eq!(saved.iter().map(|(path, _)| path).collect::<HashSet<_>>().len(), 100);
        for (path, text) in &saved {
            assert_eq!(&fs::read_to_string(path).unwrap(), text);
            #[cfg(unix)]
            assert_eq!(
                std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777,
                0o600
            );
            assert!(Archive::is_page_back_in(home.path(), path, Path::new("/w")));
        }
    }

    #[test]
    fn prune_keeps_folders_of_live_sessions() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open_in(home.path()).unwrap();
        let live = store.session("pi", "live", "/w").unwrap().id;
        let stale = store.session("pi", "stale", "/w").unwrap().id;
        let fresh = store.session("pi", "fresh", "/w").unwrap().id;
        store.db.execute("UPDATE sessions SET updated_at = 0 WHERE id <> ?1", [live]).unwrap();
        for id in [live, stale, fresh] {
            let archive = Archive::new_in(home.path(), id);
            archive.save("x", "bash").unwrap();
            if id != fresh {
                make_old(&archive.dir);
            }
        }
        assert_eq!(Archive::prune_in(home.path(), 14).unwrap(), 1);
        let left = [live, stale, fresh].map(|id| Archive::new_in(home.path(), id).dir.exists());
        assert_eq!(left, [true, false, true]);
    }

    #[test]
    fn daily_prune_runs_once_a_day() {
        let home = tempfile::tempdir().unwrap();
        let add_stale = || {
            let archive = Archive::new_in(home.path(), 99);
            archive.save("x", "bash").unwrap();
            make_old(&archive.dir);
        };
        add_stale();
        assert_eq!(Archive::prune_daily(home.path(), 14).unwrap(), 1);
        add_stale();
        assert_eq!(Archive::prune_daily(home.path(), 14).unwrap(), 0);
        fs::write(home.path().join("pruned_at"), store::days_ago(2).to_string()).unwrap();
        assert_eq!(Archive::prune_daily(home.path(), 14).unwrap(), 1);
    }
}
