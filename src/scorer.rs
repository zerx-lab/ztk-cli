//! Client of the edge17 service (`cloud/app.py`, `POST /v1/spotlight`).

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::fs::{self, File, OpenOptions, Permissions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::{LazyLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use ureq::Agent;
use ureq::http::Uri;

use crate::config::{self, Config};
use crate::redact::{Redactor, redact_text, strip_escapes};
use crate::text::len16;
use crate::types::{CONTEXT_FIELD_CHARS, CallContext, Scorer};

/// The service compares the probe with this text and then ranks against `state.intent` alone, so `{intent}` is literal.
const PROBE: &str = "To get {intent}, the key line is: `";

// Limits of `cloud/app.py`; it counts Unicode characters.
const MAX_ITEMS: usize = 32_768;
const MAX_ITEM_CHARS: usize = 16_384;
const MAX_BODY_BYTES: usize = 32 << 20;

const MAX_REPLY_BYTES: u64 = 8 << 20;

/// Measured on 4 cores: up to 2.8 ms per line when two agents ask at once.
const MS_PER_ITEM: u64 = 4;
/// Longest wait of one instance, over all its requests: hosts stop a hook after 30 s.
const MAX_WAIT_MS: u64 = 15_000;
/// With less time left a request is not worth sending.
const MIN_WAIT: Duration = Duration::from_millis(200);

const FAILURES_TO_OPEN: u32 = 3;
/// A request of more items that is late was too large, which says nothing about smaller ones.
const TELLING_ITEMS: usize = 1_000;
const OPEN_MS: u64 = 30_000;
const OPEN_REFUSED_MS: u64 = 300_000;

const INTENT_CHARS: usize = 2_000;
const INTENT_PART_CHARS: usize = 300;

/// What one call's requests cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub requests: u32,
    pub failures: u32,
    pub items: u32,
    pub ms: u64,
}

/// Asks the service. A refused, late or malformed answer is `None`; repeated failures open a breaker that is shared by
/// all ztk processes through a file in the ztk config folder. Make one per tool call: its requests share one time budget.
pub struct Edge17 {
    pub config: Config,
    pub breaker: PathBuf,
    pub usage: Cell<Usage>,
    left: Cell<Duration>,
}

impl Edge17 {
    pub fn new(config: &Config) -> Edge17 {
        Edge17 {
            config: config.clone(),
            breaker: config::folder().join("breaker"),
            usage: Cell::default(),
            left: Cell::new(Duration::from_millis(MAX_WAIT_MS)),
        }
    }

    /// `GET /health`, then one two-line ranking request; the error says which one failed. For `ztk doctor`.
    pub fn check(&self) -> anyhow::Result<Duration> {
        let base = self.base();
        if base.is_empty() {
            bail!("no service address is set (`url` in config.toml, or ZTK_URL)");
        }
        if let Some(reason) = address_error(base) {
            bail!(reason);
        }
        let items = ["def size():", "    return 1"];
        let limit = self.wait(items.len());
        let health_path = self.config.api.health_path();
        let (agent, address) = (agent(base), format!("{base}{health_path}"));
        within(limit, move || health(agent, &address, limit))
            .with_context(|| format!("GET {base}{health_path} failed"))?;

        let ctx = CallContext { intent: "locate a definition".into(), ..CallContext::default() };
        let body = self.body(&items, &ctx).context("the test request is too large")?;
        let started = Instant::now();
        let answer = self.ask(body, items.len(), limit);
        let took = started.elapsed();
        let spotlight_path = self.config.api.spotlight_path();
        answer.with_context(|| format!("POST {base}{spotlight_path} failed"))?;
        // The service works again, so the other processes need not wait for the breaker.
        self.settle(None);
        Ok(took)
    }

    fn base(&self) -> &str {
        self.config.url.trim().trim_end_matches('/')
    }

    fn wait(&self, items: usize) -> Duration {
        let ms = self.config.timeout_ms.saturating_add(MS_PER_ITEM * items as u64);
        Duration::from_millis(ms.min(MAX_WAIT_MS))
    }

    /// The request, or `None` when the service would refuse its size.
    fn body(&self, items: &[&str], ctx: &CallContext) -> Option<Vec<u8>> {
        if items.len() > MAX_ITEMS {
            return None;
        }
        let mut redactor = self.config.redact.then(Redactor::default);
        let mut bytes = 0;
        let mut lines = Vec::with_capacity(items.len());
        for item in items {
            let line = fit(match (strip_escapes(item), &mut redactor) {
                (line, None) => line,
                (Cow::Borrowed(line), Some(redactor)) => redactor.line(line),
                (Cow::Owned(line), Some(redactor)) => Cow::Owned(redactor.line(&line).into_owned()),
            });
            bytes += line.len();
            if bytes > MAX_BODY_BYTES {
                return None;
            }
            lines.push(line);
        }
        // Redact before cutting: half a credential is no longer recognized.
        let clean = |text| clean(text, self.config.redact);
        let source = clean(&ctx.source);
        let command = ctx.commands.last().map_or("", String::as_str);
        let intent = compose(&clean(&ctx.intent), &clean(&ctx.said), &clean(&ctx.task), &source, &clean(command));
        let request = Request {
            items: lines,
            state: State { intent: &intent },
            source: &source,
            questions: Questions { line: Question { probe: PROBE } },
            thinking: "max",
        };
        serde_json::to_vec(&request).ok().filter(|body| body.len() <= MAX_BODY_BYTES)
    }

    fn ask(&self, body: Vec<u8>, items: usize, limit: Duration) -> Result<Vec<f64>, Failure> {
        let base = self.base();
        let path = self.config.api.spotlight_path();
        let (agent, address) = (agent(base), format!("{base}{path}"));
        let token = self.config.token.trim().to_owned();
        within(limit, move || rank(agent, &address, &token, &body, items, limit))
    }

    /// Identifies address and token, so that a corrected setting does not wait for the old one's breaker.
    fn service(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (self.base(), self.config.token.trim()).hash(&mut hasher);
        hasher.finish()
    }

    fn record(&self) -> Record {
        Record::parse(&fs::read_to_string(&self.breaker).unwrap_or_default(), self.service())
    }

    /// Whether a request may go out. Once an open breaker's time is over this lets one caller through and holds the
    /// others back for as long as that request can take.
    fn admit(&self, limit: Duration) -> bool {
        if self.record().failures < FAILURES_TO_OPEN {
            return true;
        }
        self.update(|record| {
            let now = now_ms();
            if record.failures < FAILURES_TO_OPEN {
                return true;
            }
            if now < record.until {
                return false;
            }
            record.until = now + limit.as_millis() as u64;
            true
        })
    }

    fn settle(&self, failure: Option<&Failure>) {
        if failure.is_none() && self.record().failures == 0 {
            return;
        }
        self.update(|record| match failure {
            None => (record.failures, record.until) = (0, 0),
            // About this request only: a probe's turn goes to the next request.
            Some(Failure::Status(400)) => record.until = 0,
            Some(Failure::Status(401 | 403)) => {
                (record.failures, record.until) = (FAILURES_TO_OPEN, now_ms() + OPEN_REFUSED_MS);
            }
            Some(_) => {
                record.failures = (record.failures + 1).min(FAILURES_TO_OPEN);
                if record.failures == FAILURES_TO_OPEN {
                    record.until = record.until.max(now_ms() + OPEN_MS);
                }
            }
        });
    }

    /// Changes the shared record under a file lock. Without a usable file the change is lost, and the breaker closed.
    fn update<T>(&self, change: impl FnOnce(&mut Record) -> T) -> T {
        let mut file = self.open_breaker();
        let mut text = String::new();
        if let Some(file) = &mut file {
            let _ = file.read_to_string(&mut text);
        }
        let mut record = Record::parse(&text, self.service());
        let before = record;
        let result = change(&mut record);
        if let Some(file) = &mut file
            && record != before
        {
            let line = record.line();
            // One write of a fixed length, so readers without the lock never see a part.
            let _ = file
                .seek(SeekFrom::Start(0))
                .and_then(|_| file.write_all(line.as_bytes()))
                .and_then(|()| file.set_len(line.len() as u64));
        }
        result
    }

    fn open_breaker(&self) -> Option<File> {
        if let Some(folder) = self.breaker.parent() {
            let _ = config::private_dir(folder);
        }
        let mut options = OpenOptions::new();
        let file = options.read(true).write(true).create(true).truncate(false).mode(0o600).open(&self.breaker).ok()?;
        if file.metadata().is_ok_and(|data| data.permissions().mode() & 0o077 != 0) {
            let _ = file.set_permissions(Permissions::from_mode(0o600));
        }
        // Holders need microseconds. Go on without the lock when one was suspended.
        for _ in 0..20 {
            if file.try_lock().is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        Some(file)
    }
}

impl Scorer for Edge17 {
    /// True without a configured address or while the breaker is open.
    fn score_free(&self) -> bool {
        let base = self.base();
        base.is_empty() || address_error(base).is_some() || self.record().until > now_ms()
    }

    fn pins(&self) -> usize {
        self.config.pin_top
    }

    fn score(&self, items: &[&str], ctx: &CallContext) -> Option<Vec<f64>> {
        let left = self.left.get();
        if left < MIN_WAIT || self.score_free() {
            return None;
        }
        if items.is_empty() {
            return Some(Vec::new());
        }
        let started = Instant::now();
        let full = self.wait(items.len());
        let limit = full.min(left);
        let body = self.body(items, ctx)?;
        if !self.admit(limit) {
            return None;
        }
        let answer = self.ask(body, items.len(), limit.saturating_sub(started.elapsed()));
        // Being late for a shortened wait says nothing about the service.
        if (limit == full && items.len() <= TELLING_ITEMS) || !matches!(answer, Err(Failure::Late)) {
            self.settle(answer.as_ref().err());
        }
        self.left.set(left.saturating_sub(started.elapsed()));

        let mut usage = self.usage.get();
        usage.requests += 1;
        usage.failures += u32::from(answer.is_err());
        usage.items += items.len() as u32;
        usage.ms += started.elapsed().as_millis() as u64;
        self.usage.set(usage);
        answer.ok()
    }
}

#[derive(Serialize)]
struct Request<'a> {
    items: Vec<Cow<'a, str>>,
    state: State<'a>,
    source: &'a str,
    questions: Questions,
    thinking: &'static str,
}

#[derive(Serialize)]
struct State<'a> {
    intent: &'a str,
}

