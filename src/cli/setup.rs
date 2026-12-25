//! `config`, `install`, `uninstall` and `doctor`.

use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};

use super::out::{Out, Style, grouped};
use super::pipe::log_path;
use crate::config::{self, Config};
use crate::hosts::{self, Hook, Host};
use crate::scorer::{Edge17, address_error};
use crate::store::{Filter, Store};

const SET_SERVICE: &str = "ztk config --url URL --token-stdin";

pub fn config(url: Option<String>, token_stdin: bool, out: &mut Out) -> anyhow::Result<()> {
    if url.is_some() || token_stdin {
        // Without the environment's values, which must not end up in the file.
        let mut config = Config::stored()?;
        if let Some(url) = url {
            config.url = service_address(&url)?;
        }
        if token_stdin {
            config.token = read_token()?;
        }
        config.save()?;
        writeln!(out, "Saved.\n")?;
    }
    settings(&Config::load()?, out)
}

fn settings(config: &Config, out: &mut Out) -> anyhow::Result<()> {
    let path = config::file();
    let absent = if path.exists() { "" } else { " (not written yet, these are the defaults)" };
    let from = |name: &str| if std::env::var(name).is_ok() { format!(" (from {name})") } else { String::new() };
    let list = |items: &[String]| if items.is_empty() { "none".to_owned() } else { items.join(", ") };
    let url = shown_address(&config.url);
    let token = if config.token.is_empty() { "not set" } else { "set" };
    let rows = [
        ("file", format!("{}{absent}", path.display())),
        ("url", format!("{url}{}", from("ZTK_URL"))),
        ("token", format!("{token}{}", from("ZTK_TOKEN"))),
        ("timeout_ms", config.timeout_ms.to_string()),
        ("tools", list(&config.tools)),
        ("holdout", config.holdout.to_string()),
        ("score_free", config.score_free.to_string()),
        ("seen", config.seen.to_string()),
        ("pin_top", config.pin_top.to_string()),
        ("redact", config.redact.to_string()),
        ("deny", list(&config.deny)),
        ("keep_days", config.keep_days.to_string()),
    ];
    for (name, value) in rows {
        writeln!(out, "{}  {value}", out.paint(Style::Bold, &format!("{name:<10}")))?;
    }
    if config.url.is_empty() {
        writeln!(out, "\nSet the service with `{SET_SERVICE}`.")?;
    }
    Ok(())
}

/// An empty address removes the setting.
fn service_address(url: &str) -> anyhow::Result<String> {
    let url = url.trim().trim_end_matches('/');
    if !url.is_empty()
        && let Some(reason) = address_error(url)
    {
        bail!(reason);
    }
    Ok(url.to_owned())
}

/// A refused address may hold a password, so only the reason is shown.
fn shown_address(url: &str) -> String {
    match service_address(url) {
        Ok(url) if url.is_empty() => "not set, lines are cut without ranking".into(),
        Ok(url) => url,
        Err(reason) => format!("set, but not used: {reason}"),
    }
}

fn read_token() -> anyhow::Result<String> {
    let mut stdin = io::stdin().lock();
    let mut text = String::new();
    if stdin.is_terminal() {
        let _ = write!(io::stderr(), "Token (visible as you type), then Enter: ");
        io::BufRead::read_line(&mut stdin, &mut text)?;
    } else {
        stdin.read_to_string(&mut text).context("reading the token from standard input")?;
    }
    let token = text.trim();
    ensure!(!token.is_empty(), "standard input held no token; nothing was changed");
    ensure!(token.chars().all(|c| c.is_ascii_graphic()), "the token must be one word of ASCII characters");
    Ok(token.to_owned())
}

/// The named hosts, or every host on this machine. All names are checked before anything is changed.
fn pick(names: &[String]) -> anyhow::Result<Vec<Box<dyn Host>>> {
    let all = hosts::all();
    let valid = all.iter().map(|host| host.name()).collect::<Vec<_>>().join(", ");
    if let Some(name) = names.iter().find(|name| all.iter().all(|host| host.name() != name.as_str())) {
        bail!("unknown host \"{name}\"; valid hosts: {valid}");
    }
    let picked: Vec<_> = all
        .into_iter()
        .filter(|host| if names.is_empty() { host.found() } else { names.iter().any(|name| name == host.name()) })
        .collect();
    ensure!(!picked.is_empty(), "no host found on this machine; looked for {valid}");
    Ok(picked)
}

pub fn install(names: &[String], out: &mut Out) -> anyhow::Result<bool> {
    let mut installed = 0;
    let picked = pick(names)?;
    for host in &picked {
        match host.install() {
            Ok(path) => {
                installed += 1;
                host_line(out, host.name(), &format!("hook installed in {}", path.display()))?;
            }
            Err(error) => failed_line(out, host.name(), &error)?,
        }
    }
    if installed > 0 && Config::load()?.url.is_empty() {
        writeln!(out, "\nNo service address is set: lines are cut without ranking.")?;
        writeln!(out, "Set it with `{SET_SERVICE}`.")?;
    }
    Ok(installed == picked.len())
}

