use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::CellWidth;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::app::{App, Day, LoginField, Open, PAGE, Reply, Request, Row, Summary, View};
use super::detail::{Detail, Doc, Source};
use super::theme::{DARK, PLAIN};
use crate::store::{CallRecord, Filter, Totals, Trace};
use crate::types::{CallContext, Rank, Reason};

fn record(id: i64) -> CallRecord {
    CallRecord {
        id,
        tool: "bash".into(),
        ctx: CallContext {
            source: format!("cargo test case{id:03}"), intent: "查看失败".into(), ..Default::default()
        },
        steps: vec!["window".into()],
        in_tokens: 1_200,
        out_tokens: 300,
        plain_tokens: 1_200,
        saved_tokens: 900,
        score_ms: 42,
        score_requests: 1,
        ..Default::default()
    }
}

/// Calls `last`, `last - 1`, … 1, as the store lists them.
fn listing(last: i64) -> Reply {
    let rows = (1..=last).rev().map(|id| Row::new(&record(id), "omp", "2026-12-24 10:00:00")).collect();
    Reply::Calls { filter: Filter::default(), limit: PAGE, rows, hosts: vec!["omp".into(), "pi".into()] }
}

fn press(app: &mut App, codes: &[KeyCode]) {
    for &code in codes {
        app.update(KeyEvent::new(code, KeyModifiers::NONE));
    }
}

fn key(app: &mut App, c: char) {
    press(app, &[KeyCode::Char(c)]);
}

fn screen(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0;
            while x < width {
                let cell = &buffer[(x, y)];
                assert!(!cell.symbol().contains(char::is_control), "control character on screen");
                line.push_str(cell.symbol());
                x += cell.cell_width().max(1);
            }
            line
        })
        .collect()
}

fn has(screen: &[String], text: &str) -> bool {
    screen.iter().any(|line| line.contains(text))
}

fn read(id: i64, original: Source, kept: Vec<[usize; 2]>, lines: usize) -> Reply {
    let trace = Trace {
        original: "1.log".into(),
        shaped: "2.log".into(),
        start: 1,
        lines,
        heat: "0".repeat(lines),
        why: vec![Reason::Budget; lines],
        kept,
        rank: Some(Rank { budget: Some(8_000.0), used: Some(7_900.0), ..Default::default() }),
        ..Default::default()
    };
    let shaped = Source::Loaded(Doc::new("给模型的文本".into()));
    let record = CallRecord { trace: Some(trace), ..record(id) };
    Reply::Opened(Box::new(Detail::new(record, "omp", "2026-12-24 10:00:00", original, shaped)))
}

/// Opens a call whose original is `original` with the lines in `kept` shown.
fn opened(original: Source, kept: Vec<[usize; 2]>, lines: usize) -> App {
    let mut app = App::new(&PLAIN);
    app.apply(listing(1));
    press(&mut app, &[KeyCode::Enter]);
    assert!(app.requests.contains(&Request::Open(1)));
    app.apply(read(1, original, kept, lines));
    app
}

fn statistics(host: Option<&str>, days: u32) -> Reply {
    let totals = Totals {
        calls: 9,
        cut: 4,
        in_tokens: 12_000,
        saved_tokens: 5_000,
        fetched_tokens: 2_000,
        score_requests: 10,
        score_failures: 1,
        score_ms_p95: 480,
        ..Default::default()
    };
    Reply::Stats(Box::new(Summary {
        host: host.map(str::to_owned),
        days,
        tools: vec![("bash".into(), totals.clone()), ("read".into(), totals.clone())],
        totals,
        daily: (1..=30).map(|day| Day { date: format!("2026-12-{day:02}"), saved: day * 100 }).collect(),
    }))
}

fn numbered(lines: usize) -> Source {
    Source::Loaded(Doc::new((1..=lines).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n")))
}

#[test]
fn selection_stays_on_its_call_while_calls_arrive() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(50));
    screen(&mut app, 100, 20);
    press(&mut app, &[KeyCode::PageDown, KeyCode::PageDown, KeyCode::Down]);
    let selected = app.calls.selected;
    let on_screen = app.calls.scroll.cursor - app.calls.scroll.top;
    assert_ne!(selected, Some(50));

    app.apply(listing(57));
    let after = screen(&mut app, 100, 20);
    assert_eq!(app.calls.selected, selected);
    assert_eq!(app.calls.scroll.cursor - app.calls.scroll.top, on_screen);
    assert!(has(&after, &format!("case{:03}", selected.unwrap())));

    press(&mut app, &[KeyCode::Char('g')]);
    app.apply(listing(58));
    assert_eq!(app.calls.selected, Some(57));
    assert!(has(&screen(&mut app, 100, 20), "case058"));
}

