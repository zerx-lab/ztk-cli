use std::cell::Cell;

use super::*;

const BINARY: &str = "/opt/ztk";

/// The form Trae 3.4.45 sends.
fn event(name: &str, extra: Value) -> String {
    let mut event = json!({
        "session_id": "s1",
        "cwd": "/w",
        "hook_event_name": name,
        "workspace_roots": ["/w"],
        "agent_id": "solo_agent",
        "agent_type": "solo_agent"
    });
    event.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    event.to_string()
}

fn run_command(input: Value) -> String {
    event(
        "PreToolUse",
        json!({ "tool_use_id": "call_1", "tool_name": "RunCommand", "llm_tool_name": "Shell", "tool_input": input }),
    )
}

fn answer(home: &Path, input: &str) -> Option<Value> {
    let answer = hook_in(home, &Config::default(), Path::new(BINARY), input).unwrap()?;
    Some(serde_json::from_str::<Value>(&answer).unwrap()["hookSpecificOutput"].take())
}

#[test]
fn starting_with_an_ampersand_detaches() {
    for command in ["server &", "server & sleep 1", "(a &)", "echo 'x' & b"] {
        assert!(detaches(command), "{command}");
    }
    for command in ["a && b", "a 2>&1", "a &> log", "a |& b", "curl 'http://x/?a=1&b=2'", r"echo \&", r#"echo "\"&""#] {
        assert!(!detaches(command), "{command}");
    }
}

#[cfg(unix)]
#[test]
fn a_command_is_rewritten_and_keeps_its_other_arguments() {
    let home = tempfile::tempdir().unwrap();
    let input = json!({ "command": "cargo test", "description": "Run tests", "timeout": 60_000 });
    let answer = answer(home.path(), &run_command(input)).unwrap();
    assert_eq!(answer["hookEventName"], "PreToolUse");
    // A decision would override the user's approval settings.
    assert!(answer.get("permissionDecision").is_none());
    let new = &answer["updatedInput"];
    assert_eq!((&new["description"], &new["timeout"]), (&json!("Run tests"), &json!(60_000)));
    let id = short_id("call_1");
    assert_eq!(new["command"], piped("cargo test", "'/opt/ztk'", &id));

    let call = take_call(home.path(), &id).unwrap();
    assert_eq!((call.session.as_str(), call.command.as_str()), ("s1/solo_agent", "cargo test"));
    assert_eq!((call.cwd.as_path(), call.timeout_ms), (Path::new("/w"), 60_000));
    assert!(take_call(home.path(), &id).is_err());
}

#[cfg(unix)]
#[test]
fn a_command_the_model_wrapped_itself_is_wrapped_once() {
    let home = tempfile::tempdir().unwrap();
    let plain = "cat <<'E'\n} 2>&1 | x\nE";
    let twice = piped(&piped(plain, "~/ztk", "00000001"), "'/old/ztk'", "00000002");
    let new = answer(home.path(), &run_command(json!({ "command": twice }))).unwrap();
    assert_eq!(new["updatedInput"]["command"], piped(plain, "'/opt/ztk'", &short_id("call_1")));
    // Nothing may read the output of a background command later than its shell.
    let new = answer(home.path(), &run_command(json!({ "command": twice, "run_in_background": true }))).unwrap();
    assert_eq!(new["updatedInput"], json!({ "command": plain, "run_in_background": true }));
    // Changed by the model: left alone.
    let odd = format!("{twice}; echo done");
    assert_eq!(answer(home.path(), &run_command(json!({ "command": odd }))), None);
}

#[test]
fn the_path_of_ztk_is_short_where_a_shell_allows_it() {
    let user = Some(Path::new("/home/me"));
    assert_eq!(short_path("/home/me/.local/bin/ztk", user), "~/.local/bin/ztk");
    assert_eq!(short_path("/home/me/my apps/ztk", user), quote("/home/me/my apps/ztk"));
    assert_eq!(short_path("/home/melon/ztk", user), quote("/home/melon/ztk"));
    assert_eq!(short_path("/opt/ztk", None), quote("/opt/ztk"));
}

