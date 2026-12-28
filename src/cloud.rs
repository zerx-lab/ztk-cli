//! Signing in to 蔷薇云 (qwld-cloud) from the command line: starts a console session, makes sure its product Rosehip,
//! which ranks lines for ztk, is activated, issues a fresh API key for this machine, and saves it as the service
//! credentials.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::Agent;

use crate::config::{Api, Config};
use crate::scorer::{address_error, agent};

/// The public 蔷薇云 site, used when no other address is given.
pub const DEFAULT_URL: &str = "https://qwld.cn";
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REPLY: u64 = 1 << 20;
const PRODUCT: &str = "rosehip";
const COOKIE: &str = "qwld_console";

/// The signed-in account, as qwld-cloud describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub email: String,
    pub name: String,
}

/// What a successful sign-in produced. The secret is kept private so it cannot be logged by accident.
pub struct LoggedIn {
    pub url: String,
    pub account: Account,
    pub key_name: String,
    pub key_prefix: String,
    token: String,
}

impl fmt::Debug for LoggedIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoggedIn")
            .field("url", &self.url)
            .field("account", &self.account)
            .field("key_name", &self.key_name)
            .field("key_prefix", &self.key_prefix)
            .field("token", &"<hidden>")
            .finish()
    }
}

impl LoggedIn {
    /// Writes the service address, API key and API kind into the config file.
    pub fn save(&self) -> anyhow::Result<Config> {
        let mut config = Config::stored()?;
        self.apply_to(&mut config);
        config.save()?;
        Ok(config)
    }

    pub(crate) fn apply_to(&self, config: &mut Config) {
        config.api = Api::QwldCloud;
        config.url = self.url.clone();
        config.token = self.token.clone();
    }
}

/// Trims and checks a qwld-cloud address. The password and API key travel over this connection.
pub fn normalize_url(url: &str) -> anyhow::Result<String> {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        bail!("a qwld-cloud address is required");
    }
    if let Some(reason) = address_error(url) {
        bail!(reason);
    }
    Ok(url.to_owned())
}

/// Signs in, activates Rosehip if needed, replaces this machine's old key and returns the new one.
pub fn login(base: &str, email: &str, password: &str, key_name: &str) -> anyhow::Result<LoggedIn> {
    let url = normalize_url(base)?;
    let email = email.trim();
    if email.is_empty() {
        bail!("the email address is required");
    }
    if password.is_empty() {
        bail!("the password is required");
    }
    let key_name = key_name.trim();
    if key_name.is_empty() {
        bail!("the key name is required");
    }
    let agent = agent(&url);

    let reply = post_json(
        agent,
        &format!("{url}/api/console/auth/login"),
        None,
        &json!({ "email": email, "password": password }),
    )?;
    let reply = expect(reply, &[200])?;
    let cookie = session_cookie(&reply.headers)
        .ok_or_else(|| anyhow!("qwld-cloud did not start a session (no {COOKIE} cookie)"))?;
    let profile: Profile = serde_json::from_str(&reply.body).context("parsing the qwld-cloud sign-in reply")?;

    // Activating an already active product is a no-op.
    let _ =
        expect(post_empty(agent, &format!("{url}/api/console/products/{PRODUCT}/activate"), Some(&cookie))?, &[200])?;

    #[derive(Deserialize)]
    struct Keys {
        items: Vec<Key>,
    }
    #[derive(Deserialize)]
    struct Key {
        id: String,
        name: String,
    }
    let keys = expect(get(agent, &format!("{url}/api/console/keys"), Some(&cookie))?, &[200])?;
    let keys: Keys = serde_json::from_str(&keys.body).context("parsing the qwld-cloud key list")?;
    for key in keys.items.iter().filter(|key| key.name == key_name) {
        let path = format!("{url}/api/console/keys/{}", encode_segment(&key.id));
        let _ = expect(delete(agent, &path, Some(&cookie))?, &[200])?;
    }

    let created = post_json(agent, &format!("{url}/api/console/keys"), Some(&cookie), &json!({ "name": key_name }))?;
    let created = expect(created, &[200, 201])?;
    #[derive(Deserialize)]
    struct Created {
        prefix: String,
        secret: String,
    }
    let created: Created = serde_json::from_str(&created.body).context("parsing the qwld-cloud key reply")?;
    if created.secret.is_empty() {
        bail!("qwld-cloud returned an empty API key");
    }

    // The key is enough; the console session is not needed on this machine.
    let _ = post_empty(agent, &format!("{url}/api/console/auth/logout"), Some(&cookie));

    Ok(LoggedIn {
        url,
        account: Account { email: profile.email, name: profile.name },
        key_name: key_name.to_owned(),
        key_prefix: created.prefix,
        token: created.secret,
    })
}