#[test]
fn text_filter_keeps_matching_calls_only() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(50));
    for c in "/CASE04".chars() {
        key(&mut app, c);
    }
    press(&mut app, &[KeyCode::Enter]);
    assert_eq!(app.calls.shown.len(), 10);
    let shown = screen(&mut app, 100, 20);
    assert!(has(&shown, "case049") && !has(&shown, "case050"));
    press(&mut app, &[KeyCode::Esc]);
    assert_eq!(app.calls.shown.len(), 50);
}

#[test]
fn reply_to_an_older_filter_is_dropped() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(3));
    key(&mut app, 'h');
    let wanted = Filter { host: Some("omp".into()), ..Default::default() };
    assert_eq!(app.requests.last(), Some(&Request::Calls { filter: wanted, limit: PAGE }));
    app.apply(listing(9));
    assert_eq!(app.calls.rows.len(), 3);
}

#[test]
fn a_filter_menu_applies_each_choice_and_escape_takes_it_back() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(3));
    let host = |app: &App| app.calls.filter.host.clone();
    key(&mut app, 'h');
    assert_eq!(host(&app).as_deref(), Some("omp"));
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "╭ 宿主") && has(&shown, "全部") && has(&shown, "pi"));
    press(&mut app, &[KeyCode::Down]);
    assert_eq!(host(&app).as_deref(), Some("pi"));
    press(&mut app, &[KeyCode::Esc]);
    assert!(app.menu.is_none() && host(&app).is_none());

    // The key alone goes through all of them and round.
    for expected in [Some("omp"), Some("pi"), None, Some("omp")] {
        key(&mut app, 'h');
        assert_eq!(host(&app).as_deref(), expected);
    }
    press(&mut app, &[KeyCode::Enter]);
    assert!(app.menu.is_none() && app.view == View::Calls);
    // Any other key closes the menu and still acts.
    key(&mut app, 't');
    key(&mut app, 'c');
    assert!(app.menu.is_none() && app.calls.filter.cut);
    assert_eq!(app.calls.filter.tool.as_deref(), Some("bash"));
    press(&mut app, &[KeyCode::Esc]);
    assert_eq!(app.calls.filter, Filter::default());
}

#[test]
fn stepping_through_calls_keeps_the_way_they_are_shown() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(3));
    press(&mut app, &[KeyCode::Enter]);
    app.apply(read(3, numbered(40), vec![[1, 5]], 40));
    key(&mut app, '[');
    assert!(app.notice.is_some());
    key(&mut app, 'f');
    key(&mut app, ']');
    assert_eq!(app.requests.last(), Some(&Request::Open(2)));
    // The call before stays on screen until the next one is read.
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "#3 bash") && has(&shown, "载入中"));
    app.apply(read(2, numbered(30), vec![[1, 5]], 30));
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "#2 bash") && has(&shown, "隐藏 25 行（6-30）"));
    key(&mut app, ']');
    app.apply(Reply::Gone(1));
    assert!(matches!(app.open, Open::Gone));
    key(&mut app, ']');
    assert!(app.notice.is_some());
}

#[test]
fn a_tool_in_the_statistics_opens_its_calls() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(3));
    key(&mut app, '3');
    app.apply(statistics(None, 30));
    key(&mut app, 'h');
    // The figures of the other host stay until the new ones are there.
    assert!(has(&screen(&mut app, 100, 30), "载入中") && has(&screen(&mut app, 100, 30), "3.0k"));
    app.apply(statistics(Some("omp"), 30));
    press(&mut app, &[KeyCode::Enter, KeyCode::Char('j'), KeyCode::Enter]);
    let wanted = Filter { host: Some("omp".into()), tool: Some("read".into()), ..Default::default() };
    assert_eq!(app.requests.last(), Some(&Request::Calls { filter: wanted, limit: PAGE }));
    assert_eq!(app.view, View::Calls);
}

#[test]
fn the_scrollbar_of_a_call_shows_where_lines_were_kept() {
    let mut app = opened(numbered(1_000), vec![[1, 10], [991, 1_000]], 1_000);
    let track: String = screen(&mut app, 80, 26).iter().filter_map(|line| line.chars().last()).collect();
    let (kept, hidden) = (track.matches('┃').count(), track.matches('│').count());
    assert!(track.trim_end().ends_with("│┃") && kept == 1 && hidden > 10, "{track}");
}

