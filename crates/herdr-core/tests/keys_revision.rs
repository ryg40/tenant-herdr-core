#![cfg(unix)] // Windows: the core code is the same; tests/windows.rs has its own programs

//! `hc keys --if-input-revision`: a key only for the screen that its caller read.

mod common;

use common::framed::Viewer;
use common::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::time::{Duration, Instant};

fn session(quiet_ms: &str) -> Session {
    let mut s = Session::new();
    s.env.push(("HC_QUIET_MS".into(), quiet_ms.into()));
    s.env.push(("HC_STARTED_MS".into(), "0".into()));
    s
}

/// A blocked program named `dialog`: `draws` runs in the background, and each byte it gets goes to the file `got`
/// and back to the screen.
fn dialog(s: &Session, draws: &str) -> String {
    let got = s.root.join("got").display().to_string();
    let body = format!(
        "r state=blocked:kind=question; stty raw -echo; ({draws}) & printf ready; \
         exec tee {got} </dev/tty"
    );
    let t = run(s, &["--name", "dialog", "sh", "-c", &script(s, &body)]);
    wait_until("the dialog", || text(s, &t).contains("ready") && s.root.join("got").exists());
    t
}

fn got(s: &Session) -> Vec<u8> {
    std::fs::read(s.root.join("got")).unwrap()
}

/// The first read that gives a revision.
fn vouched(s: &Session, t: &str) -> Value {
    let mut read = Value::Null;
    wait_until("a revision", || {
        read = s.json(&["read", t]);
        read["input_revision"].is_u64()
    });
    read
}

fn revision(s: &Session, t: &str) -> String {
    vouched(s, t)["input_revision"].to_string()
}

#[test]
fn an_input_after_the_read_stops_the_key_whoever_typed_it() {
    let s = session("400");
    let t = dialog(&s, ":");
    let mut person = Viewer::attach(&s, &t, 80, 24, json!({}));
    let mut expected = Vec::new();
    for (who, typed) in [("viewer", "\x1b[B"), ("keys", "k"), ("send", "sent\r"), ("type", "draft")] {
        let read = revision(&s, &t);
        match who {
            "viewer" => person.typed(typed.as_bytes()),
            "keys" => drop(s.json(&["keys", &t, "k"])),
            "send" => drop(s.json(&["send", "--force", &t, "sent"])),
            _ => drop(s.json(&["type", "--force", &t, "draft"])),
        }
        expected.extend_from_slice(typed.as_bytes());
        wait_until("the other input", || got(&s) == expected);
        let (code, err) = s.err(&["keys", "--if-blocked", "question", "--if-input-revision", &read, &t, "x"]);
        assert_eq!((code, err["error"]["kind"].as_str()), (10, Some("status_mismatch")), "{who}: {err}");
    }
    // A later key arrives behind all others: no refused key came before it.
    s.json(&["keys", "--if-input-revision", &revision(&s, &t), &t, "z"]);
    expected.push(b'z');
    wait_until("only the last key", || got(&s) == expected);
}

