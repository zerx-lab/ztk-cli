//! State of the interface. Keys and store replies change it; whatever it needs from the store goes out as a request,
//! so nothing here waits.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::cells;
use super::detail::{Detail, Scroll};
use super::zh;
use crate::store::{CallRecord, Filter, Totals};

/// Calls loaded at first and added each time the end comes near.
pub const PAGE: usize = 1_000;
/// Rows kept loaded below the selection, so that calls arriving above never push it out.
const MARGIN: usize = 200;
const PERIODS: [u32; 3] = [30, 1, 7];
/// Characters of the source a list row can show.
const LABEL_CHARS: usize = 300;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Calls { filter: Filter, limit: usize },
    Open(i64),
    Stats { host: Option<String>, days: u32 },
}

#[derive(Debug)]
pub enum Reply {
    /// Another process wrote to the store.
    Changed,
    /// `hosts`: every host the store knows.
    Calls {
        filter: Filter,
        limit: usize,
        rows: Vec<Row>,
        hosts: Vec<String>,
    },
    Opened(Box<Detail>),
    /// The record was pruned.
    Gone(i64),
    Stats(Box<Summary>),
    /// `open`: the call that could not be opened.
    Failed {
        open: Option<i64>,
        error: String,
    },
}

/// What the list shows of one call.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: i64,
    /// `YYYY-MM-DD HH:MM:SS`, local.
    pub time: String,
    pub host: String,
    pub tool: String,
    pub steps: String,
    pub tokens: String,
    pub share: String,
    pub saved: i64,
    pub scoring: String,
    pub failures: bool,
    pub error: bool,
    pub label: String,
    /// Lower case, for the text filter.
    haystack: String,
}

impl Row {
    pub fn new(record: &CallRecord, host: &str, time: &str) -> Row {
        let steps = record.steps.join(",");
        let ctx = &record.ctx;
        let label = if ctx.source.trim().is_empty() { &ctx.intent } else { &ctx.source };
        let tag = if record.error.is_some() {
            zh::TAG_ERROR
        } else if record.holdout {
            zh::TAG_HOLDOUT
        } else {
            ""
        };
        Row {
            id: record.id,
            time: time.to_owned(),
            host: cells::one_line(host, LABEL_CHARS),
            tool: cells::one_line(&record.tool, LABEL_CHARS),
            steps: cells::one_line(&format!("{tag} {steps}"), LABEL_CHARS),
            tokens: format!("{}→{}", cells::count(record.in_tokens as u64), cells::count(record.out_tokens as u64)),
            share: if record.saved_tokens == 0 {
                "—".into()
            } else {
                cells::percent(record.saved_tokens as f64, record.plain_tokens as f64, 0)
            },
            saved: record.saved_tokens,
            scoring: if record.score_requests == 0 { "—".into() } else { cells::millis(record.score_ms) },
            failures: record.score_failures > 0,
            error: record.error.is_some(),
            label: cells::one_line(label, LABEL_CHARS),
            haystack: format!("{host}\n{}\n{steps}\n{}\n{}", record.tool, ctx.source, ctx.intent).to_lowercase(),
        }
    }
}

#[derive(Debug)]
pub struct Day {
    /// `YYYY-MM-DD`, local.
    pub date: String,
    pub saved: i64,
}

#[derive(Debug)]
pub struct Summary {
    pub host: Option<String>,
    pub days: u32,
    pub totals: Totals,
    pub tools: Vec<(String, Totals)>,
    /// One entry per day, oldest first, days without calls included.
    pub daily: Vec<Day>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    Calls,
    Detail,
    Stats,
}

#[derive(Debug)]
pub enum Open {
    Nothing,
    Loading(i64),
    Gone,
    Failed(String),
    Ready(Box<Detail>),
}

pub struct Calls {
    pub rows: Vec<Row>,
    /// Indexes into `rows` that pass the text filter.
    pub shown: Vec<usize>,
    pub scroll: Scroll,
    pub selected: Option<i64>,
    pub filter: Filter,
    pub text: String,
    pub limit: usize,
    pub loaded: bool,
    /// The filter changed since the last reply: a selection that is gone restarts at the top.
    refiltered: bool,
}

impl Calls {
    /// Whether the store may hold older calls.
    pub fn more(&self) -> bool {
        self.rows.len() >= self.limit
    }