#[test]
fn every_view_draws_at_every_size() {
    let mut app = opened(numbered(200), vec![[1, 5], [21, 25]], 200);
    app.theme = &DARK;
    for (view, open) in [('1', 'h'), ('1', 't'), ('2', 'f'), ('2', 'v'), ('3', 'h'), ('3', '?')] {
        key(&mut app, view);
        app.apply(statistics(None, 30));
        key(&mut app, open);
        for width in (1..=200).step_by(13) {
            for height in (1..=40).step_by(3) {
                screen(&mut app, width, height);
            }
        }
        press(&mut app, &[KeyCode::Esc]);
    }
}

#[test]
fn detail_folds_hidden_runs_and_jumps_between_them() {
    let mut app = opened(numbered(40), vec![[1, 5], [21, 25]], 40);
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "隐藏 30/40 行，2 处") && has(&shown, "预算 8000 字符，已用 7900"));

    key(&mut app, 'n');
    assert!(has(&screen(&mut app, 80, 24), "行 6/40"));
    key(&mut app, 'n');
    assert!(has(&screen(&mut app, 80, 24), "行 26/40"));
    key(&mut app, 'n');
    assert!(app.notice.is_some());

    key(&mut app, 'f');
    let folded = screen(&mut app, 80, 24);
    assert!(has(&folded, "行 26/40"));
    assert!(has(&folded, "隐藏 15 行（6-20）") && has(&folded, "隐藏 15 行（26-40）"));
    assert!(has(&folded, "line 21") && !has(&folded, "line 6"));
    key(&mut app, 'p');
    assert!(has(&screen(&mut app, 80, 24), "行 6/40"));
    press(&mut app, &[KeyCode::Down]);
    assert!(has(&screen(&mut app, 80, 24), "行 21/40"));

    key(&mut app, 'v');
    assert!(has(&screen(&mut app, 80, 24), "给模型的文本"));
}

#[test]
fn detail_reaches_the_end_of_a_long_original() {
    let mut app = opened(numbered(5_000), vec![[1, 1]], 5_000);
    screen(&mut app, 80, 24);
    key(&mut app, 'G');
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "line 5000") && has(&shown, "行 5000/5000"));
}

#[test]
fn control_characters_never_reach_the_screen() {
    let original = Source::Loaded(Doc::new("\x1b[31mred\x07\r\n\ta\u{9b}2J\u{7f}中\n".into()));
    let mut app = opened(original, vec![[1, 3]], 3);
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "␛[31mred␇␍"));
    assert!(has(&shown, "    a\u{fffd}2J␡中"));

    let mut app = App::new(&PLAIN);
    let bad =
        CallRecord { ctx: CallContext { source: "ls\x1b]0;x\x07\n -la".into(), ..Default::default() }, ..record(1) };
    let rows = vec![Row::new(&bad, "omp", "2026-12-24 10:00:00")];
    app.apply(Reply::Calls { filter: Filter::default(), limit: PAGE, rows, hosts: Vec::new() });
    assert!(has(&screen(&mut app, 100, 24), "ls␛]0;x␇ -la"));
}

#[test]
fn every_view_fits_a_small_window() {
    let mut app = opened(numbered(40), vec![[1, 5], [21, 25]], 40);
    let detail = screen(&mut app, 60, 15);
    assert!(has(&detail, "line 1") && has(&detail, "落选"));

    key(&mut app, '1');
    let calls = screen(&mut app, 60, 15);
    assert!(has(&calls, "10:00:00") && has(&calls, "1.2k → 300") && has(&calls, "75%") && has(&calls, "cargo"));

    key(&mut app, '3');
    app.apply(statistics(None, 30));
    let stats = screen(&mut app, 60, 15);
    assert!(has(&stats, "净省 3.0k token（25.0%）") && has(&stats, "失败 10.0%") && has(&stats, "480ms"));
    assert!(has(&stats, "12-01") && has(&stats, "12-30") && has(&stats, "█") && has(&stats, "bash"));

    key(&mut app, '?');
    assert!(has(&screen(&mut app, 60, 15), "按任意键关闭"));
    screen(&mut app, 5, 2);
}

