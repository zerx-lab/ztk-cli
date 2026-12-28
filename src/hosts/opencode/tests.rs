use serde_json::{Value, json};

use super::*;

/// Distinct lines of varying length, so neither the data nor the repeated-shape rules apply.
fn log(lines: usize) -> String {
    const WORDS: [&str; 13] = [
        "linker", "resolved", "archive", "symbols", "while", "copying", "module", "headers", "into", "staging",
        "before", "signing", "bundle",
    ];
    let line = |i: usize| {
        let words: Vec<&str> = (0..4 + i * 7 % 6).map(|k| WORDS[(i * (k + 3) + k * k) % WORDS.len()]).collect();
        format!("{} step{i}", words.join(" "))
    };
    (1..=lines).map(line).collect::<Vec<_>>().join("\n")
}

fn run(home: &Path, call: &str, messages: Value, text: &str) -> Option<String> {
    let result = json!({
        "call": call, "tool": "bash", "args": { "command": "./build.sh" }, "intent": "find it", "text": text,
        "exit_code": 3,
    });
    let input = json!({ "session": "ses_1", "cwd": "/work", "messages": messages, "result": result });
    let config = Config { score_free: 1.0, ..Config::default() };
    let answer: Value = serde_json::from_str(&hook_in(home, config, &input.to_string()).unwrap()?).unwrap();
    Some(answer["text"].as_str().unwrap().to_owned())
}

#[test]
fn a_long_failure_is_cut_and_a_short_one_is_not() {
    let home = tempfile::tempdir().unwrap();
    let text = run(home.path(), "c1", json!([]), &log(500)).unwrap();
    assert!(text.starts_with("[exit code 3]\n") && text.contains("… ["), "{text}");
    assert_eq!(run(home.path(), "c2", json!([]), "ok"), None);
}

#[test]
fn lines_collapse_only_while_the_context_holds_them() {
    let text = log(60);
    let calling = |id: &str| {
        let call = json!({ "type": "toolCall", "id": id, "name": "bash", "arguments": { "command": "./build.sh" } });
        json!({ "role": "assistant", "content": [call] })
    };
    let result = json!({ "role": "toolResult", "toolCallId": "c1", "content": [{ "type": "text", "text": text }] });
    let holding = json!([calling("c1"), result, calling("c2")]);
    for (messages, collapses) in [(holding, true), (json!([calling("c2")]), false), (json!([]), false)] {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(run(home.path(), "c1", json!([calling("c1")]), &text), None);
        let second = run(home.path(), "c2", messages, &text);
        assert_eq!(second.is_some_and(|text| text.contains('↺')), collapses);
    }
}

#[test]
fn the_config_folder_follows_opencode() {
    let folder = |set: &[(&str, &str)]| {
        folder_in(Path::new("/h"), |name| set.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string()))
    };
    assert_eq!(folder(&[]), Path::new("/h/.config/opencode"));
    assert_eq!(folder(&[("XDG_CONFIG_HOME", "/x"), ("OPENCODE_CONFIG_DIR", "")]), Path::new("/x/opencode"));
    assert_eq!(folder(&[("XDG_CONFIG_HOME", "/x"), ("OPENCODE_CONFIG_DIR", "/o")]), Path::new("/o"));
}
