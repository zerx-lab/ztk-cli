//! `show`, `stats` and `prune`.

use std::fs;
use std::io::{self, Write};

use anyhow::{Context, bail};
use serde_json::{Value, json};

use super::out::{Out, Style, counted, grouped, local_time, now_ms};
use crate::archive::Archive;
use crate::config::Config;
use crate::store::{CallRecord, Filter, Store, Totals, Trace};
use crate::tui::cells;

const DAY_MS: i64 = 86_400_000;

#[derive(Debug, PartialEq)]
struct Target {
    call: i64,
    /// First and last line, as the markers number them.
    range: Option<(usize, usize)>,
}

fn parse_target(text: &str) -> anyhow::Result<Target> {
    // `parse` alone would take a sign.
    fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
        text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse().ok()).flatten()
    }
    let (call, range) = match text.split_once(':') {
        Some((call, range)) => (call, Some(range)),
        None => (text, None),
    };
    let call = number::<i64>(call)
        .with_context(|| format!("bad call number \"{call}\"; write `ztk show 12` or `ztk show 12:30-80`"))?;
    let range = range
        .map(|range| {
            range
                .split_once('-')
                .and_then(|(first, last)| Some((number::<usize>(first)?, number::<usize>(last)?)))
                .filter(|&(first, last)| 1 <= first && first <= last)
                .with_context(|| format!("bad range \"{range}\"; write first and last line, as in `ztk show 12:30-80`"))
        })
        .transpose()?;
    Ok(Target { call, range })
}

pub fn show(target: &str, out: &mut Out) -> anyhow::Result<()> {
    let target = parse_target(target)?;
    show_from(&Store::open()?, &target, out)
}

fn show_from(store: &Store, target: &Target, out: &mut Out) -> anyhow::Result<()> {
    let Some(call) = store.call(target.call)? else {
        match store.calls(&Filter::default(), 1)?.first() {
            Some(newest) => bail!("there is no call {}; the newest is {}", target.call, newest.id),
            None => bail!("no calls are recorded yet; `ztk install` adds the hook to your agent"),
        }
    };
    if let Some((first, last)) = target.range {
        let trace = call
            .trace
            .as_ref()
            .with_context(|| format!("the output of call {} was not saved; only that of a cut call is", call.id))?;
        let text = original(trace)?;
        let lines = select(&text, trace.start, first, last).with_context(|| {
            format!("call {} has lines {}-{}", call.id, trace.start, trace.start + text.split('\n').count() - 1)
        })?;
        let lines = out.safe(lines);
        out.write_all(lines.as_bytes())?;
        if !lines.is_empty() && !lines.ends_with('\n') {
            out.write_all(b"\n")?;
        }
        return Ok(());
    }

    header(&call, out)?;
    let Some(trace) = &call.trace else {
        let why = if call.page_back {
            "This call read a saved original back, so it was left whole."
        } else if call.saved_tokens != 0 {
            "The result was cut, but its original could not be saved."
        } else {
            "Nothing was hidden: the agent got the whole result."
        };
        writeln!(out, "\n{why}")?;
        return Ok(());
    };
    let text = original(trace)?;
    writeln!(out)?;
    marked(trace, &text, out)?;
    Ok(())
}

