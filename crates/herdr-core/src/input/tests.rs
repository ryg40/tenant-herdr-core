use super::*;
use crate::wire::Conn;
use std::sync::Arc;

#[test]
fn automatic_replies_preserve_the_human_quiet_gate() {
    let mut gate = Gate::default();
    assert_eq!(gate.viewer(b"reply", false), b"reply");
    assert!(gate.last_human.is_none());
    gate.viewer(b"x", true);
    let human = gate.last_human;
    gate.set_busy(true);
    assert!(gate.viewer(b"automatic", false).is_empty());
    assert!(!gate.has_held(), "automatic replies are not a person interrupting a scroll");
    assert_eq!(gate.last_human, human);
    gate.viewer(b"typed", true);
    assert!(gate.has_held());
    assert_eq!(gate.set_busy(false), b"automatictyped");
    assert!(!gate.has_held());
}

#[test]
fn a_draft_lasts_until_sent_or_cleared_in_legacy_and_kitty_modes() {
    let draft = |chunks: &[&[u8]]| {
        let mut g = Gate::default();
        for chunk in chunks {
            g.viewer(chunk, true);
        }
        g.draft
    };
    assert_eq!(draft(&[b"hey", "é".as_bytes()]), 4);
    for clear in [b"\r".as_slice(), b"\x03", b"\x15", b"\x1b[13u", b"\x1b[99;5u", b"\x1b[117;5:1u"] {
        assert_eq!(draft(&[b"hey", clear]), 0, "{clear:?}");
    }
    assert_eq!(draft(&[b"hi\x7f\x08\x7f"]), 0);
    assert_eq!(draft(&[b"\x1b[97u\x1b[98;;98u\x1b[127u"]), 1);
    assert_eq!(draft(&[b"\x1b[97;1:1u\x1b[97;1:2u\x1b[97;1:3u"]), 2);
    assert_eq!(draft(&[b"\x1b[97;129u\x1b[97;129:2u\x7f"]), 1);
    assert_eq!(draft(&[b"hey\x1b[99;133u"]), 0);
    assert_eq!(draft(&[b"hey\x1b", b"\r"]), 0);
    assert_eq!(draft(&[b"hey\x1b\r"]), 3, "legacy shift+enter does not submit");
    assert_eq!(draft(&[b"\x1b", b"\x1b[200~a\r\x1b[201~"]), 2);
    assert_eq!(draft(&[b"hey\x1b[13;1:3u\x1b[99;5:3u"]), 3);
    assert_eq!(draft(&[b"\x1b[A\x1bOB\x1bb\x1b[120;3u\x1b[13;2u\x1b[I\x1b[<0;1;1M"]), 0);
    assert_eq!(draft(&[b"\x1b[M !!"]), 0, "legacy mouse report");
    assert_eq!(draft(&[b"\x1b[200~a\rb\x1b[201~"]), 3, "pasted Enter does not submit");
    assert_eq!(draft(&[b"\x1b[200~a\x1b\x1b[201~\r"]), 0, "pasted Esc before end");
    assert_eq!(draft(&[b"\x1b[20", b"0~ab\x1b[20", b"1~\x1b[13", b"u"]), 0, "fragmented sequences");
    let mut g = Gate::default();
    g.viewer(b"automatic", false);
    assert_eq!(g.draft, 0);
    g.viewer(b"x", true);
    g.viewer(b"\r", false);
    assert_eq!(g.draft, 1);
    assert!(!g.wait(Duration::ZERO, true, Duration::from_secs(60)).is_zero());
    g.viewer(b"\x1b[99;5u", true);
    assert!(!g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero());
    g.last_human = Some(Instant::now() - PASTE_GAP);
    assert!(g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero());
    assert!(!g.wait(Duration::from_secs(3), false, Duration::from_secs(60)).is_zero(), "keys keep their quiet wait");
    g.viewer(b"\x1b[A", true);
    assert!(!g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero(), "other keys keep the quiet wait");
    g.viewer(b"x", true);
    g.last_human = Some(Instant::now() - Duration::from_secs(61));
    assert!(
        g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero(),
        "a draft expires after the last key"
    );
}

