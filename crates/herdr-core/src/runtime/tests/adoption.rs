//! What a new core makes of output that came while no core ran.
use super::*;

/// Adopts a terminal after a planned restart, with its saved screen and `tail` as the holder's output since.
async fn read_after_handover(tail: Vec<u8>, raw_offset: u64, saved_offset: u64) -> (String, bool) {
    let (core, root) = test_core();
    std::fs::write(&core.paths.config, "history_mb = 0.01\n").unwrap();
    let id = {
        let mut st = core.lock();
        let new = crate::terminals::NewTerminal { argv: vec!["sh".into()], ..Default::default() };
        let id = st.reg.create(new, now_ms()).unwrap();
        let t = st.reg.terminals.get_mut(&id).unwrap();
        (t.holder, t.cols, t.rows) = (Some("fake".into()), 80, 24);
        let (writer, _) = mpsc::channel();
        let (bye, _) = mpsc::channel();
        st.holders.push(Link { writer, pid: 0, instance: "fake".into(), current: true, bye, bye_rx: None });
        let saved = Screen::new(80, 24, core.history_bytes()).snapshot().unwrap();
        write_atomic(&core.snapshot_path(id), &saved).unwrap();
        let held = proto::HeldTerminal { id, pid: 1, cols: 80, rows: 24, exit: None, raw_offset, saved_offset };
        let welcome = proto::Welcome {
            version: proto::VERSION,
            instance: "fake".into(),
            pid: 0,
            build: crate::client::build_id(),
            login_session: None,
            draining: false,
            previous: "handover".into(),
            terminals: vec![held],
        };
        core.adopt(&mut st, &welcome, HashMap::from([(id, tail)]));
        id
    };
    let call = crate::api::Call { core: &core, conn: None, plain: None };
    let read = json!({"terminal": crate::terminals::address(id), "lines": 100_000});
    let read = crate::api::dispatch(&call, "terminal.read", read).await.unwrap();
    let screen = core.lock().reg.terminals[&id].screen.clone();
    drop(core);
    remove_root(&root);
    (screen, read["complete"].as_bool().unwrap())
}

#[tokio::test]
async fn a_planned_restart_is_exact_only_while_the_tail_reaches_back_to_the_saved_screen() {
    let full = || vec![b'x'; crate::holder::TAIL_BYTES];
    assert_eq!(read_after_handover(full(), 5, 5).await, ("exact".into(), true), "the tail starts at the snapshot");
    assert_eq!(read_after_handover(full(), 6, 5).await, ("inexact".into(), false), "one byte is gone");
    // An older holder sends no offsets: from a full tail, more may be gone.
    assert_eq!(read_after_handover(full(), 0, 0).await, ("inexact".into(), false), "no offsets");
    // All of it arrived, but more lines than the history keeps.
    assert_eq!(read_after_handover(b"line\r\n".repeat(50_000), 0, 0).await, ("exact".into(), false), "history is full");
}
