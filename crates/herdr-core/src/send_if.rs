//! What a send may require of the program it types into, checked under the state lock as typing starts.
//! Only OSC 7501 facts and the foreground the send itself just read: no program is known by name.

use crate::api::Label;
use crate::rpc::RpcError;
use crate::terminals::Terminal;

/// The `hello` feature of a core that checks every condition: older cores ignore `if_app` and `if_record`.
pub const FEATURE: &str = "send_conditions";

/// Whether `terminal.send` params hold a condition that only a core with [`FEATURE`] checks.
pub fn guarded(params: &serde_json::Value) -> bool {
    params["if"] == "done"
        || !params["if_app"].is_null()
        || params["if_record"].as_object().is_some_and(|r| !r.is_empty())
}

#[derive(Default)]
pub struct SendIf {
    /// The status word, exactly.
    pub state: Option<String>,
    /// The `app` of the status, exactly.
    pub app: Option<String>,
    /// Child records by id, each with exactly this title.
    pub records: Vec<Label>,
}

impl SendIf {
    /// Whether the program must still be in front. `idle` and `working` alone keep their older meaning.
    pub fn looks(&self) -> bool {
        self.app.is_some() || !self.records.is_empty() || self.state.as_deref() == Some("done")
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