#[test]
fn some_commands_run_as_they_are() {
    let home = tempfile::tempdir().unwrap();
    for input in [
        json!({ "command": "sleep 9", "run_in_background": true }),
        json!({ "command": "server &" }),
        json!({ "command": "cat .env" }),
        json!({ "command": " " }),
        json!({}),
    ] {
        assert_eq!(answer(home.path(), &run_command(input.clone())), None, "{input}");
    }
    let read = json!({ "tool_use_id": "call_1", "tool_name": "Read", "tool_input": { "command": "x" } });
    assert_eq!(answer(home.path(), &event("PreToolUse", read)), None);
}

/// A stand-in for ztk that passes its input on.
#[cfg(unix)]
#[test]
fn shells_run_the_rewritten_command_with_its_status() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("it's ztk");
    fs::write(&binary, "#!/bin/sh\nexec cat\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    for shell in ["bash", "zsh"] {
        if Command::new(shell).args(["-c", "true"]).output().is_err() {
            continue;
        }
        for (command, output, status) in [
            ("echo a; echo b >&2; exit 3", "a\nb\n", 3),
            ("true", "", 0),
            ("false", "", 1),
            ("yes | head -n 1", "y\n", 0),
            ("echo a # note", "a\n", 0),
            ("cat <<'EOF'\n$x }\nEOF", "$x }\n", 0),
        ] {
            let command = piped(command, &quote(binary.to_str().unwrap()), "call_1");
            let ran = Command::new(shell).args(["-c", &command]).output().unwrap();
            let ran = (String::from_utf8(ran.stdout).unwrap(), ran.status.code());
            assert_eq!(ran, (output.to_owned(), Some(status)), "{shell}: {command}");
        }
    }
}

fn save_call(home: &Path, timeout_ms: u64) {
    let call = Call {
        session: "s1/solo_agent".into(),
        cwd: "/w".into(),
        command: "make".into(),
        description: "Build".into(),
        timeout_ms,
    };
    fs::create_dir_all(home.join(NAME)).unwrap();
    fs::write(call_path(home, "call_1").unwrap(), serde_json::to_vec(&call).unwrap()).unwrap();
}

/// What the model gets of `from`, and how many errors were reported.
fn piped_through(
    home: &Path,
    from: impl Read + Send + 'static,
    shape: impl FnOnce(Call, &str) -> anyhow::Result<Option<String>>,
) -> (Vec<u8>, usize) {
    let (mut to, errors) = (Vec::new(), Cell::new(0));
    pipe_in(home, "call_1", from, &mut to, |_| errors.set(errors.get() + 1), shape).unwrap();
    (to, errors.get())
}

#[test]
fn an_output_that_cannot_be_cut_passes_unchanged() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(piped_through(home.path(), &b"a\n"[..], |_, _| panic!("no call")), (b"a\n".to_vec(), 1));
    assert!(call_path(home.path(), "../call_1").is_none());
    save_call(home.path(), TIMEOUT_MS);
    assert_eq!(piped_through(home.path(), &b"a"[..], |_, _| bail!("x")), (b"a".to_vec(), 1));
    save_call(home.path(), TIMEOUT_MS);
    assert_eq!(piped_through(home.path(), &b"\xff"[..], |_, _| panic!("not text")), (b"\xff".to_vec(), 0));
    save_call(home.path(), TIMEOUT_MS);
    let long = vec![b'x'; MAX_BYTES + 100_000];
    let from = io::Cursor::new(long.clone());
    assert!(piped_through(home.path(), from, |_, _| panic!("too long")) == (long, 0));
    save_call(home.path(), TIMEOUT_MS);
    assert_eq!(piped_through(home.path(), &b"abc"[..], |_, _| Ok(Some("b".into()))), (b"b\n".to_vec(), 0));
}

