//! `ztk login`: signs in to 蔷薇云 (qwld-cloud) and configures the service.

use std::io::{self, IsTerminal, Read, Write};

use anyhow::{Context, bail, ensure};

use super::out::{Mark, Out};
use crate::cloud;
use crate::config::{Api, Config};

pub fn login(url: Option<String>, email: Option<String>, password_stdin: bool, out: &mut Out) -> anyhow::Result<()> {
    let stored = Config::stored()?;
    let candidate = url
        .or_else(|| std::env::var("ZTK_CLOUD_URL").ok().filter(|url| !url.trim().is_empty()))
        .or_else(|| (stored.api == Api::QwldCloud && !stored.url.trim().is_empty()).then(|| stored.url.clone()))
        .unwrap_or_else(|| cloud::DEFAULT_URL.to_owned());
    let base = cloud::normalize_url(&candidate)?;

    let email = match email.map(|email| email.trim().to_owned()).filter(|email| !email.is_empty()) {
        Some(email) => email,
        None if io::stdin().is_terminal() => prompt_line("Email: ")?,
        None => bail!("no email address: pass --email"),
    };
    ensure!(!email.is_empty(), "the email address is required");

    let password = if password_stdin {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text).context("reading the password from standard input")?;
        let password = text.trim_end_matches(['\r', '\n']).to_owned();
        ensure!(!password.is_empty(), "standard input held no password");
        password
    } else if io::stdin().is_terminal() {
        prompt_password("Password: ")?
    } else {
        bail!("no password: pass --password-stdin");
    };

    let logged = cloud::login(&base, &email, &password, &cloud::key_name())?;
    let config = logged.save()?;

    out.result(Mark::Ok, "account", &format!("{} <{}>", logged.account.name, logged.account.email))?;
    out.result(Mark::Ok, "service", &config.url)?;
    out.result(Mark::Ok, "key", &format!("{} ({}…)", logged.key_name, logged.key_prefix))?;
    if std::env::var_os("ZTK_URL").is_some() || std::env::var_os("ZTK_TOKEN").is_some() {
        out.result(Mark::Note, "override", "ZTK_URL or ZTK_TOKEN is set and takes precedence over the saved config")?;
    }
    writeln!(out, "\n{}", out.commands("Run `ztk doctor` to check the service."))?;
    Ok(())
}

fn prompt_line(prompt: &str) -> anyhow::Result<String> {
    let mut stderr = io::stderr();
    write!(stderr, "{prompt}")?;
    stderr.flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line).context("reading from standard input")?;
    Ok(line.trim().to_owned())
}

struct RawMode;

impl RawMode {
    fn enter() -> anyhow::Result<RawMode> {
        crossterm::terminal::enable_raw_mode().context("switching the terminal to raw mode")?;
        Ok(RawMode)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

fn prompt_password(prompt: &str) -> anyhow::Result<String> {
    let mut stderr = io::stderr();
    write!(stderr, "{prompt}")?;
    stderr.flush()?;
    let raw = RawMode::enter()?;
    let mut password = String::new();
    let mut cancelled = false;
    loop {
        let crossterm::event::Event::Key(key) = crossterm::event::read().context("reading the password")? else {
            continue;
        };
        if key.kind == crossterm::event::KeyEventKind::Release {
            continue;
        }
        match key.code {
            crossterm::event::KeyCode::Enter => break,
            crossterm::event::KeyCode::Char('c') if key.modifiers.contains(crossterm::event::KeyModifiers::CONTROL) => {
                cancelled = true;
                break;
            }
            crossterm::event::KeyCode::Char(c) => password.push(c),
            crossterm::event::KeyCode::Backspace => {
                password.pop();
            }
            _ => {}
        }
    }
    drop(raw);
    writeln!(stderr)?;
    if cancelled {
        bail!("sign-in cancelled");
    }
    ensure!(!password.is_empty(), "the password is empty");
    Ok(password)
}