#[test]
fn an_old_revision_is_refused_while_a_person_goes_on_typing() {
    let s = session("400");
    let t = dialog(&s, ":");
    let read = revision(&s, &t);
    let mut person = Viewer::attach(&s, &t, 80, 24, json!({}));
    let refused = std::sync::atomic::AtomicBool::new(false);
    let limit = Duration::from_secs(5);
    let since = Instant::now();
    let mut other = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !refused.load(std::sync::atomic::Ordering::SeqCst) && since.elapsed() < limit {
                person.typed(b"j");
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        wait_until("the person's input", || got(&s).contains(&b'j'));
        let press = || s.err(&["keys", "--if-input-revision", &read, &t, "x"]);
        let first = press();
        // A key without the option keeps its wait for the person, and the next one is behind it.
        let other = s.cmd().args(["keys", &t, "k"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let second = press();
        let took = since.elapsed();
        refused.store(true, std::sync::atomic::Ordering::SeqCst);
        for (code, err) in [first, second] {
            assert_eq!((code, err["error"]["kind"].as_str()), (10, Some("status_mismatch")), "{err}");
        }
        assert!(took < limit, "refused only after the person stopped: {took:?}");
        other
    });
    assert!(other.wait().unwrap().success());
    wait_until("the other key", || got(&s).contains(&b'k'));
    assert!(!got(&s).contains(&b'x'));
}

#[test]
fn a_revision_of_a_finished_terminal_presses_nothing_in_a_new_one_of_its_name() {
    let s = session("0");
    let first = dialog(&s, ":");
    let read = revision(&s, "dialog");
    s.json(&["kill", &first]);
    wait_until("its end", || get(&s, &first)["state"] == "finished");
    std::fs::remove_file(s.root.join("got")).unwrap();
    dialog(&s, ":");
    let (code, err) = s.err(&["keys", "--if-blocked", "question", "--if-input-revision", &read, "dialog", "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (10, Some("status_mismatch")), "{err}");
    s.json(&["keys", "--if-input-revision", &revision(&s, "dialog"), "dialog", "z"]);
    wait_until("only the last key", || got(&s) == b"z");
}

#[test]
fn a_revision_from_before_a_core_restart_presses_nothing() {
    let s = session("0");
    let t = dialog(&s, ":");
    let read = revision(&s, &t);
    assert!(read.parse::<u64>().unwrap() < 1 << 53, "{read} is exact as a JSON number");
    restart(&s);
    let (code, err) = s.err(&["keys", "--if-blocked", "question", "--if-input-revision", &read, &t, "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (10, Some("status_mismatch")), "{err}");
    s.json(&["keys", &t, "z"]);
    wait_until("only the last key", || got(&s) == b"z");
}

#[test]
fn a_redraw_and_the_answers_to_the_programs_own_queries_do_not_stop_the_key() {
    let s = session("400");
    // A clock that also asks for the cursor position and the device: the core types the answers.
    let t = dialog(&s, "n=0; while :; do n=$((n+1)); printf '\\033[5H%s ticks\\033[6n\\033[c' $n; sleep 0.05; done");
    let read = revision(&s, &t);
    let (shown, answers) = (text(&s, &t), got(&s).len());
    wait_until("a redraw and an answer", || text(&s, &t) != shown && got(&s).len() > answers);
    s.json(&["keys", "--if-input-revision", &read, &t, "x"]);
    wait_until("the key", || got(&s).contains(&b'x'));
}

/// Reads on the person's connection, until long after the quiet pause, all show row 1 and give no revision.
fn withheld(person: &mut Viewer, t: &str) -> Value {
    let since = Instant::now();
    loop {
        let read = person.conn.call("terminal.read", json!({"terminal": t}))["result"].clone();
        assert!(read["text"].as_str().unwrap().contains("row 1"), "{read}");
        assert_eq!((read.get("input_revision"), &read["input_recent"]), (None, &json!(true)), "{read}");
        if since.elapsed() > Duration::from_millis(900) {
            return read;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_read_gives_no_revision_until_the_program_drew_after_the_last_input() {
    let s = session("300");
    // It answers an arrow key with one synchronized redraw in three steps, each long after the quiet pause: `start`
    // opens it, `part` draws another row, `end` draws row 2 and closes it.
    let body = "r state=blocked:kind=question; stty raw -echo; printf 'row 1'; dd bs=1 count=3 >/dev/null 2>&1; \
                w start; printf '\\033[?2026h'; w part; printf '\\033[5Hpart'; w end; \
                printf '\\033[Hrow 2\\033[?2026l'; exec dd bs=1 count=1 2>/dev/null";
    let t = run(&s, &["sh", "-c", &script(&s, body)]);
    wait_until("row 1", || text(&s, &t).contains("row 1"));
    let before = revision(&s, &t);
    let mut person = Viewer::attach(&s, &t, 80, 24, json!({}));
    person.typed(b"\x1b[B");
    // On the same connection: the core has written the arrow, the program has not drawn it.
    let early = withheld(&mut person, &t);
    // Neither what is missing nor the revision from before presses a key.
    let keys = json!({"terminal": t, "keys": ["x"], "if_input_revision": early["input_revision"]});
    assert_eq!(person.conn.call("terminal.keys", keys)["error"]["data"]["kind"], "invalid_params");
    let (code, err) = s.err(&["keys", "--if-input-revision", &before, &t, "x"]);
    assert_eq!((code, err["error"]["kind"].as_str()), (10, Some("status_mismatch")), "{err}");

    // The redraw has begun, but says itself that it is not complete.
    touch(&s, "start");
    person.until("the opening", |v| String::from_utf8_lossy(&v.raw).contains("\x1b[?2026h"));
    withheld(&mut person, &t);
    // Neither a resize nor more of the redraw completes it.
    person.conn.send(person.channel, herdr_core::wire::RESIZE, &[100, 0, 30, 0]);
    // The reply on the same connection comes after the resize, so `part` cannot overtake it.
    person.conn.call("terminal.read", json!({"terminal": t}));
    touch(&s, "part");
    wait_until("a part of the redraw", || text(&s, &t).contains("part"));
    withheld(&mut person, &t);

    touch(&s, "end");
    let after = vouched(&s, &t);
    assert!(after["text"].as_str().unwrap().contains("row 2"), "the revision comes with the new screen: {after}");
    s.json(&["keys", "--if-input-revision", &after["input_revision"].to_string(), &t, "y"]);
    wait_until("only the last key", || text(&s, &t).contains("row 2y"));
}

#[test]
fn keys_ask_an_older_core_first_and_press_nothing() {
    let s = Session::new();
    std::fs::create_dir_all(s.socket().parent().unwrap()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(s.socket()).unwrap();
    let older = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        // It knows the other conditions of keys, not this one. Any other call may come, but no key.
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let call: Value = serde_json::from_str(&line.unwrap()).unwrap();
            assert_ne!(call["method"], "terminal.keys", "no key goes to the older core");
            writeln!(stream, "{}", json!({"id": call["id"], "result": {"features": ["keys_conditions"]}})).unwrap();
        }
    });
    let (_, err) = s.err(&["keys", "--if-input-revision", "1", "t1", "enter"]);
    assert_eq!(err["error"]["kind"], "needs_update", "{err}");
    older.join().unwrap();
    std::fs::remove_file(s.socket()).unwrap();
}