pub fn uninstall(names: &[String], out: &mut Out) -> anyhow::Result<bool> {
    let mut ok = true;
    for host in pick(names)? {
        match host.uninstall() {
            Ok(Some(path)) => host_line(out, host.name(), &format!("hook removed from {}", path.display()))?,
            Ok(None) => host_line(out, host.name(), "had no hook")?,
            Err(error) => {
                ok = false;
                failed_line(out, host.name(), &error)?;
            }
        }
    }
    Ok(ok)
}

fn host_line(out: &mut Out, name: &str, text: &str) -> io::Result<()> {
    writeln!(out, "{}  {text}", out.paint(Style::Bold, &format!("{name:<9}")))
}

fn failed_line(out: &mut Out, name: &str, error: &anyhow::Error) -> io::Result<()> {
    let text = format!("{}: {error:#}", out.paint(Style::Red, "failed"));
    host_line(out, name, &text)
}

enum Mark {
    Ok,
    /// Absent or optional: worth saying, not a failure.
    Note,
    Fail,
}

struct Doctor<'a> {
    out: &'a mut Out,
    ok: bool,
}

impl Doctor<'_> {
    fn say(&mut self, mark: Mark, what: &str, text: &str, fix: Option<&str>) -> io::Result<()> {
        let mark = match mark {
            Mark::Ok => self.out.paint(Style::Green, "ok  "),
            Mark::Note => self.out.paint(Style::Yellow, "--  "),
            Mark::Fail => {
                self.ok = false;
                self.out.paint(Style::Red, "FAIL")
            }
        };
        writeln!(self.out, "{mark}  {what:<9}  {text}")?;
        if let Some(fix) = fix {
            writeln!(self.out, "{:17}{fix}", "")?;
        }
        // The service check can take seconds; show what is known.
        self.out.flush()
    }
}

/// Why an installed hook that is not ours as it should be needs another `ztk install`.
fn stale(runs: &str, this: Option<&Path>) -> String {
    if runs.is_empty() {
        "the hook names no program to run".into()
    } else if this == Some(Path::new(runs)) {
        "the hook is outdated, another version of ztk wrote it".into()
    } else {
        format!("the hook runs {runs}, not this ztk")
    }
}

/// omp's settings file, when it turns on omp's own shaping.
fn omp_shapes(agent: &Path) -> Option<PathBuf> {
    // omp reads the first one that exists.
    let path = ["config.yml", "config.yaml"].iter().map(|name| agent.join(name)).find(|path| path.is_file())?;
    turns_spotlight_on(&fs::read_to_string(&path).ok()?).then_some(path)
}

/// Whether block-style YAML, as omp writes it, sets `spotlight.experiment.enabled` to true.
fn turns_spotlight_on(yaml: &str) -> bool {
    let mut path: Vec<(usize, &str)> = Vec::new();
    for line in yaml.lines() {
        let entry = line.trim_start();
        let Some((key, value)) = entry.split_once(':').filter(|_| !entry.starts_with('#')) else {
            continue;
        };
        let indent = line.len() - entry.len();
        path.retain(|&(outer, _)| outer < indent);
        path.push((indent, key.trim_end()));
        if path.iter().map(|&(_, key)| key).eq(["spotlight", "experiment", "enabled"]) {
            let value = value.split(" #").next().unwrap_or_default().trim();
            return matches!(value, "true" | "True" | "TRUE");
        }
    }
    false
}

pub fn doctor(out: &mut Out) -> anyhow::Result<bool> {
    let home = config::home();
    let mut doctor = Doctor { out, ok: true };

    let path = config::file();
    match Config::load() {
        Err(error) => {
            let fix = format!("Correct or delete {}.", path.display());
            doctor.say(Mark::Fail, "config", &format!("{error:#}"), Some(&fix))?;
        }
        Ok(config) => {
            let absent = if path.exists() { "" } else { " (not written yet, defaults apply)" };
            doctor.say(Mark::Ok, "config", &format!("{}{absent}", path.display()), None)?;
            service(&config, &mut doctor)?;
        }
    }

    let path = home.join("ztk.db");
    match Store::open().and_then(|store| store.totals(&Filter::default())) {
        Ok(totals) => {
            let text = format!("{}, calls recorded: {}", path.display(), grouped(totals.calls));
            doctor.say(Mark::Ok, "store", &text, None)?;
        }
        Err(error) => {
            let fix = format!("Make {} writable, or move {} away to start a new one.", home.display(), path.display());
            doctor.say(Mark::Fail, "store", &format!("{error:#}"), Some(&fix))?;
        }
    }

    let this = std::env::current_exe().ok();
    for host in hosts::all() {
        let name = host.name();
        if !host.found() {
            doctor.say(Mark::Note, name, "not on this machine", None)?;
            continue;
        }
        let install = format!("Run `ztk install {name}`.");
        let status = host.status();
        let has_hook = matches!(status, Ok(Hook::Installed | Hook::Stale(_)));
        match status {
            Ok(Hook::Installed) => doctor.say(Mark::Ok, name, "hook installed", None)?,
            Ok(Hook::Missing) => doctor.say(Mark::Note, name, "hook not installed", Some(&install))?,
            Ok(Hook::Stale(runs)) => {
                doctor.say(Mark::Fail, name, &stale(&runs, this.as_deref()), Some(&install))?;
            }
            Err(error) => {
                let fix = format!("Correct that file, then run `ztk install {name}`.");
                doctor.say(Mark::Fail, name, &format!("{error:#}"), Some(&fix))?;
            }
        }
        if name == "omp"
            && has_hook
            && let Some(path) = omp_shapes(&hosts::pi::omp_folder())
        {
            let text = "omp's own Spotlight is on; ztk leaves results alone that omp already cut";
            let fix =
                format!("To let ztk cut them, set `spotlight.experiment.enabled` to false in {}.", path.display());
            doctor.say(Mark::Note, name, text, Some(&fix))?;
        }
    }

    // Hooks fail silently, so this is where their errors surface.
    let path = log_path(&home);
    if let Some(last) = fs::read(&path).ok().and_then(|log| {
        let log = String::from_utf8_lossy(&log);
        log.lines().next_back().map(str::to_owned)
    }) {
        let last = doctor.out.safe(&last).into_owned();
        doctor.say(Mark::Note, "errors", &format!("logged in {}, the last one:", path.display()), Some(&last))?;
    }
    Ok(doctor.ok)
}