#[derive(Serialize)]
struct Questions {
    line: Question,
}

#[derive(Serialize)]
struct Question {
    probe: &'static str,
}

#[derive(Deserialize)]
struct Reply {
    answers: Answers,
}

#[derive(Deserialize)]
struct Answers {
    line: Answer,
}

#[derive(Deserialize)]
struct Answer {
    scores: Vec<f64>,
}

/// Why a request gave no scores.
#[derive(Debug)]
enum Failure {
    Status(u16),
    Late,
    Transport(String),
    Malformed(&'static str),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Status(status @ (401 | 403)) => write!(f, "HTTP {status}: the token is missing or wrong"),
            Failure::Status(status) => write!(f, "HTTP {status}"),
            Failure::Late => f.write_str("no answer in time"),
            Failure::Transport(error) => f.write_str(error),
            Failure::Malformed(what) => write!(f, "unexpected answer: {what}"),
        }
    }
}

impl std::error::Error for Failure {}

impl From<ureq::Error> for Failure {
    fn from(error: ureq::Error) -> Failure {
        match error {
            ureq::Error::Timeout(_) => Failure::Late,
            error => Failure::Transport(error.to_string()),
        }
    }
}

/// The process's connections. Plain HTTP only goes to this machine or network, never through a proxy.
pub(crate) fn agent(base: &str) -> &'static Agent {
    static DIRECT: LazyLock<Agent> = LazyLock::new(|| client(false));
    static PROXIED: LazyLock<Agent> = LazyLock::new(|| client(true));
    let plain = base.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"));
    if plain { &DIRECT } else { &PROXIED }
}