fn original(trace: &Trace) -> anyhow::Result<String> {
    let bytes = fs::read(&trace.original)
        .with_context(|| format!("the original is gone; `ztk prune` or `keep_days` removed {}", trace.original))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Lines `first..=last` of a text whose first line has number `start`; `None` when it does not have them all.
fn select(text: &str, start: usize, first: usize, last: usize) -> Option<&str> {
    let skip = first.checked_sub(start)?;
    let mut ends = text.match_indices('\n').map(|(at, _)| at + 1).chain([text.len()]);
    let from = if skip == 0 { 0 } else { ends.nth(skip - 1).filter(|_| skip < text.split('\n').count())? };
    let to = ends.nth(last - first)?;
    Some(&text[from..to])
}

fn header(call: &CallRecord, out: &mut Out) -> io::Result<()> {
    let title = format!("Call {}", call.id);
    let time = local_time(call.at);
    let (title, time) = (out.paint(Style::Bold, &title), out.paint(Style::Dim, &time));
    writeln!(out, "{title}  {}  {time}", out.safe(&call.tool))?;
    let mut row = |name: &str, value: &str| -> io::Result<()> {
        if value.is_empty() {
            return Ok(());
        }
        let name = format!("{name:<9}");
        let name = out.paint(Style::Dim, &name).into_owned();
        let value = out.safe(value).replace('\n', &format!("\n{:11}", ""));
        writeln!(out, "{name}  {value}")
    };
    row("source", &call.ctx.source)?;
    row("intent", &call.ctx.intent)?;
    row("steps", &call.steps.join(", "))?;
    let chars = format!("{} -> {} characters", grouped(call.in_chars as u64), grouped(call.out_chars as u64));
    let tokens = format!("{} -> {} tokens", grouped(call.in_tokens as u64), grouped(call.out_tokens as u64));
    row("sizes", &format!("{chars}, {tokens}"))?;
    if call.trace.is_some() {
        let plain = grouped(call.plain_tokens as u64);
        row("saved", &format!("{} tokens against the {plain} the host would show", grouped(call.saved_tokens)))?;
    }
    let asked = match call.score_requests {
        0 => "service not asked".to_owned(),
        n => {
            let failed =
                if call.score_failures > 0 { format!(", {} failed", call.score_failures) } else { String::new() };
            format!("{} ms of it for {}{failed}", grouped(call.score_ms), counted(n as usize, "service request"))
        }
    };
    row("time", &format!("{} ms, {asked}", grouped(call.ms)))?;
    if call.holdout {
        row("held out", "for comparison: the agent got the whole result, this is the cut it would have got")?;
    }
    if let Some(error) = &call.error {
        row("error", error)?;
    }
    if let Some(trace) = &call.trace {
        row("file", trace.path.as_deref().unwrap_or_default())?;
        row("original", &trace.original)?;
    }
    Ok(())
}

fn marked(trace: &Trace, text: &str, out: &mut Out) -> io::Result<()> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    // `kept` holds sorted 1-based positions, whatever number the first line has.
    let mut kept = trace.kept.iter().copied().peekable();
    let is_kept = |at: usize| {
        while kept.next_if(|&[_, last]| last < at).is_some() {}
        kept.peek().is_some_and(|&[first, _]| first <= at)
    };
    let shown: Vec<bool> = (1..=lines.len()).map(is_kept).collect();
    let hidden = shown.iter().filter(|&&shown| !shown).count();
    writeln!(out, "{} of {}, marked with `-`:", counted(hidden, "hidden line"), grouped(lines.len() as u64))?;
    let width = (trace.start + lines.len()).to_string().len();
    for (i, (line, shown)) in lines.iter().zip(shown).enumerate() {
        let mark = if shown { ' ' } else { '-' };
        let row = format!("{mark} {:>width$}  {}", trace.start + i, out.safe(line.trim_end_matches('\r')));
        let row = row.trim_end();
        if shown {
            writeln!(out, "{row}")?;
        } else {
            writeln!(out, "{}", out.paint(Style::Dim, row))?;
        }
    }
    Ok(())
}

pub fn stats(days: u32, json: bool, out: &mut Out) -> anyhow::Result<()> {
    stats_from(&Store::open()?, days, json, out)
}

