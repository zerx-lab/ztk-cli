//! State of the interface. Keys and store replies change it; whatever it needs from the store goes out as a request,
//! so nothing here waits.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::cells;
use super::detail::{Detail, Scroll};
use super::theme::Theme;
use super::zh;
use crate::cloud;
use crate::store::{CallRecord, Filter, Totals};

/// Calls loaded at first and added each time the end comes near.
pub const PAGE: usize = 1_000;
/// Rows kept loaded below the selection, so that calls arriving above never push it out.
const MARGIN: usize = 200;
/// Days the statistics can cover.
pub const PERIODS: [u32; 3] = [1, 7, 30];
/// Characters of the source a list row can show.
const LABEL_CHARS: usize = 300;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Calls { filter: Filter, limit: usize },
    Open(i64),
    Stats { host: Option<String>, days: u32 },
    Login { url: String, email: String, password: String },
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
    /// `url` on success, the reason on failure.
    Login(Result<String, String>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoginField {
    Url,
    Email,
    Password,
}

#[derive(Debug)]
pub struct Login {
    pub open: bool,
    pub url: String,
    pub email: String,
    pub password: String,
    pub field: LoginField,
    pub busy: bool,
    pub error: Option<String>,
}

impl Login {
    fn new() -> Login {
        Login {
            open: false,
            url: String::new(),
            email: String::new(),
            password: String::new(),
            field: LoginField::Url,
            busy: false,
            error: None,
        }
    }

    fn show(&mut self, url: String) {
        self.open = true;
        self.url = url;
        self.password.clear();
        self.busy = false;
        self.error = None;
        self.field = if self.url.trim().is_empty() { LoginField::Url } else { LoginField::Email };
    }

    fn active_mut(&mut self) -> &mut String {
        match self.field {
            LoginField::Url => &mut self.url,
            LoginField::Email => &mut self.email,
            LoginField::Password => &mut self.password,
        }
    }

    fn next(&mut self, back: bool) {
        const FIELDS: [LoginField; 3] = [LoginField::Url, LoginField::Email, LoginField::Password];
        let at = FIELDS.iter().position(|field| *field == self.field).unwrap_or(0);
        let step = if back { FIELDS.len() - 1 } else { 1 };
        self.field = FIELDS[(at + step) % FIELDS.len()];
    }

    fn submit(&mut self) -> Option<Request> {
        let url = match cloud::normalize_url(&self.url) {
            Ok(url) => url,
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                return None;
            }
        };
        let email = self.email.trim().to_owned();
        if email.is_empty() {
            self.error = Some(zh::LOGIN_NO_EMAIL.into());
            return None;
        }
        if self.password.is_empty() {
            self.error = Some(zh::LOGIN_NO_PASSWORD.into());
            return None;
        }
        self.url = url.clone();
        self.busy = true;
        self.error = None;
        Some(Request::Login { url, email, password: self.password.clone() })
    }
}

/// What became of a call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Cut,
    Whole,
    /// Left whole for comparison.
    Holdout,
    /// Read a saved original back.
    PageBack,
    Error,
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
    pub mark: Mark,
    pub input: String,
    /// `None` when it is the input.
    pub output: Option<String>,
    /// Part of the plain text that was saved.
    pub share: Option<f64>,
    pub scoring: String,
    pub failures: bool,
    pub label: String,
    /// The intent, when the label is the source.
    pub note: String,
    /// Lower case, for the text filter.
    haystack: String,
}

