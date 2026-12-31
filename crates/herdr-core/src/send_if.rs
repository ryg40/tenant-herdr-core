//! What a send, type or keys call may require of the program it writes to, checked under the state lock as
//! input starts. Only OSC 7501 facts and the foreground the call itself just read: no program is known by name.

use crate::api::Label;
use crate::rpc::RpcError;
use crate::runtime::State;
use crate::terminals::Terminal;
use std::collections::HashMap;
use std::time::Instant;

/// The `hello` feature of a core that checks every condition: older cores ignore `if_app` and `if_record`.
pub const FEATURE: &str = "send_conditions";
/// The `hello` feature of a core that checks `terminal.keys` conditions: older cores ignore them.
pub const KEYS_FEATURE: &str = "keys_conditions";
/// The `hello` feature of a core that gives `input_revision` with a read and checks it for `terminal.keys`.
pub const INPUT_FEATURE: &str = "input_revision";

/// The latest input to each terminal's program: from people and agents, but not the answers to the program's own
/// queries, which come with its redraws.
pub struct Inputs {
    /// One count for the whole core, so no two terminals share a revision while it runs. It starts at random, so
    /// one from before a restart is very unlikely to come again, and below 2^52: a JSON number is exact up to 2^53.
    latest: u64,
    last: HashMap<u32, Input>,
}

struct Input {
    revision: u64,
    at: Instant,
    /// The terminal's output count as the last input went in that the program should answer on its screen.
    printed: Option<u64>,
}

impl Default for Inputs {
    fn default() -> Self {
        let start = u64::from_str_radix(&crate::platform::random_hex()[..13], 16).expect("hex digits");
        Self { latest: start, last: HashMap::new() }
    }
}

impl Inputs {
    /// The terminal is removed.
    pub fn forget(&mut self, id: u32) {
        self.last.remove(&id);
    }
}

impl State {
    fn printed(&self, id: u32) -> u64 {
        self.output_seq.get(&id).copied().unwrap_or(0)
    }

    /// A new revision for the terminal: a new program, or an input. `draws`: the screen may be old until the program
    /// prints. Without it, an earlier input that still waits for that keeps waiting.
    pub fn count_input(&mut self, id: u32, draws: bool) {
        let earlier = self.inputs.last.get(&id).and_then(|input| input.printed);
        let printed = if draws { Some(self.printed(id)) } else { earlier };
        self.inputs.latest += 1;
        self.inputs.last.insert(id, Input { revision: self.inputs.latest, at: Instant::now(), printed });
    }

    /// The program opened a synchronized redraw and has not closed it.
    fn redrawing(&self, id: u32) -> bool {
        self.screens.get(&id).is_some_and(|s| s.dec_mode(2026))
    }

    /// The revision of the terminal's last input, whatever its screen shows.
    pub fn latest_input(&self, id: u32) -> Option<u64> {
        self.inputs.last.get(&id).map(|input| input.revision)
    }

    /// The revision for a caller that reads the screen under this same lock. None within the quiet pause after the
    /// last input, until output came in after it was queued (a stopped program, or one behind a blocked write,
    /// prints nothing), and while a synchronized redraw is open. Output is no proof that the program handled the
    /// input: it can be older, an echo, a clock, or part of a redraw without that mark.
    pub fn input_revision(&self, id: u32) -> Option<u64> {
        let input = self.inputs.last.get(&id)?;
        let drawn = input.printed.is_none_or(|before| before != self.printed(id));
        (drawn && !self.redrawing(id) && input.at.elapsed() >= crate::input::quiet()).then_some(input.revision)
    }

    /// Queues a person's or an agent's input for the program and counts it; false if no holder takes it.
    pub fn input(&mut self, id: u32, bytes: &[u8]) -> bool {
        let taken = self.link(id).is_some_and(|link| link.input(id, bytes));
        if taken && !bytes.is_empty() {
            self.count_input(id, true);
        }
        taken
    }

    /// Ends an agent's input: the viewer bytes held meanwhile go in, and count only if a person typed among them.
    pub fn flush_held(&mut self, id: u32) -> Vec<u8> {
        let gate = self.gates.entry(id).or_default();
        let human = gate.has_held();
        let held = gate.set_busy(false);
        if human {
            self.input(id, &held);
        } else if let Some(link) = self.link(id) {
            link.input(id, &held);
        }
        held
    }
}

/// Whether `terminal.send` params hold a condition that only a core with [`FEATURE`] checks.
pub fn guarded(params: &serde_json::Value) -> bool {
    params["if"] == "done"
        || !params["if_app"].is_null()
        || params["if_record"].as_object().is_some_and(|r| !r.is_empty())
}

/// The feature a core needs to check the conditions in `terminal.keys` params; None without conditions.
pub fn keys_guarded(params: &serde_json::Value) -> Option<&'static str> {
    // A null revision too: the core refuses it, an older one would press.
    if params.get("if_input_revision").is_some() {
        return Some(INPUT_FEATURE);
    }
    let guarded = !params["if_blocked"].is_null()
        || !params["if_app"].is_null()
        || (!params["if_record"].is_null() && params["if_record"].as_object().is_none_or(|r| !r.is_empty()));
    guarded.then_some(KEYS_FEATURE)
}

fn mismatch(message: String) -> RpcError {
    RpcError::new("status_mismatch", message, "nothing was typed")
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
    /// The `input_revision` of the caller's read, still the latest.
    pub input: Option<u64>,
}

impl SendIf {
    /// Whether the program must still be in front. `idle` and `working` alone keep their older meaning.
    pub fn looks(&self) -> bool {
        self.blocked_kind.is_some()
            || self.app.is_some()
            || !self.records.is_empty()
            || self.state.as_deref() == Some("done")
    }

    /// `status_mismatch` once the terminal got other input than `input` names. No revision comes again, so unlike the
    /// other conditions this one never holds again, and no wait can change the answer.
    pub fn check_input(&self, st: &State, id: u32) -> Result<(), RpcError> {
        if self.input.is_none() || self.input == st.latest_input(id) {
            return Ok(());
        }
        let address = crate::terminals::address(id);
        Err(mismatch(format!(
            "{address} got other input after that read, or the read was of another program or before a core restart"
        )))
    }

    /// `status_mismatch` with what the terminal shows, unless every condition holds.
    pub fn check(&self, st: &State, t: &Terminal) -> Result<(), RpcError> {
        let address = crate::terminals::address(t.id());
        let unmet = |message: String| Err(mismatch(message));
        if self.looks() && crate::platform::foreground_tracks_jobs() {
            if t.foreground.is_none() {
                return unmet(format!("{address}: what runs in front could not be read"));
            }
            if crate::foreground::at_shell(t) {
                return unmet(format!("{address}'s shell is back in front"));
            }
        }
        self.check_input(st, t.id())?;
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