fn stats_from(store: &Store, days: u32, json: bool, out: &mut Out) -> anyhow::Result<()> {
    let filter = Filter { since: Some(now_ms() - i64::from(days) * DAY_MS), ..Filter::default() };
    let totals = store.totals(&filter)?;
    let tools = store.totals_by_tool(&filter)?;
    if json {
        let mut report = fields(&totals);
        report["days"] = days.into();
        report["tools"] = tools
            .iter()
            .map(|(tool, totals)| {
                let mut entry = json!({ "tool": tool });
                if let (Value::Object(entry), Value::Object(fields)) = (&mut entry, fields(totals)) {
                    entry.extend(fields);
                }
                entry
            })
            .collect();
        writeln!(out, "{report:#}")?;
        return Ok(());
    }

    let period = if days == 1 { "day".to_owned() } else { format!("{days} days") };
    if totals.calls == 0 {
        writeln!(out, "No calls recorded in the last {period}.")?;
        writeln!(out, "{}", out.commands("`ztk install` adds the hook to your agent, `ztk doctor` checks it."))?;
        return Ok(());
    }
    heading(out, &format!("Last {period}"))?;
    let net = net(&totals);
    let share = if totals.in_tokens > 0 {
        format!(" ({:.1}% of the input)", net as f64 * 100.0 / totals.in_tokens as f64)
    } else {
        String::new()
    };
    let service = if totals.score_requests == 0 {
        "not asked".to_owned()
    } else {
        format!(
            "{} requests, {} failed, {} ms median, {} ms at the 95th percentile",
            grouped(totals.score_requests),
            grouped(totals.score_failures),
            grouped(totals.score_ms_p50),
            grouped(totals.score_ms_p95)
        )
    };
    let color = if net < 0 { Style::Red } else { Style::Green };
    let net = format!("{}{share}", out.paint(color, &grouped(net)));
    for (name, value) in [
        ("net savings", net),
        ("saved", grouped(totals.saved_tokens)),
        ("read back", grouped(totals.fetched_tokens)),
        ("input tokens", grouped(totals.in_tokens)),
        ("calls", format!("{}, {} cut", grouped(totals.calls), grouped(totals.cut))),
        ("service", service),
    ] {
        writeln!(out, "{}  {value}", out.paint(Style::Dim, &format!("{name:<12}")))?;
    }
    writeln!(out)?;
    by_tool(&tools, out)
}