fn client(proxied: bool) -> Agent {
    let mut builder =
        Agent::config_builder().http_status_as_error(false).max_redirects(0).max_redirects_will_error(false);
    if !proxied {
        builder = builder.proxy(None);
    }
    builder.build().new_agent()
}

/// Runs `work` on its own thread: name lookup and slow uploads can outlast ureq's own timeouts.
fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    let (done, answer) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("edge17".into())
        .spawn(move || {
            let _ = done.send(work());
        })
        .map_err(|error| Failure::Transport(error.to_string()))?;
    answer.recv_timeout(limit).unwrap_or(Err(Failure::Late))
}

fn health(agent: &Agent, address: &str, limit: Duration) -> Result<(), Failure> {
    let response = agent.get(address).config().timeout_global(Some(limit)).build().call()?;
    match response.status().as_u16() {
        200 => Ok(()),
        status => Err(Failure::Status(status)),
    }
}

fn rank(
    agent: &Agent,
    address: &str,
    token: &str,
    body: &[u8],
    items: usize,
    limit: Duration,
) -> Result<Vec<f64>, Failure> {
    // The service ranks what is due first, and refuses at once what it could only finish late.
    let mut request = agent
        .post(address)
        .config()
        .timeout_global(Some(limit))
        .build()
        .header("Content-Type", "application/json")
        .header("X-Timeout-Ms", limit.as_millis().to_string());
    if !token.is_empty() {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.send(body)?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(Failure::Status(status));
    }
    let bytes = response.body_mut().with_config().limit(MAX_REPLY_BYTES).read_to_vec()?;
    let reply: Reply = serde_json::from_slice(&bytes).map_err(|_| Failure::Malformed("no list of scores"))?;
    let scores = reply.answers.line.scores;
    if scores.len() != items {
        return Err(Failure::Malformed("wrong number of scores"));
    }
    if !scores.iter().all(|score| score.is_finite()) {
        return Err(Failure::Malformed("a score is not finite"));
    }
    Ok(scores)
}

