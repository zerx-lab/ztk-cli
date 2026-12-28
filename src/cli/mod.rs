//! Command line. Without a command it opens the TUI.

mod login;
mod out;
mod pipe;
mod report;
mod setup;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::builder::styling::{AnsiColor, Styles};
use clap::{CommandFactory, Parser, Subcommand};

use crate::store::Store;
use out::Out;

const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Green.on_default().bold())
    .usage(AnsiColor::Green.on_default().bold())
    .literal(AnsiColor::Cyan.on_default().bold())
    .placeholder(AnsiColor::Cyan.on_default());

#[derive(Parser)]
#[command(name = "ztk", version, styles = STYLES)]
#[command(about = "Cuts coding-agent tool output to the lines the call needs")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Live calls, cut details and statistics
    Tui,
    /// Sign in to qwld-cloud and configure the service
    Login {
        /// qwld-cloud address, e.g. https://cloud.example
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        email: Option<String>,
        /// Read the password from standard input
        #[arg(long)]
        password_stdin: bool,
    },
    /// Set the service address and token
    Config {
        #[arg(long)]
        url: Option<String>,
        /// Read the token from standard input
        #[arg(long)]
        token_stdin: bool,
    },
    /// Add the hook to pi, omp, claude, opencode, codebuddy or trae (default: every host found)
    Install { hosts: Vec<String> },
    /// Remove the hook
    Uninstall { hosts: Vec<String> },
    /// Check the service, the store and every installed hook
    Doctor,
    /// Print what a call hid: `ztk show 12` or `ztk show 12:30-80`
    Show { target: String },
    /// Token savings
    Stats {
        /// Days to cover
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..))]
        days: u32,
        #[arg(long)]
        json: bool,
    },
    /// Shape standard input as the output of a command, without a session
    Shape {
        /// The command that printed it
        #[arg(long, default_value = "")]
        command: String,
        /// What you need from it
        #[arg(long, default_value = "")]
        intent: String,
    },
    /// Delete old originals and records
    Prune {
        #[arg(long)]
        days: Option<u32>,
    },
    /// Hook entry point, run by the host
    #[command(hide = true)]
    Hook { host: String },
    /// Entry point for the output of a command that a hook rewrote
    #[command(hide = true)]
    Pipe { host: String, call: String },
    /// Long-lived entry point, run by the pi and omp extension
    #[command(hide = true)]
    Serve,
}

pub fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // Hosts read exit code 2 of a hook as "block this call".
            if error.use_stderr() && std::env::args_os().nth(1).is_some_and(|arg| arg == "hook") {
                pipe::log_error("hook", &error.to_string());
                return ExitCode::SUCCESS;
            }
            let _ = error.print();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    let result = match cli.command {
        Some(Command::Hook { host }) => {
            pipe::hook(&host);
            return ExitCode::SUCCESS;
        }
        Some(Command::Pipe { host, call }) => pipe::pipe(&host, &call),
        Some(Command::Serve) => pipe::serve(),
        Some(Command::Tui) => tui(),
        None if io::stdout().is_terminal() => tui(),
        None => Cli::command().print_help().map_err(Into::into),
        Some(command) => {
            let mut out = Out::stdout();
            let result = run(command, &mut out);
            // What was printed before an error belongs above it.
            let flushed = out.flush();
            match result {
                Ok(true) => flushed.map_err(Into::into),
                Ok(false) => return ExitCode::FAILURE,
                Err(error) => Err(error),
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if is_closed_pipe(&error) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "ztk: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// `false` when the command reported failures itself.
fn run(command: Command, out: &mut Out) -> anyhow::Result<bool> {
    match command {
        Command::Login { url, email, password_stdin } => login::login(url, email, password_stdin, out)?,
        Command::Config { url, token_stdin } => setup::config(url, token_stdin, out)?,
        Command::Install { hosts } => return setup::install(&hosts, out),
        Command::Uninstall { hosts } => return setup::uninstall(&hosts, out),
        Command::Doctor => return setup::doctor(out),
        Command::Show { target } => report::show(&target, out)?,
        Command::Stats { days, json } => report::stats(days, json, out)?,
        Command::Shape { command, intent } => pipe::shape(&command, &intent, out)?,
        Command::Prune { days } => report::prune(days, out)?,
        Command::Tui | Command::Hook { .. } | Command::Pipe { .. } | Command::Serve => {
            unreachable!("handled in main")
        }
    }
    Ok(true)
}

fn tui() -> anyhow::Result<()> {
    anyhow::ensure!(
        io::stdout().is_terminal(),
        "the interface needs a terminal; `ztk stats` and `ztk show N` print plain text"
    );
    crate::tui::run(Store::open()?)
}

fn is_closed_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }
}