/// Prints one line, and the next only after `pause`.
struct Slow {
    lines: Vec<&'static [u8]>,
    pause: Duration,
}

impl Read for Slow {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let Some(line) = self.lines.pop() else {
            return Ok(0);
        };
        if self.lines.is_empty() {
            thread::sleep(self.pause);
        }
        to[..line.len()].copy_from_slice(line);
        Ok(line.len())
    }
}

#[test]
fn a_slow_command_shows_its_output_before_the_timeout() {
    /// Notes when the first line arrives.
    struct Timed(Instant, Option<Duration>, Vec<u8>);
    impl Write for Timed {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.1.get_or_insert(self.0.elapsed());
            self.2.extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let home = tempfile::tempdir().unwrap();
    save_call(home.path(), 300);
    let from = Slow { lines: vec![b"two\n", b"one\n"], pause: Duration::from_millis(1_000) };
    let mut to = Timed(Instant::now(), None, Vec::new());
    pipe_in(home.path(), "call_1", from, &mut to, |_| {}, |_, _| panic!("still running")).unwrap();
    assert_eq!(to.2, b"one\ntwo\n");
    assert!(to.1.unwrap() < Duration::from_millis(900), "{:?}", to.1);
}

#[test]
fn a_long_log_is_cut_for_the_users_request() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(answer(home.path(), &event("UserPromptSubmit", json!({ "prompt": "Fix the build" }))), None);
    save_call(home.path(), TIMEOUT_MS);
    let call = take_call(home.path(), "call_1").unwrap();
    let log: String = (0..3_000).map(|n| format!("step {n}: compiled module number {n}\n")).collect();
    let config = Config { score_free: 1.0, ..Config::default() };
    let cut = shape(home.path(), config, call, &log).unwrap().unwrap();
    assert!(cut.len() < log.len() / 2, "{}", cut.len());

    let store = Store::open_in(home.path()).unwrap();
    let call = store.calls(&crate::store::Filter::default(), 1).unwrap().remove(0);
    assert_eq!(call.error, None);
    assert_eq!(call.ctx.task, "Fix the build");
}

#[test]
fn the_sandbox_opens_for_our_folder_only() {
    let dir = tempfile::tempdir().unwrap();
    let (path, home) = (permissions(dir.path()), Path::new("/home/me/.ztk"));
    let own = json!({ "resourceAuthorization": { "filesystem": { "recycleBin": { "storagePath": "/bin" } } } });
    save(&path, &own).unwrap();
    assert!(!may_write(dir.path(), home).unwrap());
    allow_writes(dir.path(), home).unwrap();
    allow_writes(dir.path(), home).unwrap();
    let list = "/resourceAuthorization/filesystem/readWrite";
    assert_eq!(load(&path).unwrap().unwrap().pointer(list), Some(&json!(["/home/me/.ztk"])));
    assert_eq!(forbid_writes(dir.path(), home).unwrap(), Some(path.clone()));
    assert_eq!(load(&path).unwrap(), Some(own));
    assert_eq!(forbid_writes(dir.path(), home).unwrap(), None);
}

#[test]
fn hooks_have_a_file_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let (home, binary) = (Path::new("/home/me/.ztk"), Path::new(BINARY));
    let path = HOOKS.install(dir.path(), home, binary).unwrap();
    assert_eq!(path, dir.path().join("hooks.json"));
    let hooks = load(&path).unwrap().unwrap();
    assert_eq!((&hooks["version"], hooks.get("permissions")), (&json!(1), None));
    assert_eq!(hooks["hooks"]["PreToolUse"][0]["matcher"], "RunCommand");
    assert_eq!(HOOKS.status(dir.path(), home, binary).unwrap(), Hook::Installed);
    HOOKS.uninstall(dir.path(), home).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