impl Row {
    pub fn new(record: &CallRecord, host: &str, time: &str) -> Row {
        let steps = record.steps.join(",");
        let ctx = &record.ctx;
        let (label, note) =
            if ctx.source.trim().is_empty() { (&*ctx.intent, "") } else { (&*ctx.source, &*ctx.intent) };
        let mark = if record.error.is_some() {
            Mark::Error
        } else if record.holdout {
            Mark::Holdout
        } else if record.page_back {
            Mark::PageBack
        } else if record.saved_tokens != 0 {
            Mark::Cut
        } else {
            Mark::Whole
        };
        Row {
            id: record.id,
            time: time.to_owned(),
            host: cells::one_line(host, LABEL_CHARS),
            tool: cells::one_line(&record.tool, LABEL_CHARS),
            steps: cells::one_line(&steps, LABEL_CHARS),
            mark,
            input: cells::count(record.in_tokens as u64),
            output: (record.out_tokens != record.in_tokens).then(|| cells::count(record.out_tokens as u64)),
            share: record.saved_share(),
            scoring: if record.score_requests == 0 { String::new() } else { cells::millis(record.score_ms) },
            failures: record.score_failures > 0,
            label: cells::one_line(label, LABEL_CHARS),
            note: cells::one_line(note, LABEL_CHARS),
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
    /// `last`: the call shown until the new one is read.
    Loading {
        id: i64,
        last: Option<Box<Detail>>,
    },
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    Host,
    Tool,
}

/// The choices of one filter. Moving through them applies them at once.
pub struct Menu {
    pub field: Field,
    /// `None` stands for all.
    pub options: Vec<Option<String>>,
    pub scroll: Scroll,
    before: Option<String>,
}

pub struct App {
    pub theme: &'static Theme,
    pub view: View,
    pub menu: Option<Menu>,
    pub help: bool,
    /// The text filter takes the keys.
    pub editing: bool,
    pub quit: bool,
    pub calls: Calls,
    pub open: Open,
    pub stats: StatsView,
    pub login: Login,
    /// qwld-cloud address remembered from the config or the last sign-in.
    cloud_url: String,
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
    pub fn new(theme: &'static Theme) -> App {
        let mut app = App {
            theme,
            view: View::Calls,
            menu: None,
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
            stats: StatsView { host: None, days: PERIODS[2], summary: None, scroll: Scroll::default() },
            login: Login::new(),
            cloud_url: String::new(),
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

    /// Sets the remembered qwld-cloud address and, when needed, opens the sign-in box.
    pub fn configure_cloud(&mut self, url: String, ask: bool) {
        self.cloud_url = url.clone();
        if ask {
            self.start_login(url);
        }
    }

    fn start_login(&mut self, url: String) {
        self.notice = None;
        self.login.show(url);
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
            Reply::Opened(mut detail) => {
                if let Open::Loading { id, last } = &self.open
                    && *id == detail.id
                {
                    // Going from call to call keeps the way they are shown.
                    if let Some(last) = last {
                        detail.fold = last.fold;
                        detail.model = last.model;
                    }
                    self.open = Open::Ready(detail);
                }
            }
            Reply::Gone(gone) => {
                if matches!(self.open, Open::Loading { id, .. } if id == gone) {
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
                if matches!(self.open, Open::Loading { id, .. } if open == Some(id)) {
                    self.open = Open::Failed(error);
                } else {
                    self.error = Some(error);
                }
            }
            Reply::Login(result) => {
                self.login.busy = false;
                match result {
                    Ok(url) => {
                        self.cloud_url = url;
                        self.login.open = false;
                        self.login.password.clear();
                        self.login.error = None;
                        self.error = None;
                        self.notice = Some(zh::LOGIN_OK);
                    }
                    Err(error) => {
                        self.login.error = Some(cells::one_line(&error, LABEL_CHARS));
                    }
                }
            }
        }
    }

    pub fn update(&mut self, key: KeyEvent) {
        self.notice = None;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.quit = true;
            return;
        }
        if self.login.open {
            self.login_key(key);
            return;
        }
        if self.editing {
            return match key.code {
                KeyCode::Char('u') if control => {
                    self.calls.text.clear();
                    self.calls.arrange(true);
                }
                _ if control => {}
                code => self.edit(code),
            };
        }
        let code = match key.code {
            KeyCode::Char('d' | 'f') if control => KeyCode::PageDown,
            KeyCode::Char('u' | 'b') if control => KeyCode::PageUp,
            _ if control => return,
            KeyCode::Char(' ') => KeyCode::PageDown,
            KeyCode::Char('j') => KeyCode::Down,
            KeyCode::Char('k') => KeyCode::Up,
            code => code,
        };
        if self.help {
            self.help = false;
            if matches!(code, KeyCode::Char('?') | KeyCode::Esc) {
                return;
            }
        }
        if self.menu.is_some() && self.menu_key(code) {
            return;
        }
        match code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('l') => {
                let url = self.cloud_url.clone();
                self.start_login(url);
            }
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

    fn login_key(&mut self, key: KeyEvent) {
        if self.login.busy {
            return;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.login.open = false;
                self.login.password.clear();
            }
            KeyCode::Tab | KeyCode::Down => self.login.next(false),
            KeyCode::BackTab | KeyCode::Up => self.login.next(true),
            KeyCode::Enter => {
                if let Some(request) = self.login.submit() {
                    self.requests.push(request);
                }
            }
            KeyCode::Char('u') if control => {
                self.login.active_mut().clear();
                self.login.error = None;
            }
            KeyCode::Backspace => {
                self.login.active_mut().pop();
                self.login.error = None;
            }
            KeyCode::Char(c) if !control => {
                let field = self.login.field;
                let limit = match field {
                    LoginField::Url => 256,
                    LoginField::Email => 254,
                    LoginField::Password => 128,
                };
                let active = self.login.active_mut();
                if active.chars().count() < limit {
                    active.push(cells::safe(c));
                }
                self.login.error = None;
            }
            _ => {}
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
        let Some(wanted) = self.calls.selected else { return };
        let open = match &self.open {
            Open::Loading { id, .. } => Some(*id),
            Open::Ready(detail) => Some(detail.id),
            Open::Nothing | Open::Gone | Open::Failed(_) => None,
        };
        if open != Some(wanted) {
            let last = match std::mem::replace(&mut self.open, Open::Nothing) {
                Open::Ready(detail) => Some(detail),
                Open::Loading { last, .. } => last,
                Open::Nothing | Open::Gone | Open::Failed(_) => None,
            };
            self.open = Open::Loading { id: wanted, last };
            self.requests.push(Request::Open(wanted));
        }
    }

    /// Opens the call before or after the open one, as the list orders them.
    fn step(&mut self, code: KeyCode) {
        let before = self.calls.selected;
        self.move_selection(code);
        if self.calls.selected != before {
            self.open_selected();
        } else if code == KeyCode::Up {
            self.notice = Some(zh::NEWEST_CALL);
        } else if !self.calls.more() {
            self.notice = Some(zh::OLDEST_CALL);
        }
    }

    /// The filter a menu of the current view changes.
    fn chosen(&mut self, field: Field) -> &mut Option<String> {
        match (self.view, field) {
            (View::Stats, _) => &mut self.stats.host,
            (_, Field::Host) => &mut self.calls.filter.host,
            (_, Field::Tool) => &mut self.calls.filter.tool,
        }
    }

    fn choose(&mut self, field: Field, choice: Option<String>) {
        let chosen = self.chosen(field);
        if *chosen == choice {
            return;
        }
        *chosen = choice;
        if self.view == View::Stats {
            self.ask_stats();
        } else {
            self.refilter();
        }
    }

    /// Opens on the choice after the current one, so that the key alone goes through all of them.
    fn open_menu(&mut self, field: Field) {
        let before = self.chosen(field).clone();
        let names = match field {
            Field::Host => &self.hosts,
            Field::Tool => &self.tools,
        };
        let options: Vec<_> = std::iter::once(None).chain(names.iter().cloned().map(Some)).collect();
        let cursor = options.iter().position(|option| *option == before).unwrap_or(0);
        self.menu = Some(Menu { field, options, scroll: Scroll { cursor, ..Scroll::default() }, before });
        self.next_choice();
    }

    fn next_choice(&mut self) {
        let Some(menu) = &mut self.menu else { return };
        menu.scroll.cursor = (menu.scroll.cursor + 1) % menu.options.len();
        menu.scroll.settle(menu.options.len());
        let (field, choice) = (menu.field, menu.options[menu.scroll.cursor].clone());
        self.choose(field, choice);
    }

    /// False for a key that has nothing to do with the menu: it closes the menu and acts as usual.
    fn menu_key(&mut self, code: KeyCode) -> bool {
        let Some(menu) = &mut self.menu else { return false };
        let field = menu.field;
        match (code, field) {
            (KeyCode::Char('h'), Field::Host) | (KeyCode::Char('t'), Field::Tool) => self.next_choice(),
            (KeyCode::Enter, _) => self.menu = None,
            (KeyCode::Esc, _) => {
                let before = menu.before.take();
                self.menu = None;
                self.choose(field, before);
            }
            _ if menu.scroll.key(code, menu.options.len()) => {
                let choice = menu.options[menu.scroll.cursor].clone();
                self.choose(field, choice);
            }
            _ => {
                self.menu = None;
                return false;
            }
        }
        true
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
            _ => return self.move_selection(code),
        }
        self.calls.arrange(true);
    }

    fn calls_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Enter if self.calls.selected.is_some() => self.show(View::Detail),
            KeyCode::Char('/') => self.editing = true,
            // The text first, then the other filters.
            KeyCode::Esc if !self.calls.text.is_empty() => {
                self.calls.text.clear();
                self.calls.arrange(true);
            }
            KeyCode::Esc if self.calls.filter != Filter::default() => {
                self.calls.filter = Filter::default();
                self.refilter();
            }
            KeyCode::Char('h') => self.open_menu(Field::Host),
            KeyCode::Char('t') => self.open_menu(Field::Tool),
            KeyCode::Char('c') => {
                self.calls.filter.cut = !self.calls.filter.cut;
                self.refilter();
            }
            _ => self.move_selection(code),
        }
    }

    fn move_selection(&mut self, code: KeyCode) {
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

    fn refilter(&mut self) {
        self.calls.limit = PAGE;
        self.calls.refiltered = true;
        self.ask_calls();
    }

    fn detail_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => self.view = View::Calls,
            KeyCode::Char('[') => self.step(KeyCode::Up),
            KeyCode::Char(']') => self.step(KeyCode::Down),
            _ => {
                if let Open::Ready(detail) = &mut self.open {
                    self.notice = detail.key(code);
                }
            }
        }
    }

    fn stats_key(&mut self, code: KeyCode) {
        let stats = &mut self.stats;
        let tools = stats.summary.as_ref().map_or(&[][..], |summary| &summary.tools);
        match code {
            KeyCode::Char('s') | KeyCode::Right | KeyCode::Left => {
                let step = if code == KeyCode::Left { PERIODS.len() - 1 } else { 1 };
                let at = PERIODS.iter().position(|&days| days == stats.days).unwrap_or(0);
                stats.days = PERIODS[(at + step) % PERIODS.len()];
                self.ask_stats();
            }
            KeyCode::Char('h') => self.open_menu(Field::Host),
            KeyCode::Enter => {
                let Some((tool, _)) = tools.get(stats.scroll.cursor) else { return };
                self.calls.filter = Filter { host: stats.host.clone(), tool: Some(tool.clone()), ..Filter::default() };
                self.calls.text.clear();
                self.refilter();
                self.view = View::Calls;
            }
            _ => {
                let len = tools.len();
                stats.scroll.key(code, len);
            }
        }
    }
}

fn learn(names: &mut Vec<String>, name: &str) {
    if let Err(at) = names.binary_search_by(|known| known.as_str().cmp(name)) {
        names.insert(at, name.to_owned());
    }
}
