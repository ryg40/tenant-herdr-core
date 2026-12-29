//! Waits on another machine that outlive a dropped line.

use super::*;

pub(super) fn waits(method: &str, params: &Value) -> bool {
    method == "terminal.wait" || (params["wait"] == true && matches!(method, "terminal.run" | "terminal.send"))
}

pub(super) fn line_lost(e: &RpcError) -> bool {
    e.message.starts_with("lost the line")
}

/// Whether a wait that was asked again after a dropped line may have missed what
/// it waits for: text printed in the gap is not sent again, nor is news of a
/// child that an answer lost with the line already told, whatever comes after it.
fn may_have_missed(wait: &Value, result: &Value) -> bool {
    (wait["output"].is_string() && result["reason"] != "output") || wait["children"] == "any"
}

/// A wait there outlives a dropped line: once the line is back it waits
/// again for the same thing, until its own deadline. A run is found again by a
/// label it was started with; its output is read once it is done. `dropped` is set
/// as soon as the line is lost: a caller may stop waiting before there is an answer.
pub(crate) async fn forward_waiting(
    core: &Core,
    m: &Machine,
    method: &str,
    mut params: Value,
    dropped: &AtomicBool,
) -> Result<Value, RpcError> {
    let deadline = tokio::time::Instant::now() + deadline_for(core, method, &params);
    let mark = (method == "terminal.run").then(crate::platform::random_hex);
    if let Some(mark) = &mark {
        params["labels"]["hc.run"] = mark.clone().into();
    }
    let first = match forward_once(core, m, method, params.clone()).await {
        Err(e) if line_lost(&e) && method != "terminal.send" => e,
        done => return done,
    };
    dropped.store(true, Ordering::Relaxed);
    let mut wait = if method == "terminal.wait" { params } else { json!({"caller": params["caller"]}) };
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(first);
        }
        dialed(core, &m.id).await;
        if line(core, m).await.is_err() {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        }
        if wait["terminal"].is_null() {
            let Some(mark) = &mark else { return Err(first) };
            let list = json!({"all": true, "labels": {"hc.run": mark}});
            let found = match forward_once(core, m, "terminal.list", list).await {
                Err(e) if line_lost(&e) => continue,
                found => found.unwrap_or_default(),
            };
            match found["terminals"][0]["address"].as_str().and_then(|a| a.split_once('/')) {
                Some((_, local)) => wait["terminal"] = local.into(),
                None => return Err(first), // it never started there
            }
        }
        wait["timeout"] = deadline.saturating_duration_since(tokio::time::Instant::now()).as_secs_f64().into();
        let mut r = match forward_once(core, m, "terminal.wait", wait.clone()).await {
            Err(e) if line_lost(&e) => continue,
            other => other?,
        };
        if may_have_missed(&wait, &r) {
            r["uncertain"] = true.into();
        }
        if method != "terminal.run" {
            return Ok(r);
        }
        let terminal = &wait["terminal"];
        let mut record = forward_once(core, m, "terminal.get", json!({"terminal": terminal})).await?;
        let read = json!({"terminal": terminal, "lines": crate::api::FINISHED_LINES});
        let text = forward_once(core, m, "terminal.read", read).await.map(|r| r["text"].clone()).unwrap_or_default();
        let id = terminal.as_str().and_then(crate::terminals::parse_id).unwrap_or_default();
        record["wait"] = r;
        record["output"] = crate::api::tail(text.as_str().unwrap_or_default().to_string(), id).into();
        return Ok(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_asked_again_is_uncertain_only_where_the_gap_can_hide_its_answer() {
        let (output, any, all) = (json!({"output": "ready"}), json!({"children": "any"}), json!({"children": "all"}));
        let answer = |ended: bool, reason: &str, children: Value| json!({"terminal": "t1", "ended": ended, "reason": reason, "status": null, "turn": 0, "exit_code": null, "signal": null, "children": children});
        let timeout = answer(false, "timeout", json!([]));
        assert!(may_have_missed(&output, &answer(true, "exit", json!([]))));
        assert!(!may_have_missed(&output, &answer(true, "output", json!([]))));
        // The answer lost with the line may have told of the last child, or of one before this one.
        let none_left = answer(true, "children", json!([]));
        let another = answer(true, "children", json!([answer(true, "exit", json!([]))]));
        for told in [&timeout, &none_left, &another] {
            assert!(may_have_missed(&any, told), "{told}");
            assert!(!may_have_missed(&all, told) && !may_have_missed(&json!({"terminal": "t1"}), told));
        }
    }
}