#[test]
fn esc_esc_empties_a_draft_without_ending_it() {
    let gate = |chunks: &[&[u8]]| {
        let mut g = Gate::default();
        for chunk in chunks {
            g.viewer(chunk, true);
        }
        g
    };
    let esc = b"\x1b[27u".as_slice();
    let win = b"\x1b[27;1;27;1;0;1_".as_slice();
    // Two encoded presses; a release, a key-up or a repeat between them does not break the pair.
    for esc_esc in [&[b"abc", esc, b"\x1b[27;1:1u"][..], &[b"abc\x1b[27u\x1b[27;1:3u\x1b[27;1:2u\x1b[27u"]] {
        let g = gate(esc_esc);
        assert_eq!((g.draft, g.draft_ended), (0, false), "{esc_esc:?}");
    }
    let mut g = gate(&[b"abc", win, b"\x1b[27;1;27;0;0;1_"]);
    assert_eq!(g.draft, 3, "a key-up is no second press");
    g.viewer(win, true);
    assert_eq!((g.draft, g.draft_ended), (0, false), "a key-up keeps the pair");
    let reply = b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\".as_slice();
    for (kept, draft) in [
        (&[b"abc", esc, b"\x1b[27;1:3u"][..], 3),
        (&[b"abc", esc, b"\x1b[27;1:2u"], 3),
        (&[b"abc\x1b[27;1;27;1;0;1_\x1b[27;1;27;1;0;2_"], 3),
        (&[b"abc", esc, b"\t", esc], 3),
        (&[b"abc", esc, "é".as_bytes(), esc], 4),
        (&[b"abc", esc, b"\x1b[A", esc], 3),
        (&[b"abc", esc, reply, esc], 3),
        (&[b"abc", esc, b"\x1b[200~\x1b\x1b\x1b[201~", esc], 5),
        (&[b"abc", esc, b"\x1b", esc], 3),
        // Legacy ESC bytes are also Alt+Esc, or the start of a sequence: they never reset.
        (&[b"abc\x1b\x1b"], 3),
        (&[b"abc\x1b", b"\x1b"], 3),
        (&[b"abc", esc, esc, b"de"], 2),
        // No Esc press: another virtual key with character 27, a kitty record with text or a bad field.
        (&[b"abc\x1b[27;1;27;1;0;1_", b"\x1b[65;30;27;1;0;1_"], 3),
        (&[b"abc", esc, b"\x1b[27;;120u"], 3),
        (&[b"abc", esc, b"\x1b[27;0u"], 3),
    ] {
        assert_eq!(gate(kept).draft, draft, "{kept:?}");
    }
    let mut g = gate(&[b"abc", esc]);
    g.viewer(b"\x1b[?62;22c", false);
    g.viewer(esc, true);
    assert_eq!(g.draft, 3, "a terminal reply between");
    let mut g = gate(&[b"abc", b"\x1b[27"]);
    g.viewer(b"\x1b[?62;22c", false);
    g.viewer(b"u", true);
    g.viewer(esc, true);
    assert_eq!(g.draft, 3, "a terminal reply inside a record");
    let mut g = gate(&[b"abc", b"\x1b[27"]);
    g.wrote(b"\x1b[1;1R");
    g.viewer(b"u", true);
    g.viewer(esc, true);
    assert_eq!(g.draft, 3, "a reply the core writes itself inside a record");
    let (first, second) = (Arc::new(Conn::default()), Arc::new(Conn::default()));
    let mut g = Gate::default();
    for (bytes, conn) in [(b"abc".as_slice(), &first), (esc, &first), (esc, &second)] {
        g.viewer_from(bytes, true, Some((conn, 1)));
    }
    assert_eq!(g.draft, 3, "presses from two viewers");

    let (quiet, draft) = (Duration::from_secs(3), Duration::from_secs(60));
    for (chunks, released) in [(&[b"abc", esc, esc][..], true), (&[b"abc", esc], false)] {
        let mut g = gate(chunks);
        g.last_human = Some(Instant::now() - quiet);
        assert_eq!(g.wait(quiet, true, draft).is_zero(), released, "{chunks:?}");
    }
    // A malformed record or a stray byte between two presses ends the pair.
    for chunks in [
        &[b"abc", win, b"\x1b[27;65536;27;1;0;1_", win][..],
        &[b"abc", win, b"\x1b[27;1;27;0;0;0_", win],
        &[b"abc", esc, b"\x1b[120;1:3:9u", esc],
        &[b"abc", esc, b"\x80", esc],
    ] {
        let mut g = gate(chunks);
        g.last_human = Some(Instant::now() - quiet);
        assert!(!g.wait(quiet, true, draft).is_zero(), "{chunks:?}");
    }
}

