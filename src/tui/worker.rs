//! The thread that owns the store: answers requests and reports writes of other processes. Only reads.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::Statement;

use super::app::{Day, Reply, Request, Row, Summary};
use super::detail::{Detail, Source};
use crate::cloud;
use crate::store::{CallRecord, Filter, Store};

const POLL: Duration = Duration::from_millis(250);
const DAY_MS: i64 = 86_400_000;
const CHART_DAYS: u32 = 30;
const SESSIONS: usize = 100_000;

/// Runs until the interface drops its end of a channel.
pub fn serve(store: Store, requests: Receiver<Request>, replies: Sender<Reply>) {
    let mut hosts = Hosts::default();
    let mut version = store.data_version().ok();
    let mut due = Instant::now() + POLL;
    loop {
        match requests.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(first) => {
                for request in latest(first, &requests) {
                    let open = if let Request::Open(id) = request { Some(id) } else { None };
                    let reply = answer(&store, &mut hosts, request)
                        .unwrap_or_else(|e| Reply::Failed { open, error: format!("{e:#}") });
                    if replies.send(reply).is_err() {
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                due = Instant::now() + POLL;
                let reply = match store.data_version() {
                    Ok(now) if version == Some(now) => continue,
                    Ok(now) => {
                        version = Some(now);
                        Reply::Changed
                    }
                    Err(e) => Reply::Failed { open: None, error: format!("{e:#}") },
                };
                if replies.send(reply).is_err() {
                    return;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The newest waiting request of each kind; the older ones ask for something no longer shown.
fn latest(first: Request, waiting: &Receiver<Request>) -> impl Iterator<Item = Request> {
    let (mut open, mut calls, mut stats, mut login) = (None, None, None, None);
    for request in std::iter::once(first).chain(waiting.try_iter()) {
        let slot = match request {
            Request::Open(_) => &mut open,
            Request::Calls { .. } => &mut calls,
            Request::Stats { .. } => &mut stats,
            Request::Login { .. } => &mut login,
        };
        *slot = Some(request);
    }
    [open, calls, stats, login].into_iter().flatten()
}

fn answer(store: &Store, hosts: &mut Hosts, request: Request) -> anyhow::Result<Reply> {
    Ok(match request {
        Request::Calls { filter, limit } => {
            let records = store.calls(&filter, limit)?;
            hosts.cover(store, &records)?;
            let mut clock = clock(store)?;
            let rows = records
                .iter()
                .map(|record| Ok(Row::new(record, hosts.of(record), &local_time(&mut clock, record.at)?)))
                .collect::<anyhow::Result<Vec<_>>>()?;
            Reply::Calls { filter, limit, rows, hosts: hosts.names.clone() }
        }
        Request::Open(id) => match store.call(id)? {
            None => Reply::Gone(id),
            Some(record) => {
                hosts.cover(store, std::slice::from_ref(&record))?;
                let time = local_time(&mut clock(store)?, record.at)?;
                let load = |path: Option<&str>| path.map_or(Source::Absent, Source::load);
                let original = load(record.trace.as_ref().map(|trace| trace.original.as_str()));
                let shaped = load(record.trace.as_ref().map(|trace| trace.shaped.as_str()));
                let host = hosts.of(&record).to_owned();
                Reply::Opened(Box::new(Detail::new(record, &host, &time, original, shaped)))
            }
        },
        Request::Stats { host, days } => {
            let all = Filter { host: host.clone(), ..Filter::default() };
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
            let recent = Filter { since: Some(now - i64::from(days) * DAY_MS), ..all.clone() };
            Reply::Stats(Box::new(Summary {
                totals: store.totals(&recent)?,
                tools: store.totals_by_tool(&recent)?,
                daily: daily(store, &all)?,
                host,
                days,
            }))
        }
        Request::Login { url, email, password } => {
            let result = cloud::login(&url, &email, &password, &cloud::key_name())
                .and_then(|logged| logged.save())
                .map(|config| config.url)
                .map_err(|error| format!("{error:#}"));
            Reply::Login(result)
        }
    })
}

/// Every one of the last days, whether or not the store has calls for it.
fn daily(store: &Store, filter: &Filter) -> anyhow::Result<Vec<Day>> {
    let saved: HashMap<String, i64> =
        store.daily(filter, CHART_DAYS)?.into_iter().map(|(date, _, saved)| (date, saved)).collect();
    let mut date = store.db.prepare("SELECT date('now', 'localtime', ?1)")?;
    (0..CHART_DAYS)
        .rev()
        .map(|back| {
            let date: String = date.query_row([format!("-{back} days")], |row| row.get(0))?;
            Ok(Day { saved: saved.get(&date).copied().unwrap_or(0), date })
        })
        .collect()
}

fn clock(store: &Store) -> rusqlite::Result<Statement<'_>> {
    store.db.prepare("SELECT strftime('%Y-%m-%d %H:%M:%S', ?1, 'unixepoch', 'localtime')")
}

fn local_time(clock: &mut Statement<'_>, at: i64) -> rusqlite::Result<String> {
    // NULL for a time SQLite cannot express.
    let time: Option<String> = clock.query_row([at.div_euclid(1_000)], |row| row.get(0))?;
    Ok(time.unwrap_or_default())
}

/// Hosts by session. A session never changes its host, so the table is read again only for an unknown session.
#[derive(Default)]
struct Hosts {
    by_session: HashMap<i64, String>,
    names: Vec<String>,
}

impl Hosts {
    fn cover(&mut self, store: &Store, records: &[CallRecord]) -> anyhow::Result<()> {
        if records.iter().all(|record| self.by_session.contains_key(&record.session)) {
            return Ok(());
        }
        self.by_session = store.sessions(SESSIONS)?.into_iter().map(|session| (session.id, session.host)).collect();
        self.names = self.by_session.values().cloned().collect();
        self.names.sort();
        self.names.dedup();
        for record in records {
            self.by_session.entry(record.session).or_insert_with(|| "?".into());
        }
        Ok(())
    }

    fn of(&self, record: &CallRecord) -> &str {
        self.by_session.get(&record.session).map_or("?", String::as_str)
    }
}