    /// Applies the text filter and finds the selected call again.
    fn arrange(&mut self, restart: bool) {
        let needle = self.text.to_lowercase();
        self.shown.clear();
        self.shown
            .extend(self.rows.iter().enumerate().filter(|(_, row)| row.haystack.contains(&needle)).map(|(at, _)| at));
        let found = self.selected.and_then(|id| self.shown.iter().position(|&at| self.rows[at].id == id));
        if let Some(at) = found {
            // At the very top new calls push the list down in view; further down the view stands still.
            if self.scroll.top > 0 {
                self.scroll.top = (self.scroll.top + at).saturating_sub(self.scroll.cursor);
            }
            self.scroll.cursor = at;
        } else if restart {
            self.scroll.cursor = 0;
        }
        self.scroll.settle(self.shown.len());
        self.select();
    }

    fn select(&mut self) {
        self.selected = self.shown.get(self.scroll.cursor).map(|&at| self.rows[at].id);
    }

    /// Raises the limit when the selection is close to the last loaded call. True when it did.
    fn grow(&mut self) -> bool {
        let near = self.shown.get(self.scroll.cursor).is_some_and(|at| at + MARGIN >= self.rows.len());
        let grows = near && self.more();
        if grows {
            self.limit += PAGE;
        }
        grows
    }
}

pub struct StatsView {
    pub host: Option<String>,
    pub days: u32,
    pub summary: Option<Box<Summary>>,
    pub scroll: Scroll,
}

pub struct App {
    pub color: bool,
    pub view: View,
    pub help: bool,
    /// The text filter takes the keys.
    pub editing: bool,
    pub quit: bool,
    pub calls: Calls,
    pub open: Open,
    pub stats: StatsView,
    /// A call was ever listed: the store is not empty.
    pub seen: bool,
    pub notice: Option<&'static str>,
    pub error: Option<String>,
    hosts: Vec<String>,
    tools: Vec<String>,
    /// For the store, in order; the caller takes them out.
    pub requests: Vec<Request>,
}

impl App {
    pub fn new(color: bool) -> App {
        let mut app = App {
            color,
            view: View::Calls,
            help: false,
            editing: false,
            quit: false,
            calls: Calls {
                rows: Vec::new(),
                shown: Vec::new(),
                scroll: Scroll::default(),
                selected: None,
                filter: Filter::default(),
                text: String::new(),
                limit: PAGE,
                loaded: false,
                refiltered: false,
            },
            open: Open::Nothing,
            stats: StatsView { host: None, days: PERIODS[0], summary: None, scroll: Scroll::default() },
            seen: false,
            notice: None,
            error: None,
            hosts: Vec::new(),
            tools: Vec::new(),
            requests: Vec::new(),
        };
        app.ask_calls();
        app
    }

    fn ask_calls(&mut self) {
        self.requests.push(Request::Calls { filter: self.calls.filter.clone(), limit: self.calls.limit });
    }

    fn ask_stats(&mut self) {
        self.requests.push(Request::Stats { host: self.stats.host.clone(), days: self.stats.days });
    }

    pub fn apply(&mut self, reply: Reply) {
        match reply {
            Reply::Changed => {
                self.calls.grow();
                self.ask_calls();
                if self.view == View::Stats {
                    self.ask_stats();
                }
            }
            Reply::Calls { filter, limit, rows, hosts } => {
                if filter != self.calls.filter || limit != self.calls.limit {
                    return;
                }
                self.error = None;
                self.seen |= !rows.is_empty();
                self.hosts = hosts;
                for row in &rows {
                    learn(&mut self.tools, &row.tool);
                }
                self.calls.rows = rows;
                self.calls.loaded = true;
                let restart = std::mem::take(&mut self.calls.refiltered);
                self.calls.arrange(restart);
            }
            Reply::Opened(detail) => {
                if matches!(self.open, Open::Loading(id) if id == detail.id) {
                    self.open = Open::Ready(detail);
                }
            }
            Reply::Gone(gone) => {
                if matches!(self.open, Open::Loading(id) if id == gone) {
                    self.open = Open::Gone;
                }
            }
            Reply::Stats(summary) => {
                if summary.host != self.stats.host || summary.days != self.stats.days {
                    return;
                }
                self.error = None;
                for (tool, _) in &summary.tools {
                    learn(&mut self.tools, tool);
                }
                self.stats.summary = Some(summary);
            }
            Reply::Failed { open, error } => {
                let error = cells::one_line(&error, LABEL_CHARS);
                if matches!(self.open, Open::Loading(id) if open == Some(id)) {
                    self.open = Open::Failed(error);
                } else {
                    self.error = Some(error);
                }
            }
        }
    }