/// Why this service address must not be used, or `None`. Never repeats a credential from it. Plain HTTP would carry
/// source code and the token across a public network readable by anyone.
pub fn address_error(base: &str) -> Option<String> {
    // Anywhere, since an unescaped `/` or `#` in a password ends the host part early.
    if base.contains('@') {
        return Some("the service address must not contain a user name or password; set the token instead".into());
    }
    if base.contains(['?', '#']) {
        return Some("the service address must not contain a query or fragment".into());
    }
    let uri = base.parse::<Uri>().ok();
    let host = uri.as_ref().and_then(Uri::host).filter(|host| !host.is_empty());
    match (uri.as_ref().and_then(Uri::scheme_str), host) {
        (Some("https"), Some(_)) => None,
        (Some("http"), Some(host)) if is_local(host) => None,
        (Some("http"), Some(host)) => Some(format!(
            "refusing plain http to {host}: source code and the token would be sent unencrypted. Use https, or the \
             IP address of a host on this machine or private network"
        )),
        _ => Some("the service address must start with https:// or http:// and name a host".into()),
    }
}

/// Loopback, link-local or private. A name other than `localhost` can resolve to anything, so it does not count.
fn is_local(host: &str) -> bool {
    let v4 = |ip: Ipv4Addr| ip.is_loopback() || ip.is_private() || ip.is_link_local();
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => v4(ip),
        Ok(IpAddr::V6(ip)) => match ip.to_ipv4_mapped() {
            Some(ip) => v4(ip),
            None => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        },
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    }
}

/// The breaker file: service, failures in a row, and the time in Unix milliseconds until which it is open.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Record {
    service: u64,
    failures: u32,
    until: u64,
}

impl Record {
    /// Text that is not a record, is about another service or lies too far ahead gives a closed breaker.
    fn parse(text: &str, service: u64) -> Record {
        let mut fields = text.split_ascii_whitespace();
        let mut read = || {
            Some(Record {
                service: u64::from_str_radix(fields.next()?, 16).ok()?,
                failures: fields.next()?.parse().ok()?,
                until: fields.next()?.parse().ok()?,
            })
        };
        read()
            .filter(|r| r.service == service && r.failures <= FAILURES_TO_OPEN && r.until <= now_ms() + OPEN_REFUSED_MS)
            .unwrap_or(Record { service, failures: 0, until: 0 })
    }

    fn line(&self) -> String {
        format!("{:016x} {} {:016}\n", self.service, self.failures, self.until)
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

/// A context field as it may leave the machine.
fn clean(text: &str, redact: bool) -> Cow<'_, str> {
    if !redact {
        return strip_escapes(text);
    }
    match strip_escapes(whole_words(text)) {
        Cow::Borrowed(text) => redact_text(text),
        Cow::Owned(text) => Cow::Owned(redact_text(&text).into_owned()),
    }
}

/// Drops the last word of a text cut at the field limit: half a credential is not recognized.
fn whole_words(text: &str) -> &str {
    // A cut inside a surrogate pair is one unit short.
    if len16(text) + 1 < CONTEXT_FIELD_CHARS {
        return text;
    }
    let end = text.char_indices().rev().find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '\''));
    end.map_or("", |(at, c)| &text[..at + c.len_utf8()])
}

/// Makes one line acceptable to the service.
fn fit(mut line: Cow<str>) -> Cow<str> {
    if line.len() > MAX_ITEM_CHARS
        && let Some((end, _)) = line.char_indices().nth(MAX_ITEM_CHARS)
    {
        match &mut line {
            Cow::Borrowed(text) => *text = &text[..end],
            Cow::Owned(text) => text.truncate(end),
        }
    }
    if line.contains(['\r', '\n']) {
        line = Cow::Owned(line.replace(['\r', '\n'], " "));
    }
    line
}

/// The score-free coin.
pub struct ScoreFree;

impl Scorer for ScoreFree {
    fn score_free(&self) -> bool {
        true
    }

    fn score(&self, _: &[&str], _: &CallContext) -> Option<Vec<f64>> {
        None
    }
}

/// The text edge17 ranks lines against. The service reads only `intent`, `task` and `source`, first one set wins, so a
/// host without an intent field gets one made of what the agent just said and what it ran.
pub fn query_intent(ctx: &CallContext) -> String {
    compose(&ctx.intent, &ctx.said, &ctx.task, &ctx.source, ctx.commands.last().map_or("", String::as_str))
}

fn compose(intent: &str, said: &str, task: &str, source: &str, command: &str) -> String {
    let (intent, said, task) = (intent.trim(), said.trim(), task.trim());
    if !intent.is_empty() {
        return head(intent, INTENT_CHARS).to_owned();
    }
    let source = if source.trim().is_empty() { command.trim() } else { source.trim() };
    let lead =
        if said.is_empty() { head(task, INTENT_PART_CHARS) } else { tail(last_sentence(said), INTENT_PART_CHARS) };
    match (lead.trim(), source) {
        ("", source) => head(source, INTENT_CHARS).to_owned(),
        (lead, "") => lead.to_owned(),
        (lead, source) => format!("{lead}\n{}", head(source, INTENT_PART_CHARS)),
    }
}

