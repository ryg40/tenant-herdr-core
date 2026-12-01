//! What a send, type or keys call may require of the program it writes to, checked under the state lock as
//! input starts. Only OSC 7501 facts and the foreground the call itself just read: no program is known by name.

use crate::api::Label;
use crate::rpc::RpcError;
use crate::terminals::Terminal;

/// The `hello` feature of a core that checks every condition: older cores ignore `if_app` and `if_record`.
pub const FEATURE: &str = "send_conditions";
/// The `hello` feature of a core that checks `terminal.keys` conditions: older cores ignore them.
pub const KEYS_FEATURE: &str = "keys_conditions";

/// Whether `terminal.send` params hold a condition that only a core with [`FEATURE`] checks.
pub fn guarded(params: &serde_json::Value) -> bool {
    params["if"] == "done"
        || !params["if_app"].is_null()
        || params["if_record"].as_object().is_some_and(|r| !r.is_empty())
}

/// Whether `terminal.keys` params hold a condition that only a core with [`KEYS_FEATURE`] checks.
pub fn keys_guarded(params: &serde_json::Value) -> bool {
    !params["if_blocked"].is_null()
        || !params["if_app"].is_null()
        || (!params["if_record"].is_null() && params["if_record"].as_object().is_none_or(|r| !r.is_empty()))
}

#[derive(Default)]
pub struct SendIf {
    /// The status word, exactly.
    pub state: Option<String>,
    /// Blocked status with this exact kind (OSC 7501 `state=blocked` and `kind`).
    pub blocked_kind: Option<String>,
    /// The `app` of the status, exactly.
    pub app: Option<String>,
    /// Child records by id, each with exactly this title.
    pub records: Vec<Label>,
}

impl SendIf {
    /// Whether the program must still be in front. `idle` and `working` alone keep their older meaning.
    pub fn looks(&self) -> bool {
        self.blocked_kind.is_some()
            || self.app.is_some()
            || !self.records.is_empty()
            || self.state.as_deref() == Some("done")
    }

    /// `status_mismatch` with what the terminal shows, unless every condition holds.
    pub fn check(&self, t: &Terminal) -> Result<(), RpcError> {
        let address = crate::terminals::address(t.id());
        let unmet = |message: String| Err(RpcError::new("status_mismatch", message, "nothing was typed"));
        if self.looks() && crate::platform::foreground_tracks_jobs() {
            if t.foreground.is_none() {
                return unmet(format!("{address}: what runs in front could not be read"));
            }
            if crate::foreground::at_shell(t) {
                return unmet(format!("{address}'s shell is back in front"));
            }
        }
        let status = t.status.as_ref();
        let word = status.map(|s| s.state.as_str());
        if let Some(want) = &self.state
            && word != Some(want.as_str())
        {
            return unmet(format!("{address} is {}, not {want}", word.unwrap_or("silent")));
        }
        if let Some(want) = &self.blocked_kind {
            let kind = status.and_then(|s| s.kind.as_deref()).filter(|k| !k.is_empty());
            if word != Some("blocked") || kind != Some(want.as_str()) {
                let actual = match (word, kind) {
                    (Some("blocked"), Some(k)) => format!("blocked ({k})"),
                    (Some("blocked"), None) => "blocked".into(),
                    (Some(w), _) => w.into(),
                    (None, _) => "silent".into(),
                };
                return unmet(format!("{address} is {actual}, not blocked ({want})"));
            }
        }
        let app = status.map(|s| s.app.as_str()).filter(|app| !app.is_empty());
        if let Some(want) = &self.app
            && app != Some(want.as_str())
        {
            return unmet(format!("{address}'s app is {}, not {want}", app.unwrap_or("not named")));
        }
        for Label(id, want) in &self.records {
            match t.records.get(id) {
                None => return unmet(format!("{address} has no record {id}")),
                Some(record) if record.title != *want => {
                    return unmet(format!("{address}'s record {id} has title {:?}, not {want:?}", record.title));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}