    pub fn update(&mut self, key: KeyEvent) {
        self.notice = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit |= matches!(key.code, KeyCode::Char('c' | 'C'));
            return;
        }
        if self.editing {
            return self.edit(key.code);
        }
        if self.help {
            self.help = false;
            if matches!(key.code, KeyCode::Char('?') | KeyCode::Esc) {
                return;
            }
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('1') => self.show(View::Calls),
            KeyCode::Char('2') => self.show(View::Detail),
            KeyCode::Char('3') => self.show(View::Stats),
            KeyCode::Tab => self.show(match self.view {
                View::Calls => View::Detail,
                View::Detail => View::Stats,
                View::Stats => View::Calls,
            }),
            KeyCode::BackTab => self.show(match self.view {
                View::Calls => View::Stats,
                View::Detail => View::Calls,
                View::Stats => View::Detail,
            }),
            code => match self.view {
                View::Calls => self.calls_key(code),
                View::Detail => self.detail_key(code),
                View::Stats => self.stats_key(code),
            },
        }
    }

    fn show(&mut self, view: View) {
        self.view = view;
        match view {
            View::Calls => {}
            View::Detail => self.open_selected(),
            View::Stats => self.ask_stats(),
        }
    }

    /// Opens the selected call, unless it is the one already open.
    fn open_selected(&mut self) {
        let Some(id) = self.calls.selected else { return };
        let open = match &self.open {
            Open::Loading(open) => Some(*open),
            Open::Ready(detail) => Some(detail.id),
            Open::Nothing | Open::Gone | Open::Failed(_) => None,
        };
        if open != Some(id) {
            self.open = Open::Loading(id);
            self.requests.push(Request::Open(id));
        }
    }

    fn edit(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter => self.editing = false,
            KeyCode::Esc => {
                self.editing = false;
                self.calls.text.clear();
            }
            KeyCode::Backspace => {
                self.calls.text.pop();
            }
            KeyCode::Char(c) => self.calls.text.push(cells::safe(c)),
            _ => return,
        }
        self.calls.arrange(true);
    }

    fn calls_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter if self.calls.selected.is_some() => self.show(View::Detail),
            KeyCode::Char('/') => self.editing = true,
            KeyCode::Esc => {
                self.calls.text.clear();
                self.calls.arrange(true);
            }
            KeyCode::Char('h') => {
                self.calls.filter.host = after(&self.hosts, self.calls.filter.host.as_deref());
                self.refilter();
            }
            KeyCode::Char('t') => {
                self.calls.filter.tool = after(&self.tools, self.calls.filter.tool.as_deref());
                self.refilter();
            }
            KeyCode::Char('c') => {
                self.calls.filter.cut = !self.calls.filter.cut;
                self.refilter();
            }
            _ => {
                let calls = &mut self.calls;
                if !calls.scroll.key(code, calls.shown.len()) {
                    return;
                }
                calls.select();
                // With a text filter the next match can be far below the loaded calls.
                let at_end = calls.scroll.cursor + 1 >= calls.shown.len()
                    && matches!(code, KeyCode::Down | KeyCode::PageDown | KeyCode::End | KeyCode::Char('G'));
                if calls.grow() {
                    self.ask_calls();
                } else if at_end && calls.more() {
                    calls.limit += PAGE;
                    self.ask_calls();
                }
            }
        }
    }

    fn refilter(&mut self) {
        self.calls.limit = PAGE;
        self.calls.refiltered = true;
        self.ask_calls();
    }

    fn detail_key(&mut self, code: KeyCode) {
        if code == KeyCode::Esc {
            self.view = View::Calls;
        } else if let Open::Ready(detail) = &mut self.open {
            self.notice = detail.key(code);
        }
    }

    fn stats_key(&mut self, code: KeyCode) {
        let stats = &mut self.stats;
        match code {
            KeyCode::Char('s') => {
                let at = PERIODS.iter().position(|&days| days == stats.days).unwrap_or(0);
                stats.days = PERIODS[(at + 1) % PERIODS.len()];
            }
            KeyCode::Char('h') => stats.host = after(&self.hosts, stats.host.as_deref()),
            _ => {
                let tools = stats.summary.as_ref().map_or(0, |summary| summary.tools.len());
                stats.scroll.key(code, tools);
                return;
            }
        }
        stats.summary = None;
        self.ask_stats();
    }
}

/// The next choice of a filter: none, then each option, then none again.
fn after(options: &[String], current: Option<&str>) -> Option<String> {
    match current {
        None => options.first().cloned(),
        Some(current) => options.iter().position(|o| o == current).and_then(|at| options.get(at + 1)).cloned(),
    }
}

fn learn(names: &mut Vec<String>, name: &str) {
    if let Err(at) = names.binary_search_by(|known| known.as_str().cmp(name)) {
        names.insert(at, name.to_owned());
    }
}