fn by_tool(tools: &[(String, Totals)], out: &mut Out) -> anyhow::Result<()> {
    const BAR: usize = 12;
    let mut rows = vec![["tool", "calls", "cut", "input", "saved", "read back", "net"].map(str::to_owned)];
    rows.extend(tools.iter().map(|(tool, totals)| {
        [
            out.safe(tool).into_owned(),
            grouped(totals.calls),
            grouped(totals.cut),
            grouped(totals.in_tokens),
            grouped(totals.saved_tokens),
            grouped(totals.fetched_tokens),
            grouped(net(totals)),
        ]
    }));
    let widths: [usize; 7] = std::array::from_fn(|at| rows.iter().map(|row| cells::width(&row[at])).max().unwrap_or(0));
    let most = tools.iter().map(|(_, totals)| net(totals)).max().unwrap_or(0).max(1);
    for (at, row) in rows.iter().enumerate() {
        let mut line = String::new();
        for (column, (cell, width)) in row.iter().zip(widths).enumerate() {
            let pad = " ".repeat(width - cells::width(cell));
            line += &if column == 0 { format!("{cell}{pad}") } else { format!("  {pad}{cell}") };
        }
        let Some((_, totals)) = at.checked_sub(1).map(|at| &tools[at]) else {
            heading(out, &line)?;
            continue;
        };
        // The bars compare the tools at a glance; a program has the numbers.
        let share = net(totals).max(0) as f64 / most as f64;
        let bar = "━".repeat((share * BAR as f64).round() as usize);
        if out.is_terminal() && !bar.is_empty() {
            line += &format!("  {}", out.paint(Style::Green, &bar));
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

fn heading(out: &mut Out, text: &str) -> io::Result<()> {
    writeln!(out, "{}", out.paint(Style::Bold, text))
}

fn net(totals: &Totals) -> i64 {
    totals.saved_tokens - totals.fetched_tokens as i64
}

fn fields(totals: &Totals) -> Value {
    json!({
        "calls": totals.calls,
        "cut": totals.cut,
        "in_tokens": totals.in_tokens,
        "saved_tokens": totals.saved_tokens,
        "fetched_tokens": totals.fetched_tokens,
        "net_tokens": net(totals),
        "score_requests": totals.score_requests,
        "score_failures": totals.score_failures,
        "score_ms_p50": totals.score_ms_p50,
        "score_ms_p95": totals.score_ms_p95,
    })
}

pub fn prune(days: Option<u32>, out: &mut Out) -> anyhow::Result<()> {
    let days = match days {
        Some(days) => days,
        None => Config::load()?.keep_days,
    };
    let folders = Archive::prune(days)?;
    let sessions = Store::open()?.prune(days)?;
    let age = counted(days as usize, "day");
    if folders == 0 && sessions == 0 {
        writeln!(out, "Nothing to delete: no session is older than {age}.")?;
    } else {
        let folders = counted(folders, "folder");
        writeln!(out, "Deleted {} and {folders} of originals older than {age}.", counted(sessions, "session"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_text_cannot_drive_the_terminal() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open_in(home.path()).unwrap();
        let session = store.session("pi", "s", "/work").unwrap().id;
        let original = home.path().join("original.log");
        fs::write(&original, "one\n\x1b]0;evil\x07\u{202e}\ntwo\n").unwrap();
        let trace = Trace {
            original: original.to_str().unwrap().into(),
            start: 1,
            lines: 3,
            kept: vec![[1, 1]],
            ..Trace::default()
        };
        let call = CallRecord {
            session,
            tool: "mcp\x1b[2J\u{202e}".into(),
            at: now_ms(),
            trace: Some(trace),
            ..CallRecord::default()
        };
        let call = store.add_call(&call).unwrap();

        let show = |terminal, range| Out::capture(terminal, |out| show_from(&store, &Target { call, range }, out));
        assert_eq!(show(false, Some((2, 2))), "\x1b]0;evil\x07\u{202e}\n");
        assert_eq!(show(true, Some((2, 2))), "\u{241b}]0;evil\u{2407}\u{fffd}\n");
        let stats = Out::capture(true, |out| stats_from(&store, 1, false, out));
        for shown in [show(true, None), stats] {
            assert!(shown.contains("mcp\u{241b}[2J\u{fffd}"), "{shown}");
            assert!(!shown.contains(['\x1b', '\x07', '\u{202e}']), "{shown:?}");
        }
    }

    #[test]
    fn show_takes_a_call_and_an_optional_range() {
        assert_eq!(parse_target("12").unwrap(), Target { call: 12, range: None });
        assert_eq!(parse_target("12:30-80").unwrap(), Target { call: 12, range: Some((30, 80)) });
        assert_eq!(parse_target("1:7-7").unwrap(), Target { call: 1, range: Some((7, 7)) });
        for bad in [
            "",
            "x",
            "-1",
            "+1",
            "1.5",
            "12:",
            "12:5",
            "12:5-",
            "12:-5",
            "12:0-5",
            "12:8-5",
            "12:+1-5",
            "12:1-2-3",
            "12:a-b",
            "12: 1-2",
            ":1-2",
            "99999999999999999999",
            "1:1-99999999999999999999",
        ] {
            assert!(parse_target(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_range_uses_the_numbers_of_the_markers() {
        let text = "a\nb\r\nc\n";
        assert_eq!(select(text, 1, 1, 1), Some("a\n"));
        assert_eq!(select(text, 1, 2, 3), Some("b\r\nc\n"));
        assert_eq!(select(text, 40, 41, 41), Some("b\r\n"));
        // The empty piece after the last line break has a number too.
        assert_eq!(select(text, 1, 3, 4), Some("c\n"));
        assert_eq!(select(text, 1, 4, 4), Some(""));
        assert_eq!(select("a\nb", 1, 2, 2), Some("b"));
        for (start, first, last) in [(1, 5, 5), (1, 3, 5), (40, 39, 41), (40, 1, 2)] {
            assert_eq!(select(text, start, first, last), None, "{start} {first}-{last}");
        }
    }
}
