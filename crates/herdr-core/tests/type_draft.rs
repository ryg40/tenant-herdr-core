#![cfg(unix)] // Windows: tests/windows.rs

//! `hc type`: text with no Enter, under the conditions of `hc send`, held as a draft until a person presses
//! Enter, its program ends, or it is released.

mod common;

use common::framed::Viewer;
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// What a [`program`] prints once its terminal is raw: from then on each byte arrives as it was typed.
const READY: &str = "bytes-ready";

fn session() -> Session {
    let mut s = Session::new();
    s.env.push(("HC_QUIET_MS".into(), "600".into()));
    s.env.push(("HC_STARTED_MS".into(), "0".into()));
    s
}

/// A program that prints each byte it gets as hex, once it is [`READY`] after `before` (`script`'s `r` and `w`).
fn program(s: &Session, before: &str) -> String {
    let body = script(s, &format!("{before} stty raw -echo; printf {READY}; {BYTES}"));
    let t = run(s, &["sh", "-c", &body]);
    wait_until("the program", || text(s, &t).contains(READY));
    t
}

/// Every byte the program got so far, as hex.
fn received(s: &Session, t: &str) -> String {
    text(s, t).split_whitespace().filter(|word| *word != READY).collect::<Vec<_>>().join(" ")
}

fn refused(s: &Session, args: &[&str]) -> (i32, String) {
    let (code, err) = s.err(&[&["type"], args].concat());
    (code, err["error"]["kind"].as_str().unwrap_or_default().to_string())
}

#[test]
fn type_pastes_the_text_and_presses_no_enter() {
    let s = session();
    let t = program(&s, "printf '\\033[?2004h';");
    s.json(&["type", &t, "hi"]);
    let paste = "1b 5b 32 30 30 7e 68 69 1b 5b 32 30 31 7e";
    wait_until("the paste", || received(&s, &t) == paste);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(received(&s, &t), paste, "nothing after the paste, no Enter");
}

#[test]
fn type_checks_the_send_conditions_as_it_types_and_types_nothing_when_refused() {
    let s = session();
    let t = program(
        &s,
        "r state=blocked:kind=permission:app=pi; (w free; r state=idle:app=pi; \
         r state=idle:id=chat:app=pi:title=YWJj; w go; r state=working:app=pi) &",
    );
    wait_until("blocked", || get(&s, &t)["status"]["state"] == "blocked");
    assert_eq!(refused(&s, &[&t, "no"]), (9, "blocked".into()));
    touch(&s, "free");
    wait_until("the record", || get(&s, &t)["records"]["chat"]["title"] == "abc");
    for condition in [["--if", "working"], ["--if-app", "claude"], ["--if-record", "chat=abd"]] {
        assert_eq!(refused(&s, &[&condition[..], &[&t, "no"]].concat()), (10, "status_mismatch".into()));
    }
    // A person's key holds the type for the quiet pause: it checks the status that holds once it types.
    let mut person = Viewer::attach(&s, &t, 80, 24, json!({}));
    person.typed(b"\x1b[A");
    let mut late = s.cmd();
    late.args(["--json", "type", "--if", "idle", "--if-app", "pi", "--if-record", "chat=abc", &t, "late"]);
    let late = std::thread::spawn(move || late.output().unwrap());
    std::thread::sleep(Duration::from_millis(200));
    touch(&s, "go");
    let late = late.join().unwrap();
    let late_err: serde_json::Value = serde_json::from_slice(&late.stderr).unwrap();
    assert_eq!(
        (late.status.code(), late_err["error"]["kind"].as_str()),
        (Some(10), Some("status_mismatch")),
        "working when it came to type: {late_err}"
    );
    s.json(&["type", "--if", "working", "--if-app", "pi", "--if-record", "chat=abc", &t, "ok"]);
    wait_until("only the matching text", || received(&s, &t) == "1b 5b 41 6f 6b");
}