#[test]
fn empty_store_shows_how_to_install() {
    let mut app = App::new(&PLAIN);
    assert!(!has(&screen(&mut app, 60, 15), "ztk install"));
    app.apply(listing(0));
    assert!(has(&screen(&mut app, 60, 15), "ztk install"));
    press(&mut app, &[KeyCode::Enter, KeyCode::Tab, KeyCode::Down, KeyCode::Tab, KeyCode::Tab, KeyCode::Char('G')]);
    assert!(has(&screen(&mut app, 60, 15), "ztk install"));
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        key(app, c);
    }
}

#[test]
fn signing_in_collects_the_fields_and_sends_one_request() {
    let mut app = App::new(&PLAIN);
    app.configure_cloud("https://cloud.example".into(), true);
    assert!(app.login.open && app.login.field == LoginField::Email);
    let shown = screen(&mut app, 70, 20);
    assert!(has(&shown, "登录蔷薇云") && has(&shown, "服务地址") && has(&shown, "邮箱"));

    type_text(&mut app, "ada@example.com");
    press(&mut app, &[KeyCode::Tab]);
    type_text(&mut app, "swordfish");
    let shown = screen(&mut app, 70, 20);
    assert!(has(&shown, "•••••••••") && !shown.iter().any(|line| line.contains("swordfish")));

    press(&mut app, &[KeyCode::Enter]);
    assert!(app.login.busy);
    let expected = Request::Login {
        url: "https://cloud.example".into(),
        email: "ada@example.com".into(),
        password: "swordfish".into(),
    };
    assert_eq!(app.requests.last(), Some(&expected));

    type_text(&mut app, "x");
    assert_eq!(app.login.password, "swordfish");
}

#[test]
fn a_failed_sign_in_stays_open_and_a_success_closes_it() {
    let mut app = App::new(&PLAIN);
    app.apply(listing(1));
    app.configure_cloud("https://cloud.example".into(), false);
    key(&mut app, 'l');
    assert!(app.login.open && app.login.field == LoginField::Email);
    type_text(&mut app, "ada@example.com");
    press(&mut app, &[KeyCode::Tab]);
    type_text(&mut app, "bad");
    press(&mut app, &[KeyCode::Enter]);
    assert_eq!(app.requests.last().map(|request| matches!(request, Request::Login { .. })), Some(true));

    app.apply(Reply::Login(Err("邮箱或密码不正确".into())));
    assert!(app.login.open && !app.login.busy);
    assert!(has(&screen(&mut app, 70, 20), "邮箱或密码不正确"));

    press(&mut app, &[KeyCode::Esc]);
    assert!(!app.login.open && app.login.password.is_empty());
    key(&mut app, 'l');
    assert!(app.login.open && app.login.email == "ada@example.com");

    app.apply(Reply::Login(Ok("https://cloud.example".into())));
    assert!(!app.login.open && app.login.password.is_empty());
    assert!(has(&screen(&mut app, 70, 20), "已登录蔷薇云"));
}

#[test]
fn login_rejects_a_public_plain_http_address_before_sending_anything() {
    let mut app = App::new(&PLAIN);
    app.configure_cloud("http://cloud.example".into(), true);
    assert_eq!(app.login.field, LoginField::Email);
    type_text(&mut app, "ada@example.com");
    press(&mut app, &[KeyCode::Tab]);
    type_text(&mut app, "swordfish");
    let before = app.requests.len();
    press(&mut app, &[KeyCode::Enter]);
    assert_eq!(app.requests.len(), before);
    assert!(!app.login.busy);
    let error = app.login.error.as_deref().unwrap_or("");
    assert!(error.contains("refusing plain http"), "{error}");
}

#[test]
fn pruned_files_are_reported() {
    let folder = tempfile::tempdir().unwrap();
    let missing = Source::load(folder.path().join("1.log").to_str().unwrap());
    let mut app = opened(missing, vec![[1, 5]], 40);
    let shown = screen(&mut app, 80, 24);
    assert!(has(&shown, "文件已不在") && has(&shown, "隐藏 35/40 行"));
    for c in ['n', 'f', 'G', 'v'] {
        key(&mut app, c);
    }
    assert!(has(&screen(&mut app, 80, 24), "给模型的文本"));
}

#[test]
fn quits_on_q_and_on_ctrl_c_while_typing() {
    let mut app = App::new(&PLAIN);
    key(&mut app, '/');
    key(&mut app, 'q');
    assert!(!app.quit);
    app.update(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.quit);
    let mut app = App::new(&PLAIN);
    key(&mut app, 'q');
    assert!(app.quit);
}
