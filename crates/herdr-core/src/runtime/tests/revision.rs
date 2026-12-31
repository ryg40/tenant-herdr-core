//! What counts as input for the `input_revision` of a read.

use super::*;

#[tokio::test]
async fn held_automatic_answers_are_no_input_but_a_persons_key_among_them_is() {
    let AtTerminal { core, root, id, frames, person, channel } = person_at_terminal();
    core.lock().count_input(id, false);
    let answer = b"\x1b[?62;22c";
    for (key, counts) in [(&b""[..], false), (b"k", true)] {
        let before = core.lock().latest_input(id);
        core.lock().gates.entry(id).or_default().set_busy(true);
        core.viewer_input(&person, channel, answer, true);
        core.viewer_input(&person, channel, key, false);
        assert!(frames.try_recv().is_err(), "held while an agent's input goes in");
        core.lock().flush_held(id);
        let mut sent = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let (kind, to, bytes) = proto::read(&mut frame.as_slice()).unwrap().unwrap();
            assert_eq!((kind, to), (proto::INPUT, id));
            sent.extend(bytes);
        }
        assert_eq!(sent, [answer, key].concat(), "once, in order");
        assert_eq!(core.lock().latest_input(id) != before, counts, "{key:?}");
    }
    core.remove(&mut core.lock(), id);
    assert_eq!(core.lock().latest_input(id), None, "a removed terminal leaves nothing behind");
    drop(core);
    remove_root(&root);
}

#[tokio::test]
async fn output_right_after_an_input_gives_no_revision_within_the_quiet_pause() {
    let AtTerminal { core, root, id, .. } = person_at_terminal();
    {
        let mut st = core.lock();
        st.count_input(id, true);
        core.output(&mut st, id, b"drawn");
        assert!(!crate::input::quiet().is_zero() && !st.screens[&id].dec_mode(2026), "only the pause is left");
        assert_eq!(st.input_revision(id), None);
    }
    drop(core);
    remove_root(&root);
}