/// The name of the key this machine creates, so a new sign-in replaces the old one instead of piling up.
pub fn key_name() -> String {
    let host = hostname();
    let clean: String =
        host.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).take(48).collect();
    let clean = clean.trim_matches('.');
    if clean.is_empty() { "ztk-cli".to_owned() } else { format!("ztk-cli@{clean}") }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        })
        .unwrap_or_default()
        .trim()
        .to_owned()
}

#[derive(Deserialize)]
struct Profile {
    email: String,
    name: String,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    message: Option<String>,
    fields: Option<BTreeMap<String, String>>,
}

struct Reply {
    status: u16,
    headers: ureq::http::HeaderMap,
    body: String,
}

fn finish(reply: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> anyhow::Result<Reply> {
    let mut response = reply.context("cannot reach qwld-cloud")?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body =
        response.body_mut().with_config().limit(MAX_REPLY).read_to_string().context("reading the qwld-cloud reply")?;
    Ok(Reply { status, headers, body })
}

fn get(agent: &Agent, url: &str, cookie: Option<&str>) -> anyhow::Result<Reply> {
    let mut request = agent.get(url).config().timeout_global(Some(TIMEOUT)).build();
    if let Some(cookie) = cookie {
        request = request.header("Cookie", cookie);
    }
    finish(request.call())
}

fn delete(agent: &Agent, url: &str, cookie: Option<&str>) -> anyhow::Result<Reply> {
    let mut request = agent.delete(url).config().timeout_global(Some(TIMEOUT)).build();
    if let Some(cookie) = cookie {
        request = request.header("Cookie", cookie);
    }
    finish(request.call())
}

fn post_empty(agent: &Agent, url: &str, cookie: Option<&str>) -> anyhow::Result<Reply> {
    let mut request = agent.post(url).config().timeout_global(Some(TIMEOUT)).build();
    if let Some(cookie) = cookie {
        request = request.header("Cookie", cookie);
    }
    finish(request.send_empty())
}

fn post_json(agent: &Agent, url: &str, cookie: Option<&str>, body: &Value) -> anyhow::Result<Reply> {
    let mut request = agent.post(url).config().timeout_global(Some(TIMEOUT)).build();
    if let Some(cookie) = cookie {
        request = request.header("Cookie", cookie);
    }
    finish(request.send_json(body))
}

fn expect(reply: Reply, statuses: &[u16]) -> anyhow::Result<Reply> {
    if statuses.contains(&reply.status) {
        return Ok(reply);
    }
    Err(failure(&reply))
}

fn failure(reply: &Reply) -> anyhow::Error {
    if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(&reply.body) {
        let details: Vec<String> = envelope.error.fields.unwrap_or_default().into_values().collect();
        let message = if details.is_empty() { envelope.error.message.unwrap_or_default() } else { details.join("；") };
        if !message.is_empty() {
            return anyhow!(message);
        }
    }
    anyhow!("qwld-cloud answered HTTP {}", reply.status)
}

fn session_cookie(headers: &ureq::http::HeaderMap) -> Option<String> {
    headers.get_all("set-cookie").iter().filter_map(|value| value.to_str().ok()).find_map(|line| {
        let (name, rest) = line.split_once('=')?;
        if !name.eq_ignore_ascii_case(COOKIE) {
            return None;
        }
        let value = rest.split(';').next().unwrap_or("");
        (!value.is_empty()).then(|| format!("{COOKIE}={value}"))
    })
}

fn encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread::JoinHandle;

    use super::*;

    type Script = Vec<(u16, Vec<(&'static str, String)>, String)>;

    struct Stub {
        url: String,
        served: JoinHandle<Vec<(String, String)>>,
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

    fn stub(script: Script) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, headers, body) in script {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let got = request(&mut reader).expect("a request");
                seen.push(got);
                let mut answer =
                    format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (name, value) in headers {
                    answer.push_str(&format!("{name}: {value}\r\n"));
                }
                answer.push_str("\r\n");
                answer.push_str(&body);
                reader.get_mut().write_all(answer.as_bytes()).unwrap();
            }
            seen
        });
        Stub { url, served }
    }

    fn ok(body: &str) -> (u16, Vec<(&'static str, String)>, String) {
        (200, Vec::new(), body.to_owned())
    }

    #[test]
    fn signs_in_activates_replaces_the_machines_key_and_saves_it() {
        let stub = stub(vec![
            (
                200,
                vec![(
                    "Set-Cookie",
                    "qwld_console=sess123; Path=/api/console; HttpOnly; SameSite=Lax".into(),
                )],
                r#"{"id":"u1","email":"ada@example.com","name":"Ada","createdAt":"2026-01-01T00:00:00Z"}"#.into(),
            ),
            ok(r#"{"id":"rosehip","name":"Rosehip","tagline":"","summary":"","status":"available","activated":true}"#),
            ok(
                r#"{"items":[{"id":"k1","name":"ztk-cli@box","prefix":"qk_old","createdAt":"2026-01-01T00:00:00Z"},{"id":"k9","name":"other","prefix":"qk_other","createdAt":"2026-01-01T00:00:00Z"}],"total":2}"#,
            ),
            ok("{}"),
            (
                201,
                Vec::new(),
                r#"{"id":"k2","name":"ztk-cli@box","prefix":"qk_new","secret":"qk_new_secret","createdAt":"2026-01-01T00:00:00Z"}"#.into(),
            ),
            ok("{}"),
        ]);
        let logged = login(&stub.url, "ada@example.com", "swordfish", "ztk-cli@box").unwrap();
        assert_eq!(logged.url, stub.url);
        assert_eq!(logged.account, Account { email: "ada@example.com".into(), name: "Ada".into() });
        assert_eq!((logged.key_name.as_str(), logged.key_prefix.as_str()), ("ztk-cli@box", "qk_new"));

        let mut config = Config { token: "old".into(), ..Config::default() };
        logged.apply_to(&mut config);
        assert_eq!(config.api, Api::QwldCloud);
        assert_eq!(config.url, stub.url);
        assert_eq!(config.token, "qk_new_secret");

        let dir = tempfile::tempdir().unwrap();
        config.save_in(dir.path()).unwrap();
        assert_eq!(Config::load_file(dir.path()).unwrap(), config);

        let seen = stub.served.join().unwrap();
        assert!(seen[0].0.starts_with("POST /api/console/auth/login HTTP/1.1\r\n"), "{}", seen[0].0);
        let body: serde_json::Value = serde_json::from_str(&seen[0].1).unwrap();
        assert_eq!(body["email"], "ada@example.com");
        assert_eq!(body["password"], "swordfish");
        assert!(seen[1].0.starts_with("POST /api/console/products/rosehip/activate HTTP/1.1\r\n"), "{}", seen[1].0);
        assert!(seen[2].0.starts_with("GET /api/console/keys HTTP/1.1\r\n"), "{}", seen[2].0);
        assert!(seen[3].0.starts_with("DELETE /api/console/keys/k1 HTTP/1.1\r\n"), "{}", seen[3].0);
        assert!(seen[4].0.starts_with("POST /api/console/keys HTTP/1.1\r\n"), "{}", seen[4].0);
        let created: serde_json::Value = serde_json::from_str(&seen[4].1).unwrap();
        assert_eq!(created["name"], "ztk-cli@box");
        assert!(seen[5].0.starts_with("POST /api/console/auth/logout HTTP/1.1\r\n"), "{}", seen[5].0);
        for request in &seen[1..] {
            assert!(request.0.to_ascii_lowercase().contains("cookie: qwld_console=sess123\r\n"), "{}", request.0);
        }
    }

    #[test]
    fn reports_the_server_message_and_field_errors() {
        let refused = stub(vec![(
            401,
            Vec::new(),
            r#"{"error":{"code":"unauthorized","message":"邮箱或密码不正确","requestId":"r1"}}"#.into(),
        )]);
        let error = login(&refused.url, "ada@example.com", "wrong", "ztk-cli@box").unwrap_err();
        assert_eq!(format!("{error:#}"), "邮箱或密码不正确");

        let invalid = stub(vec![(
            400,
            Vec::new(),
            r#"{"error":{"code":"invalid_fields","message":"格式不正确","fields":{"email":"邮箱格式不正确","password":"必填"},"requestId":"r2"}}"#.into(),
        )]);
        let error = login(&invalid.url, "ada", "x", "ztk-cli@box").unwrap_err();
        assert!(format!("{error:#}").contains("邮箱格式不正确"), "{error:#}");
    }

    #[test]
    fn the_address_keeps_the_password_on_a_private_or_encrypted_connection() {
        assert_eq!(normalize_url(DEFAULT_URL).unwrap(), DEFAULT_URL);
        assert_eq!(normalize_url(" https://cloud.example/ ").unwrap(), "https://cloud.example");
        assert_eq!(normalize_url("http://127.0.0.1:8080/").unwrap(), "http://127.0.0.1:8080");
        for bad in ["", "cloud.example", "http://cloud.example", "https://bob:secret@cloud.example"] {
            assert!(normalize_url(bad).is_err(), "{bad}");
        }
    }
}