#[test]
fn terminal_reply_strings_sent_as_typing_leave_no_draft() {
    let draft = |chunks: &[&[u8]]| {
        let mut g = Gate::default();
        for chunk in chunks {
            g.viewer(chunk, true);
        }
        g.draft
    };
    let mut g = Gate::default();
    g.viewer(b"\x1b_Gi=31;OK\x1b\\", true);
    g.last_human = Some(Instant::now() - Duration::from_secs(3));
    assert!(g.wait(Duration::from_secs(3), true, Duration::from_secs(60)).is_zero(), "a reply holds no send");
    for reply in
        [b"\x1b]11;rgb:1e1e/1e1e/2e2e\x07".as_slice(), b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\", b"\x1bP1+r544e=78\x1b\\"]
    {
        assert_eq!(draft(&[reply]), 0, "{reply:?}");
    }
    assert_eq!(draft(&[b"\x1b_Gi=3", b"1;OK\x1b", b"\\hi"]), 2, "a fragmented reply, then typing");
    assert_eq!(draft(&[&[b"\x1b]52;c;".as_slice(), &[b'A'; 300], b"\x07"].concat()]), 0, "a long reply");
    assert_eq!(draft(&[b"\x1b]0;x\x1b[97u"]), 4, "another escape leaves ordinary typing counted");
    assert_eq!(draft(&[b"\x1b]", b"hi"]), 2, "alone it is Alt+]: what follows is typing");
}

#[test]
fn incomplete_reply_strings_keep_draft_protection() {
    let mut g = Gate::default();
    g.viewer(b"\x1b]hi", true);
    g.viewer(b"there", true);
    g.viewer(b"\x07", true);
    assert_eq!(g.draft, 7);
    g.viewer(b"\x15", true);
    assert_eq!(g.draft, 0);
    assert!(g.draft_ended);
}

#[test]
fn a_reply_can_be_split_after_the_opener() {
    let mut g = Gate::default();
    g.viewer(b"hi", true);
    for byte in b"\x1b_Gi=31;OK\x1b\\" {
        g.viewer(std::slice::from_ref(byte), true);
    }
    assert_eq!(g.draft, 2);
}

#[test]
fn a_different_viewer_cannot_finish_a_reply_string() {
    let first = Arc::new(Conn::default());
    let second = Arc::new(Conn::default());
    let mut g = Gate::default();
    g.viewer_from(b"\x1b]11;hi", true, Some((&first, 1)));
    g.viewer_from(b"there\x1b\\", true, Some((&second, 1)));
    assert_eq!(g.draft, 10);

    let mut g = Gate::default();
    g.viewer_from(b"\x1b", true, Some((&first, 1)));
    g.viewer_from(b"]11;hi\x07", true, Some((&second, 1)));
    assert_eq!(g.draft, 5);
}

#[test]
fn handover_restores_partial_input_and_elapsed_quiet() {
    let mut g = Gate::default();
    g.viewer(b"\x1b[200~draft\x1b[20", true);
    g.last_human = Some(Instant::now() - Duration::from_secs(20));
    let saved = serde_json::to_vec(&g.snapshot().unwrap()).unwrap();
    let mut restored = Gate::restore(serde_json::from_slice(&saved).unwrap());
    let left = restored.wait(Duration::ZERO, true, Duration::from_secs(60));
    assert!(left > Duration::from_secs(39) && left <= Duration::from_secs(40));
    restored.viewer(b"1~\r", true);
    assert_eq!(restored.draft, 0);
    assert!(!restored.pasting);
    assert!(restored.draft_ended);
}

#[test]
fn win32_key_events_track_text_repeats_and_clear_controls() {
    let mut g = Gate::default();
    for chunk in [b"\x1b[65;30;97;1;0;1_\x1b[0;0;".as_slice(), b"233;1;0;3_\x1b[65;30;97;0;0;1_"] {
        g.viewer(chunk, true);
    }
    assert_eq!(g.draft, 4);
    g.viewer(b"\x1b[0;0;55357;1;0;1_\x1b[0;0;56832;1;0;1_", true);
    assert_eq!(g.draft, 5, "a UTF-16 surrogate pair types one character");
    g.viewer(b"\x1b[8;14;8;1;0;3_", true);
    assert_eq!(g.draft, 2);
    for clear in [b"\x1b[13;28;13;1;0;1_".as_slice(), b"\x1b[67;46;3;1;8;1_", b"\x1b[85;22;21;1;4;1_"] {
        g.viewer(b"x", true);
        g.viewer(clear, true);
        assert_eq!(g.draft, 0);
        assert!(g.draft_ended);
    }
    g.viewer(b"\x1b[13;28;13;0;0;1_", true);
    assert!(g.draft_ended, "key-up preserves the submit");
    g.viewer(b"\x1b[81;16;64;1;9;1_x\x7f", true);
    assert_eq!(g.draft, 1, "AltGr types its character");
    g.viewer(b"\x1b[;;100;1_", true);
    assert_eq!(g.draft, 2, "omitted fields take their defaults");
    g.viewer(b"\x1b[;;13;1_", true);
    assert!(g.draft_ended);
}

#[test]
fn a_held_input_names_the_wait_that_took_longest() {
    let (quiet, draft) = (Duration::from_secs(3), Duration::from_secs(60));
    let mut g = Gate::default();
    g.viewer(b"x", true);
    assert_eq!(g.hold(quiet, true, draft).1, HoldReason::Quiet);
    g.age(quiet);
    let (left, why) = g.hold(quiet, true, draft);
    assert!(!left.is_zero());
    assert_eq!(why, HoldReason::Draft);
    g.viewer(b"\r", true);
    assert_eq!(g.hold(quiet, true, draft).1, HoldReason::Gap);

    let mut held = Held::default();
    held.add(HoldReason::Quiet, Duration::from_millis(30));
    held.add(HoldReason::Queue, Duration::from_millis(40));
    held.add(HoldReason::Quiet, Duration::from_millis(20));
    assert_eq!(held.reason(), Some(HoldReason::Quiet));
}

#[test]
fn pastes_are_bracketed_only_when_asked_and_cannot_end_early() {
    assert_eq!(paste(true, "hi"), b"\x1b[200~hi\x1b[201~");
    assert_eq!(paste(false, "hi"), b"hi");
    assert_eq!(paste(true, "a\x1b[201~b"), b"\x1b[200~ab\x1b[201~");
}

#[test]
fn a_typed_draft_holds_until_enter_release_or_program_end() {
    use crate::foreground::Foreground;
    use crate::terminals::{NewTerminal, Registry};
    let front = |pid: i32, name: &str| Foreground { pid, name: name.into(), argv: vec![name.into()], cwd: "/".into() };
    let mut r = Registry::default();
    let id = r.create(NewTerminal { argv: vec!["sh".into()], ..Default::default() }, 0).unwrap();
    let t = r.terminals.get_mut(&id).unwrap();
    t.pid = Some(10);
    t.program_started_ms = Some(1000);
    // An agent its shell started is in front.
    t.foreground = Some(front(11, "node"));

    // Guessed clears and non-submitting Enter forms keep the hold.
    let mut g = Gate::default();
    g.stage(Staged::of(t));
    for keep in [
        b"x\x7f".as_slice(),
        b"\x03",
        b"\x15",
        b"\x1b[99;5u",
        b"\x1b[117;5u",
        b"\x1b[27u\x1b[27u",
        b"\x1b[13;2u",
        b"\x1b[13;1:3u",
        b"\x1b[200~a\r\x1b[201~",
    ] {
        g.viewer(keep, true);
        assert!(g.staged(t), "{keep:?} must not end a staged hold");
    }

    // Only a person's plain Enter ends it (legacy, kitty, win32).
    for enter in [b"\r".as_slice(), b"\x1b[13u", b"\x1b[13;28;13;1;0;1_"] {
        let mut g = Gate::default();
        g.stage(Staged::of(t));
        g.viewer(enter, true);
        assert!(!g.staged(t), "{enter:?} must end a staged hold");
    }

    // Explicit release ends the hold without disturbing an ordinary draft when nothing was staged.
    let mut g = Gate::default();
    g.viewer(b"abc", true);
    g.release(t);
    assert_eq!(g.draft, 3, "ordinary draft stays intact when nothing was staged");
    g.stage(Staged::of(t));
    g.release(t);
    assert!(!g.staged(t));
    assert_eq!(g.draft, 0);

    // A planned restart keeps it.
    let mut g = Gate::default();
    g.stage(Staged::of(t));
    let saved = serde_json::to_vec(&g.snapshot().unwrap()).unwrap();
    let mut g = Gate::restore(serde_json::from_slice(&saved).unwrap());
    assert!(g.staged(t), "a planned restart keeps it");

    // Where the OS says what runs in front, its shell back in front ends it, for good.
    t.foreground = Some(front(10, "sh"));
    g.forget_stale(t);
    t.foreground = Some(front(12, "node"));
    assert_eq!(g.staged(t), !crate::platform::foreground_tracks_jobs());

    // A replacement with a new start time ends it even if the OS reused the same PID.
    let mut g = Gate::default();
    g.stage(Staged::of(t));
    t.program_started_ms = Some(2000);
    assert!(!g.staged(t), "same pid, newer start time");
    let mut g = Gate::default();
    g.stage(Staged::of(t));
    t.pid = Some(13);
    assert!(!g.staged(t), "another pid");

    // Unknown foreground at stage time does not record "past the shell": seeing the shell later keeps the hold.
    t.foreground = None;
    let mut g = Gate::default();
    g.stage(Staged::of(t));
    t.foreground = Some(front(13, "sh"));
    g.forget_stale(t);
    assert!(g.staged(t), "unknown initial foreground stays held when root shell is read later");

    // Typed into the shell itself, the shell in front keeps it.
    let mut g = Gate::default();
    g.stage(Staged::of(t));
    assert!(g.staged(t));
}