#[test]
fn a_typed_draft_holds_notes_and_messages_until_a_person_sends_or_releases_it() {
    let s = session();
    let config = s.root.join("config/herdr-core/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "draft_wait = 1\nnotes_quiet = 0.3\n").unwrap();
    let parent = program(&s, "r state=idle;");
    let mut person = Viewer::attach(&s, &parent, 80, 24, json!({}));
    s.json(&["type", &parent, "ab"]);
    wait_until("staged text", || received(&s, &parent) == "61 62");
    run(&s, &["--parent", &parent, "true"]); // its end is a note for the parent
    let sending = Instant::now();
    let (code, err) = s.err(&["send", &parent, "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "{err}");
    assert!(sending.elapsed() >= Duration::from_millis(900), "failed before draft_wait: {:?}", sending.elapsed());
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(received(&s, &parent), "61 62", "a note or message typed or pressed Enter past draft_wait");
    // Guessed clears (viewer ctrl+u, agent ctrl+u/ctrl+c) keep the hold.
    person.typed(b"\x15");
    wait_until("viewer ctrl+u", || received(&s, &parent) == "61 62 15");
    let (code, err) = s.err(&["send", "--no-draft-wait", &parent, "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "viewer ctrl+u kept hold: {err}");
    s.json(&["keys", &parent, "ctrl+u"]);
    s.json(&["keys", &parent, "ctrl+c"]);
    let (code, err) = s.err(&["send", "--no-draft-wait", &parent, "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "keys ctrl+u/c kept hold: {err}");
    // A person's Enter ends the hold: the waiting note then types.
    person.typed(b"\r");
    wait_until("the note after the person's Enter", || {
        let got = received(&s, &parent);
        got.contains("0d 3c 68 63 3e") && got.split(' ').filter(|byte| *byte == "0d").count() == 2
    });
    // Explicit release ends the hold and reports whether one was there; a send then goes in.
    s.json(&["type", &parent, "cd"]);
    let released = s.json(&["type", "--release", &parent]);
    assert_eq!(released["released"], true, "{released}");
    let again = s.json(&["type", "--release", &parent]);
    assert_eq!(again["released"], false, "{again}");
    s.json(&["send", "--no-draft-wait", &parent, "y"]);
    wait_until("the message after release", || received(&s, &parent).ends_with("63 64 79 0d"));
}

#[test]
fn keys_enter_and_enter_stop_interrupt_are_refused_while_a_draft_is_held() {
    let s = session();
    let t = program(&s, "");
    s.json(&["type", &t, "a"]);
    wait_until("first byte", || received(&s, &t) == "61");
    let (code, err) = s.err(&["keys", &t, "up", "enter"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "{err}");
    // Other keys and default interrupt still pass and keep the hold.
    s.json(&["keys", &t, "up"]);
    wait_until("up arrived", || received(&s, &t) == "61 1b 5b 41");
    s.json(&["interrupt", &t, "--timeout", "0.2"]);
    wait_until("default ctrl+c arrived", || received(&s, &t) == "61 1b 5b 41 03");
    let (code, err) = s.err(&["send", "--no-draft-wait", &t, "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "{err}");

    // A template whose stop key is Enter is refused with draft_held while a draft is held.
    let templates = s.root.join("config/herdr-core/templates");
    std::fs::create_dir_all(&templates).unwrap();
    let body = script(&s, &format!("stty raw -echo; printf {READY}; {BYTES}"));
    let script_path = executable(&s, &format!("#!/bin/sh\n{body}\n"));
    std::fs::write(
        templates.join("enterstop.md"),
        format!("---\ncommand: {script_path}\nready: quiet\nstop: enter\n---\n"),
    )
    .unwrap();
    let tpl = run(&s, &["enterstop"]);
    wait_until("template ready", || text(&s, &tpl).contains(READY));
    s.json(&["type", &tpl, "b"]);
    wait_until("template staged", || received(&s, &tpl) == "62");
    let (code, err) = s.err(&["interrupt", &tpl, "--timeout", "0.2"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "{err}");
    s.json(&["type", "--release", &tpl]);
    s.json(&["interrupt", &tpl, "--timeout", "0.2"]);
    wait_until("released interrupt sent Enter", || received(&s, &tpl) == "62 0d");
}

#[test]
fn a_second_type_while_the_first_is_held_is_refused() {
    let s = session();
    let t = program(&s, "");
    s.json(&["type", &t, "a"]);
    wait_until("first type echoed", || received(&s, &t) == "61");
    assert_eq!(refused(&s, &[&t, "b"]), (13, "draft_present".into()));
    s.json(&["keys", &t, "up"]);
    wait_until("only the first type and marker", || received(&s, &t) == "61 1b 5b 41");
}

#[test]
fn type_refuses_a_control_character() {
    let s = session();
    let t = program(&s, "");
    for text in ["a\rb", "a\x1b[201~", "a\u{9b}b"] {
        assert_eq!(refused(&s, &[&t, text]), (6, "invalid_params".into()), "{text:?}");
    }
    s.json(&["type", &t, "ok"]);
    wait_until("only the plain text", || received(&s, &t) == "6f 6b");
}

#[test]
fn a_cancelled_type_before_typing_types_nothing_and_leaves_no_hold() {
    use std::io::Write;
    let s = session();
    let t = program(&s, "");
    let mut person = Viewer::attach(&s, &t, 80, 24, json!({}));
    person.typed(b"\x1b[A");
    wait_until("viewer key", || received(&s, &t) == "1b 5b 41");
    let mut conn = s.connect();
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "terminal.type", "params": {"terminal": t, "text": "gone"}});
    writeln!(conn.writer, "{req}").unwrap();
    conn.writer.flush().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(conn);
    std::thread::sleep(Duration::from_millis(750));
    assert_eq!(received(&s, &t), "1b 5b 41", "cancelled type must not type");
    s.json(&["type", &t, "ok"]);
    wait_until("later type succeeds", || received(&s, &t) == "1b 5b 41 6f 6b");
}

#[test]
fn a_typed_draft_stays_held_after_a_core_crash_until_it_ends_as_usual() {
    let s = session();
    let crash = || {
        let core = s.json(&["server", "status"])["pid"].as_i64().unwrap();
        unsafe { libc::kill(core as i32, libc::SIGKILL) };
        wait_until("the core is gone", || !pid_alive(core));
    };
    let t = program(&s, "");
    s.json(&["type", &t, "a"]);
    crash();
    for args in [["keys", &t, "enter"].as_slice(), &["send", "--no-draft-wait", &t, "x"]] {
        let (code, err) = s.err(args);
        assert_eq!((code, err["error"]["kind"].as_str()), (12, Some("draft_held")), "{args:?}: {err}");
    }
    assert_eq!(received(&s, &t), "61");
    // Each normal end holds for the next crash too: the hold does not come back.
    let mut person = Viewer::attach(&s, &t, 80, 24, json!({}));
    person.typed(b"\r");
    wait_until("the person's Enter", || received(&s, &t) == "61 0d");
    drop(person);
    s.json(&["server", "status"]);
    std::thread::sleep(Duration::from_millis(300)); // its save is on the way
    crash();
    s.json(&["keys", &t, "enter"]);
    s.json(&["type", &t, "b"]);
    assert_eq!(s.json(&["type", "--release", &t])["released"], true);
    crash();
    s.json(&["send", "--no-draft-wait", &t, "c"]);
    wait_until("the message", || received(&s, &t) == "61 0d 0d 62 63 0d");
}