/// The last sentence with a letter or digit in it, looking at the last such line only.
fn last_sentence(said: &str) -> &str {
    let worded = |text: &&str| text.contains(char::is_alphanumeric);
    let Some(line) = said.lines().map(str::trim).rfind(worded) else { return said };
    let mut start = 0;
    let mut last = line;
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let end = at + c.len_utf8();
        let ends = match c {
            '。' | '！' | '？' => true,
            // A small letter after the blank means an abbreviation such as "e.g.".
            '.' | '!' | '?' => {
                let rest = &line[end..];
                rest.is_empty() || (rest.starts_with(' ') && !rest.trim_start().starts_with(char::is_lowercase))
            }
            _ => false,
        };
        if ends || chars.peek().is_none() {
            let sentence = line[start..end].trim();
            if worded(&sentence) {
                last = sentence;
            }
            start = end;
        }
    }
    last
}

fn head(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or(text, |(end, _)| &text[..end])
}

fn tail(text: &str, chars: usize) -> &str {
    text.char_indices().rev().nth(chars - 1).map_or(text, |(start, _)| &text[start..])
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::thread::JoinHandle;

    use super::*;
    use crate::redact::tests::SECRETS;

    /// One scripted answer: status and body, or silence until the client hangs up.
    type Script = Vec<Option<(u16, String)>>;

    struct Stub {
        url: String,
        /// Request heads and bodies, and the number of connections.
        served: JoinHandle<(Vec<(String, String)>, usize)>,
    }

    fn request(reader: &mut BufReader<TcpStream>) -> Option<(String, String)> {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if reader.read_line(&mut head).ok()? == 0 {
                return None;
            }
        }
        let length = head
            .lines()
            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        Some((head, String::from_utf8(body).ok()?))
    }

    /// Answers the script in order over kept-alive connections, then closes.
    fn stub(script: Script) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = thread::spawn(move || {
            let mut script = script.into_iter().peekable();
            let (mut seen, mut connections) = (Vec::new(), 0);
            while script.peek().is_some() {
                let (stream, _) = listener.accept().unwrap();
                connections += 1;
                let mut reader = BufReader::new(stream);
                while script.peek().is_some() {
                    let Some(got) = request(&mut reader) else { break };
                    seen.push(got);
                    let Some((status, body)) = script.next().unwrap() else {
                        let _ = reader.read(&mut [0]);
                        break;
                    };
                    let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    reader.get_mut().write_all(answer.as_bytes()).unwrap();
                }
            }
            (seen, connections)
        });
        Stub { url, served }
    }

    fn scores(list: &str) -> Option<(u16, String)> {
        Some((200, format!(r#"{{"model":"ztk","answers":{{"line":{{"scores":{list}}}}}}}"#)))
    }

    fn status(status: u16) -> Option<(u16, String)> {
        Some((status, r#"{"error":"x"}"#.into()))
    }

    fn client_of(url: &str, home: &tempfile::TempDir) -> Edge17 {
        let config = Config { url: url.into(), token: "t0ken".into(), timeout_ms: 2_000, ..Config::default() };
        Edge17 { breaker: home.path().join("breaker"), ..Edge17::new(&config) }
    }

    fn rewind(edge: &Edge17) {
        edge.update(|record| record.until = now_ms() - 1);
    }

    #[test]
    fn sends_one_request_per_call_over_one_connection() {
        let home = tempfile::tempdir().unwrap();
        let stub = stub(vec![scores("[0.5, 1]"), scores("[1, 0]")]);
        let edge = client_of(&stub.url, &home);
        let ctx = CallContext { intent: "find b".into(), source: "cat x".into(), ..CallContext::default() };
        let long = "é".repeat(MAX_ITEM_CHARS + 5);
        assert_eq!(edge.score(&["a\rb", &long], &ctx), Some(vec![0.5, 1.0]));
        assert_eq!(edge.score(&["a", "b"], &ctx), Some(vec![1.0, 0.0]));
        assert_eq!((edge.usage.get().requests, edge.usage.get().failures, edge.usage.get().items), (2, 0, 4));

        let (seen, connections) = stub.served.join().unwrap();
        assert_eq!(connections, 1);
        let (head, body) = &seen[0];
        assert!(head.starts_with("POST /v1/spotlight HTTP/1.1\r\n"), "{head}");
        assert!(head.to_ascii_lowercase().contains("authorization: bearer t0ken\r\n"), "{head}");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["items"][0], "a b");
        assert_eq!(body["items"][1].as_str().unwrap().chars().count(), MAX_ITEM_CHARS);
        assert_eq!(body["state"]["intent"], "find b");
        assert_eq!(body["source"], "cat x");
        assert_eq!(body["thinking"], "max");
        assert_eq!(body["questions"]["line"]["probe"], "To get {intent}, the key line is: `");
    }

    #[test]
    fn unusable_answers_are_none() {
        let home = tempfile::tempdir().unwrap();
        for answer in [scores("[1]"), scores("[1, NaN]"), scores("[1, 1e999]"), scores("[1, null]"), status(302)] {
            let stub = stub(vec![answer.clone()]);
            let edge = client_of(&stub.url, &home);
            assert_eq!(edge.score(&["a", "b"], &CallContext::default()), None, "{answer:?}");
            assert_eq!(edge.usage.get().failures, 1);
            stub.served.join().unwrap();
        }
    }

    #[test]
    fn a_silent_service_costs_the_deadline_only() {
        let home = tempfile::tempdir().unwrap();
        let stub = stub(vec![None]);
        let mut edge = client_of(&stub.url, &home);
        edge.config.timeout_ms = 50;
        let started = Instant::now();
        assert_eq!(edge.score(&["a"], &CallContext::default()), None);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(50) && took < Duration::from_secs(1), "{took:?}");
        stub.served.join().unwrap();
    }

    #[test]
    fn requests_of_one_instance_share_a_budget() {
        let home = tempfile::tempdir().unwrap();
        let stub = stub(vec![scores("[1]"), None]);
        let edge = client_of(&stub.url, &home);
        let ctx = CallContext::default();
        edge.left.set(Duration::from_millis(280));
        assert_eq!(edge.score(&["a"], &ctx), Some(vec![1.0]));
        let left = edge.left.get();
        assert!(left < Duration::from_millis(280));

        // The configured wait is 2 s, but only the rest of the budget is spent.
        edge.left.set(Duration::from_millis(210));
        let started = Instant::now();
        assert_eq!(edge.score(&["a"], &ctx), None);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(edge.record().failures, 0);

        assert!(edge.left.get() < MIN_WAIT);
        assert_eq!(edge.score(&["a"], &ctx), None);
        assert_eq!(edge.usage.get().requests, 2);
        stub.served.join().unwrap();
    }

    #[test]
    fn the_wait_grows_with_the_lines_up_to_a_limit() {
        let home = tempfile::tempdir().unwrap();
        let edge = client_of("http://127.0.0.1:1", &home);
        assert_eq!(edge.wait(500), Duration::from_millis(4_000));
        assert_eq!(edge.wait(MAX_ITEMS), Duration::from_millis(15_000));
        assert_eq!(edge.score(&vec!["a"; MAX_ITEMS + 1], &CallContext::default()), None);
        assert_eq!(edge.usage.get(), Usage::default());
    }

    #[test]
    fn a_refused_token_opens_the_breaker_for_that_token() {
        let home = tempfile::tempdir().unwrap();
        let stub = stub(vec![status(401)]);
        let mut edge = client_of(&stub.url, &home);
        assert_eq!(edge.score(&["a"], &CallContext::default()), None);
        assert!(edge.score_free());
        assert!(edge.record().until > now_ms() + OPEN_MS);
        assert_eq!(edge.score(&["a"], &CallContext::default()), None);
        assert_eq!(edge.usage.get().requests, 1);
        edge.config.token = "corrected".into();
        assert!(!edge.score_free());
        stub.served.join().unwrap();
    }

    #[test]
    fn three_failures_open_the_breaker_and_one_request_probes() {
        let home = tempfile::tempdir().unwrap();
        let script = vec![status(500), status(400), status(503), status(500), status(500), scores("[1]")];
        let stub = stub(script);
        let edge = client_of(&stub.url, &home);
        let other = client_of(&stub.url, &home);
        let ctx = CallContext::default();
        for _ in 0..3 {
            assert_eq!(edge.score(&["a"], &ctx), None);
            assert!(!edge.score_free());
        }
        assert_eq!(edge.score(&["a"], &ctx), None);
        assert!(edge.score_free() && other.score_free());

        // A failed probe opens it again at once.
        rewind(&edge);
        assert!(!edge.score_free());
        assert_eq!(edge.score(&["a"], &ctx), None);
        assert!(edge.score_free());

        // While one process probes, the others hold back.
        rewind(&edge);
        assert!(edge.admit(Duration::from_secs(1)));
        assert!(!other.admit(Duration::from_secs(1)) && other.score_free());

        rewind(&edge);
        assert_eq!(edge.score(&["a"], &ctx), Some(vec![1.0]));
        assert!(!other.score_free());
        assert_eq!(edge.record().failures, 0);
        stub.served.join().unwrap();
    }

    #[test]
    fn a_damaged_breaker_file_is_closed() {
        let home = tempfile::tempdir().unwrap();
        let edge = client_of("http://127.0.0.1:1", &home);
        let far = Record { service: edge.service(), failures: 3, until: now_ms() + 10 * OPEN_REFUSED_MS };
        for text in ["", "\0\0\0", "zz 3 99999999999999", "{\"failures\":3}", &far.line()] {
            fs::write(&edge.breaker, text).unwrap();
            assert!(!edge.score_free(), "{text:?}");
        }
        fs::write(&edge.breaker, [0xff_u8, 0xfe]).unwrap();
        assert!(!edge.score_free() && edge.admit(Duration::from_secs(1)));
    }

    #[test]
    fn the_breaker_file_is_private() {
        let home = tempfile::tempdir().unwrap();
        let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let mut edge = client_of("http://127.0.0.1:1", &home);
        edge.breaker = home.path().join("ztk/breaker");
        edge.settle(Some(&Failure::Late));
        assert_eq!((mode(&home.path().join("ztk")), mode(&edge.breaker)), (0o700, 0o600));
        fs::set_permissions(&edge.breaker, Permissions::from_mode(0o644)).unwrap();
        edge.settle(Some(&Failure::Late));
        assert_eq!(mode(&edge.breaker), 0o600);
    }

    #[test]
    fn sends_lines_without_colours_and_table_credentials() {
        let home = tempfile::tempdir().unwrap();
        let edge = client_of("http://127.0.0.1:1", &home);
        let items =
            ["\x1b[34mpassword\x1b[0m: hunter2", "(1 rows) user|password", "bob|swordfish", "\x1b[1mbold\x1b[0m"];
        let body = |edge: &Edge17| -> serde_json::Value {
            serde_json::from_slice(&edge.body(&items, &CallContext::default()).unwrap()).unwrap()
        };
        let sent = serde_json::json!(["password: ***", "(1 rows) user|password", "bob|***", "bold"]);
        assert_eq!(body(&edge)["items"], sent);
        let open = Edge17 { config: Config { redact: false, ..edge.config.clone() }, ..edge };
        assert_eq!(body(&open)["items"][0], "password: hunter2");
    }

    #[test]
    fn a_field_cut_at_its_limit_loses_its_last_word() {
        let home = tempfile::tempdir().unwrap();
        let edge = client_of("http://127.0.0.1:1", &home);
        let half = " postgres://app:s3cr3t-pw";
        let cut = "x".repeat(CONTEXT_FIELD_CHARS - half.len()) + half;
        for ctx in [
            CallContext { source: cut.clone(), ..CallContext::default() },
            CallContext { intent: cut.clone(), ..CallContext::default() },
            CallContext { task: cut.clone(), ..CallContext::default() },
            CallContext { commands: vec![cut.clone()], ..CallContext::default() },
        ] {
            let body = String::from_utf8(edge.body(&["a"], &ctx).unwrap()).unwrap();
            assert!(body.contains("xxx") && !body.contains("s3cr3t"), "{body}");
        }
        assert_eq!(whole_words(&cut[1..cut.len() - 1]), &cut[1..cut.len() - 1]);
        assert_eq!(whole_words(&"x".repeat(CONTEXT_FIELD_CHARS)), "");
    }

    #[test]
    fn plain_http_stays_on_the_private_network() {
        let home = tempfile::tempdir().unwrap();
        for url in
            ["http://127.0.0.1:9000", "http://localhost:1/", "http://192.168.1.4", "http://[::1]:9", "https://a.b/c"]
        {
            assert_eq!(address_error(url), None, "{url}");
            assert!(!client_of(url, &home).score_free(), "{url}");
        }
        for url in
            ["http://8.8.8.8", "http://example.com", "http://10.evil.com", "127.0.0.1:9000", "ftp://127.0.0.1", "x"]
        {
            let edge = client_of(url, &home);
            assert!(edge.score_free(), "{url}");
            assert_eq!(edge.score(&["a"], &CallContext::default()), None);
            assert_eq!(edge.usage.get().requests, 0);
        }
        for url in [
            "https://bob:s3cret@rank.test",
            "http://bob:s3/cret@127.0.0.1",
            "bob:s3cret@rank.test",
            "https://rank.test?token=s3cret",
        ] {
            let edge = client_of(url, &home);
            assert!(edge.score_free(), "{url}");
            let error = format!("{:#}", edge.check().unwrap_err());
            assert!(error.contains("must not contain") && !error.contains("s3") && !error.contains("bob"), "{error}");
        }
        let error = client_of("http://example.com", &home).check().unwrap_err().to_string();
        assert!(error.contains("plain http to example.com"), "{error}");
        assert!(client_of("", &home).score_free());
    }

    #[test]
    fn qwld_cloud_uses_its_gateway_paths() {
        let home = tempfile::tempdir().unwrap();
        let stub = stub(vec![Some((200, r#"{"status":"ok"}"#.into())), scores("[1, 0.5]")]);
        let config = Config {
            url: stub.url.clone(),
            token: "qk_test".into(),
            api: crate::config::Api::QwldCloud,
            timeout_ms: 2_000,
            ..Config::default()
        };
        let edge = Edge17 { breaker: home.path().join("breaker"), ..Edge17::new(&config) };
        edge.check().unwrap();
        let (seen, _) = stub.served.join().unwrap();
        assert!(seen[0].0.starts_with("GET /api/health HTTP/1.1\r\n"), "{}", seen[0].0);
        assert!(seen[1].0.starts_with("POST /v1/rosehip/spotlight HTTP/1.1\r\n"), "{}", seen[1].0);
        assert!(seen[1].0.to_ascii_lowercase().contains("authorization: bearer qk_test\r\n"), "{}", seen[1].0);
    }

    #[test]
    fn check_names_the_failing_request() {
        let home = tempfile::tempdir().unwrap();
        let ok = Some((200, r#"{"status":"ok"}"#.to_owned()));
        let sick = stub(vec![status(503)]);
        let error = format!("{:#}", client_of(&sick.url, &home).check().unwrap_err());
        assert!(error.contains("/health") && error.contains("503"), "{error}");
        let locked = stub(vec![ok.clone(), status(401)]);
        let error = format!("{:#}", client_of(&locked.url, &home).check().unwrap_err());
        assert!(error.contains("/v1/spotlight") && error.contains("token"), "{error}");
        let well = stub(vec![ok, scores("[1, 0.5]")]);
        client_of(&well.url, &home).check().unwrap();
        for stub in [sick, locked, well] {
            stub.served.join().unwrap();
        }
    }

    #[test]
    fn no_credential_leaves_in_a_request() {
        let home = tempfile::tempdir().unwrap();
        let lines: Vec<&str> = SECRETS.iter().map(|(line, _)| *line).collect();
        let list = serde_json::to_string(&vec![1; lines.len()]).unwrap();
        let mut script = vec![scores(&list)];
        script.extend(lines.iter().flat_map(|_| [scores("[1]"), scores("[1]"), scores("[1]")]));
        let stub = stub(script);
        let edge = client_of(&stub.url, &home);
        edge.score(&lines, &CallContext::default()).unwrap();
        for line in &lines {
            let text = (*line).to_owned();
            let source = CallContext { source: text.clone(), ..CallContext::default() };
            let intent = CallContext { intent: text.clone(), ..CallContext::default() };
            let said = CallContext { said: text, ..CallContext::default() };
            for ctx in [source, intent, said] {
                edge.score(&["a"], &ctx).unwrap();
            }
        }
        for (_, body) in stub.served.join().unwrap().0 {
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            let mut sent: Vec<&str> = body["items"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
            sent.extend([body["source"].as_str().unwrap(), body["state"]["intent"].as_str().unwrap()]);
            for (_, secret) in SECRETS {
                assert!(!sent.iter().any(|text| text.contains(secret)), "{secret} in {sent:?}");
            }
        }
    }

    #[test]
    fn the_query_prefers_the_intent_then_the_last_words() {
        let ctx = |intent: &str, said: &str, task: &str, source: &str| {
            query_intent(&CallContext {
                intent: intent.into(),
                said: said.into(),
                task: task.into(),
                source: source.into(),
                commands: vec!["ls".into()],
            })
        };
        assert_eq!(ctx("find x", "Said.", "task", "cat y"), "find x");
        assert_eq!(
            ctx("", "I fixed a.rs. Now run the tests, e.g. unit ones:", "t", "cargo test"),
            "Now run the tests, e.g. unit ones:\ncargo test"
        );
        assert_eq!(ctx("", "First line.\nCheck the config\n```\n", "t", "cat c"), "Check the config\ncat c");
        assert_eq!(ctx("", "已修复。接下来运行测试。", "t", "just test"), "接下来运行测试。\njust test");
        assert_eq!(ctx(" ", "", "Fix the login bug", "rg login"), "Fix the login bug\nrg login");
        assert_eq!(ctx("", "", "", "rg login"), "rg login");
        assert_eq!(ctx("", "...", "", ""), "...\nls");
        assert_eq!(ctx("", "", "", ""), "ls");
        assert_eq!(query_intent(&CallContext::default()), "");

        assert_eq!(ctx(&"é".repeat(3_000), "", "", "").chars().count(), 2_000);
        let both = ctx("", &"a".repeat(900), "", &"b".repeat(900));
        assert_eq!(both, format!("{}\n{}", "a".repeat(300), "b".repeat(300)));
    }
}
