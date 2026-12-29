//! The hold of `terminal.type` while it is saved, and where it ends.

use super::*;

/// The input that a fake holder got, and the thread that passes it on.
type Inputs = (mpsc::Receiver<Vec<u8>>, std::thread::JoinHandle<()>);

/// A fake holder's other half: each look at what runs in front gets the next of `fronts`; the input is passed on.
fn answer_fronts(
    core: &Arc<Core>,
    id: u32,
    frames: mpsc::Receiver<Vec<u8>>,
    mut fronts: impl Iterator<Item = i32> + Send + 'static,
) -> Inputs {
    let (input, inputs) = mpsc::channel();
    let core = Arc::downgrade(core);
    let passing = std::thread::spawn(move || {
        for frame in frames {
            if frame[0] == proto::INPUT {
                let _ = input.send(frame);
            } else if frame[0] == proto::FOREGROUND {
                let Some(core) = core.upgrade() else { return };
                let front = fronts.next().unwrap_or(-1);
                for tx in core.lock().foreground.remove(&id).unwrap_or_default() {
                    let _ = tx.send(front);
                }
            }
        }
    });
    (inputs, passing)
}

/// All input that went out: without the core nothing more comes, so the thread that passes it on ends.
fn all_input(core: Arc<Core>, (inputs, passing): Inputs) -> Vec<Vec<u8>> {
    drop(core);
    passing.join().unwrap();
    inputs.try_iter().collect()
}

/// Runs a test's calls as the core does, on one thread: one that never returns fails the test.
#[cfg(unix)] // as its only caller
fn on_one_thread<T: Send + 'static>(calls: impl Future<Output = T> + Send + 'static) -> T {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(calls));
    });
    result.recv_timeout(Duration::from_secs(20)).expect("the core's only thread hangs")
}

#[cfg(unix)] // elsewhere what runs in front decides nothing about a hold
#[test]
fn a_front_that_changes_while_the_hold_is_saved_neither_hangs_the_core_nor_holds_up_the_text_forever() {
    let me = std::process::id() as i32; // no shell of this terminal: the text goes past one
    for changes in [1, usize::MAX] {
        let AtTerminal { core, root, id, frames, .. } = person_at_terminal();
        // Another program in front, unreadable, another one, ...; after `changes` it stays unreadable.
        let fronts = [me, -1].into_iter().cycle().take(changes);
        let inputs = answer_fronts(&core, id, frames, fronts);
        let typing = core.clone();
        let error = on_one_thread(async move { typing.type_text(id, "abc", false, Default::default()).await.err() });
        let hold = core.lock().gates.get(&id).and_then(crate::input::Gate::saved_hold);
        let last = crate::input::Staged::of(&core.lock().reg.terminals[&id]);
        let typed = all_input(core, inputs).len();
        remove_root(&root);
        if changes == 1 {
            assert_eq!((error.map(|e| e.kind), typed, hold), (None, 1, Some(last)), "held as it was when typed");
        } else {
            let error = error.expect("no pass saw the same front as the save before it");
            assert!(error.kind == "unavailable" && error.hint.contains("nothing was typed"), "{error:?}");
            assert_eq!((typed, hold), (0, None));
        }
    }
}

#[tokio::test]
async fn while_a_hold_is_saved_an_interrupt_goes_in_but_no_second_text() {
    let AtTerminal { mut core, root, id, frames, .. } = person_at_terminal();
    core.flush_saved().await.unwrap();
    let (saving, stalled) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    Arc::get_mut(&mut core).unwrap().registry_writer = RegistryWriter::start(move |_| {
        let _ = saving.send(());
        let _ = blocked.recv_timeout(Duration::from_secs(5));
        Err(io::Error::other("disk failed"))
    })
    .unwrap();
    let inputs = answer_fronts(&core, id, frames, std::iter::empty());
    let type_text = |text: &'static str| {
        let core = core.clone();
        tokio::spawn(async move { core.type_text(id, text, false, Default::default()).await.err().map(|e| e.kind) })
    };
    let first = type_text("one");
    let save_began = async {
        while stalled.try_recv().is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), save_began).await.expect("the hold is not being saved");
    let second = type_text("two");
    tokio::time::sleep(Duration::from_millis(50)).await; // it is at the terminal too
    let interrupted = tokio::time::timeout(Duration::from_secs(2), core.interrupt(id, Duration::ZERO)).await;
    drop(release);
    let errors = (first.await.unwrap(), second.await.unwrap());
    let input = all_input(core, inputs);
    remove_root(&root);
    assert!(interrupted.is_ok_and(|r| r.is_ok()), "the interrupt waits behind the disk");
    assert_eq!(errors, (Some("unavailable".into()), Some("unavailable".into())));
    assert_eq!(input, [proto::frame(proto::INPUT, id, b"\x03")], "a text went out with no hold saved for it");
}

#[cfg(unix)] // elsewhere a shell back in front ends no hold
#[tokio::test]
async fn a_hold_that_the_shell_back_in_front_ends_is_gone_for_a_crash_at_once() {
    let AtTerminal { core, root, id, .. } = person_at_terminal();
    let front = |pid, name: &str| {
        Some(crate::foreground::Foreground { pid, name: name.into(), argv: vec![name.into()], cwd: "/".into() })
    };
    {
        let mut st = core.lock();
        let t = st.reg.terminals.get_mut(&id).unwrap();
        (t.pid, t.foreground) = (Some(42), front(43, "node"));
        let staged = crate::input::Staged::of(t);
        st.gates.entry(id).or_default().stage(staged);
        core.save(&st);
    }
    let saved = || std::fs::read_to_string(root.join("state/terminals.json")).unwrap().contains("\"holds\"");
    core.flush_saved().await.unwrap();
    let before = saved();
    core.set_foreground(&mut core.lock(), id, front(42, "sh"));
    core.flush_saved().await.unwrap();
    let after = saved();
    drop(core);
    remove_root(&root);
    assert!(before && !after, "saved before {before}, still saved after {after}");
}

/// A caller on another machine knows the terminal by another address: a command with this number would miss it.
#[tokio::test]
async fn a_hint_about_refused_input_names_no_terminal_by_its_number() {
    let AtTerminal { core, root, id, .. } = person_at_terminal();
    let mut errors = Vec::new();
    core.lock().reg.terminals.get_mut(&id).unwrap().status =
        serde_json::from_value(serde_json::json!({"state": "blocked"})).unwrap();
    errors.push(core.type_text(id, "abc", false, Default::default()).await.err());
    {
        let mut st = core.lock();
        let t = st.reg.terminals.get_mut(&id).unwrap();
        t.status = None;
        let staged = crate::input::Staged::of(t);
        st.gates.entry(id).or_default().stage(staged);
    }
    errors.push(core.keys(id, &["enter".into()], Default::default()).await.err());
    errors.push(core.type_text(id, "abc", false, Default::default()).await.err());
    core.lock().holders.clear();
    errors.push(core.keys(id, &["up".into()], Default::default()).await.err());
    core.finish(&mut core.lock(), id, Exit { code: Some(0), signal: None });
    errors.push(core.keys(id, &["up".into()], Default::default()).await.err());
    errors.push(core.release_draft(id).await.err());
    drop(core);
    remove_root(&root);
    let errors: Vec<_> = errors.into_iter().map(|e| e.expect("refused")).collect();
    let kinds: Vec<_> = errors.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["blocked", "draft_held", "draft_present", "unavailable", "finished", "finished"]);
    let address = crate::terminals::address(id);
    for e in errors {
        assert!(!e.hint.contains(&address), "{}: {}", e.kind, e.hint);
    }
}