fn service(config: &Config, doctor: &mut Doctor) -> io::Result<()> {
    let fix = format!("Set it with `{SET_SERVICE}`.");
    match service_address(&config.url) {
        Ok(url) if url.is_empty() => {
            return doctor.say(Mark::Note, "service", "no address set, lines are cut without ranking", Some(&fix));
        }
        // Without the address: it may hold a password.
        Err(reason) => return doctor.say(Mark::Fail, "service", &format!("{reason:#}"), Some(&fix)),
        Ok(_) => {}
    }
    match Edge17::new(config).check() {
        Ok(time) => {
            doctor.say(Mark::Ok, "service", &format!("{} answered in {} ms", config.url, time.as_millis()), None)
        }
        Err(error) => {
            let fix = format!("Start the service, or correct its address or token with `{SET_SERVICE}`.");
            doctor.say(Mark::Fail, "service", &format!("{}: {error:#}", config.url), Some(&fix))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_addresses_are_checked_and_trimmed() {
        assert_eq!(service_address(" https://edge17.example/ ").unwrap(), "https://edge17.example");
        assert_eq!(service_address("").unwrap(), "");
        for bad in ["edge17.example", "ftp://edge17.example", "http://", "http://a b"] {
            assert!(service_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_password_in_the_address_is_refused_and_never_printed() {
        for url in [
            "https://bob:s3cret@rank.example",
            "https://s3cret@rank.example/",
            "http://bob:s3cret@127.0.0.1:80",
            "bob:s3cret@x",
        ] {
            let error = service_address(url).unwrap_err();
            assert!(!format!("{error:#}").contains("s3cret"), "{error:#}");

            let config = Config { url: url.into(), ..Config::default() };
            let shown = Out::capture(true, |out| settings(&config, out));
            assert!(shown.contains("set, but not used") && !shown.contains("s3cret"), "{shown}");
            let shown = Out::capture(true, |out| {
                let mut doctor = Doctor { out, ok: true };
                service(&config, &mut doctor)?;
                assert!(!doctor.ok);
                Ok(())
            });
            assert!(shown.contains("FAIL") && !shown.contains("s3cret"), "{shown}");
        }
    }

    #[test]
    fn a_stale_hook_says_what_is_wrong() {
        let this = Some(Path::new("/usr/bin/ztk"));
        assert!(stale("/usr/bin/ztk", this).contains("outdated"));
        assert!(stale("/opt/ztk", this).contains("/opt/ztk"));
        assert!(stale("", this).contains("no program"));
    }

    #[test]
    fn finds_omps_own_shaping_in_its_settings() {
        let on = "find:\n  enabled: false\nspotlight:\n  # ours\n  thinking: max\n  experiment:\n    holdout: 0\n    enabled: true # on\n";
        assert!(turns_spotlight_on(on));
        for off in [
            "",
            "spotlight:\n  experiment:\n    enabled: false\n",
            "spotlight:\n  experiment:\n    holdout: 0\n  enabled: true\n",
            "spotlight:\n  experiment:\n    holdout: 0\nfind:\n  experiment:\n    enabled: true\n",
            "spotlight:\n  experiment:\n    # enabled: true\n",
        ] {
            assert!(!turns_spotlight_on(off), "{off}");
        }

        let agent = tempfile::tempdir().unwrap();
        assert_eq!(omp_shapes(agent.path()), None);
        let path = agent.path().join("config.yaml");
        fs::write(&path, on).unwrap();
        assert_eq!(omp_shapes(agent.path()), Some(path));
        fs::write(agent.path().join("config.yml"), "").unwrap();
        assert_eq!(omp_shapes(agent.path()), None);
    }
}
