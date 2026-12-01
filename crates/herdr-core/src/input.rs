//! Input from agents: one queue per terminal, so send, keys and interrupt
//! never interleave with each other, and never with a person typing.

use crate::api::HoldReason;
use crate::holder_proto as proto;
use crate::rpc::RpcError;
use crate::runtime::{Core, State};
use crate::send_if::SendIf;
use crate::terminals::Terminal;
use std::time::{Duration, Instant};

/// The `hello` feature of a core with `terminal.type`: text with no Enter, held as a draft.
pub const TYPE_FEATURE: &str = "type_draft";
/// Pause between the paste and Enter, so the program sees them apart.
pub const PASTE_GAP: Duration = Duration::from_millis(200);
/// Pause between keys, so ESC then x isn't read as alt+x.
const KEY_GAP: Duration = Duration::from_millis(30);
/// A program whose output stopped this long ago has finished drawing (`ready: quiet`).
pub const OUTPUT_SETTLE: Duration = Duration::from_millis(800);
/// How long after start an agent may still be setting itself up.
const STARTUP_MS: u64 = 10_000;
/// The longest a send waits for a starting agent to settle.
const SETTLE_MAX: Duration = Duration::from_secs(5);

pub use draft::{Gate, SavedGate, Staged};

pub enum Step {
    FirstTask(Vec<u8>),
    Write(Vec<u8>),
    Pause(Duration),
    EndDraft(Vec<u8>),
    /// Text with no Enter that holds the input as a draft (`terminal.type`).
    Draft(Vec<u8>),
}

pub(crate) fn env_ms(var: &str, default: u64) -> Duration {
    Duration::from_millis(std::env::var(var).ok().and_then(|v| v.parse().ok()).unwrap_or(default))
}

/// How long a person must have stopped typing before an agent's send goes in.
pub fn quiet() -> Duration {
    env_ms("HC_QUIET_MS", 3000)
}

pub(crate) fn default_draft_timeout() -> Duration {
    env_ms("HC_DRAFT_MS", 60_000)
}

pub(crate) fn draft_timeout(config: &std::path::Path) -> Duration {
    crate::config::delivery(config).draft_wait.unwrap_or_else(default_draft_timeout)
}

/// How long `send` watches for the program to start working.
fn started_window() -> Duration {
    env_ms("HC_STARTED_MS", 5000)
}

fn working(t: &Terminal) -> bool {
    t.status.as_ref().is_some_and(|s| s.state == "working")
}

fn state_word(t: &Terminal) -> Option<String> {
    t.status.as_ref().map(|s| s.state.clone())
}

/// `blocked` unless `force`: typing would answer its dialog.
fn refuse_blocked(t: &Terminal, force: bool) -> Result<(), RpcError> {
    let Some(status) = t.status.as_ref().filter(|s| s.state == "blocked" && !force) else { return Ok(()) };
    let address = crate::terminals::address(t.id());
    Err(RpcError::new(
        "blocked",
        format!("{address} is blocked ({})", status.kind.as_deref().unwrap_or("waiting")),
        format!("typing would answer its dialog; read its screen first (hc read {address}), or --force"),
    ))
}

/// A send, note or submitting key hit text that `terminal.type` left and nobody sent or released.
fn draft_held(id: u32) -> RpcError {
    let address = crate::terminals::address(id);
    RpcError::new(
        "draft_held",
        format!("{address}'s input holds text that hc type typed, and nobody sent or released it"),
        format!(
            "nothing was typed; it goes in once a person presses Enter or you run hc type --release {address} (see hc read {address})"
        ),
    )
}

fn unreachable_terminal(id: u32) -> RpcError {
    let address = crate::terminals::address(id);
    RpcError::new(
        "unavailable",
        format!("{address} cannot be reached right now"),
        format!("nothing was typed; check hc get {address}, then retry"),
    )
}

/// A paste the way a terminal sends one: bracketed when the program asked.
pub fn paste(bracketed: bool, text: &str) -> Vec<u8> {
    let text = text.replace("\x1b[201~", "");
    if bracketed { format!("\x1b[200~{text}\x1b[201~").into_bytes() } else { text.into_bytes() }
}

pub struct Sent {
    pub status: Option<String>,
    pub turn: u64,
    /// Whether it went `working` soon after; None when it never reports status.
    pub started: Option<bool>,
    /// From taking the send to typing it.
    pub held_ms: u64,
    pub hold_reason: Option<HoldReason>,
}

/// The time an input spent in each wait before it typed.
#[derive(Default)]
pub struct Held(Vec<(HoldReason, Duration)>);

impl Held {
    fn add(&mut self, why: HoldReason, time: Duration) {
        match self.0.iter_mut().find(|(w, _)| *w == why) {
            Some((_, total)) => *total += time,
            None => self.0.push((why, time)),
        }
    }

    /// The wait that took the largest part; None when nothing waited.
    fn reason(&self) -> Option<HoldReason> {
        self.0.iter().max_by_key(|(_, time)| *time).map(|(why, _)| *why)
    }
}

/// A turn of `lock`; the time spent behind others counts as `queue`.
async fn queued<'a>(lock: &'a tokio::sync::Mutex<()>, held: &mut Held) -> tokio::sync::MutexGuard<'a, ()> {
    if let Ok(turn) = lock.try_lock() {
        return turn;
    }
    let at = Instant::now();
    let turn = lock.lock().await;
    held.add(HoldReason::Queue, at.elapsed());
    turn
}

async fn sleep(time: Duration, why: HoldReason, held: &mut Held) {
    let at = Instant::now();
    tokio::time::sleep(time).await;
    held.add(why, at.elapsed());
}

pub enum Interrupted {
    Stopped,
    Exited,
    StillWorking,
    Unknown,
}

impl Core {
    /// Types `steps` (built by `prepare` from the live state) into terminal `id`.
    /// `quiet`: how long a person must have stopped typing first.
    /// `submits`: also wait for their unfinished draft, releasing immediately on send/clear.
    /// `hold` false: wait for neither, only for the short gap after their Enter or clear.
    /// `look`: read what runs in front just before the state lock, so `prepare` sees it fresh.
    /// `held` gets the time of each wait.
    #[allow(clippy::too_many_arguments)]
    pub async fn type_in<T>(
        &self,
        id: u32,
        quiet: Duration,
        submits: bool,
        hold: bool,
        look: bool,
        held: &mut Held,
        prepare: impl FnOnce(&State, &Terminal) -> Result<(T, Vec<Step>), RpcError>,
    ) -> Result<T, RpcError> {
        let (quiet, draft) = if hold { (quiet, draft_timeout(&self.paths.config)) } else { Default::default() };
        let since = Instant::now();
        // Text that `terminal.type` left holds submitting input past `draft`: then it fails, and the text stays held.
        let wait = |st: &State| match st.gates.get(&id) {
            Some(g) if submits && st.reg.terminals.get(&id).is_some_and(|t| t.is_live() && g.staged(t)) => {
                let left = draft.saturating_sub(since.elapsed());
                if left.is_zero() { Err(draft_held(id)) } else { Ok((left, HoldReason::Draft)) }
            }
            Some(g) => Ok(g.hold(quiet, submits, draft)),
            None => Ok((Duration::ZERO, HoldReason::Quiet)),
        };
        let queue = self.lock().queues.entry(id).or_default().clone();
        let sends = self.lock().sends.entry(id).or_default().clone();
        let _send_turn = if submits { Some(queued(&sends, held).await) } else { None };
        let (out, steps, _turn) = 'waiting: loop {
            if submits {
                loop {
                    crate::server::check_cancelled()?;
                    let (left, why) = wait(&self.lock())?;
                    if left.is_zero() || !self.lock().reg.terminals.get(&id).is_some_and(|t| t.is_live()) {
                        break;
                    }
                    sleep(left.min(Duration::from_millis(25)), why, held).await;
                }
            }
            let turn = queued(&queue, held).await;
            loop {
                crate::server::check_cancelled()?;
                let front = if look { Some(self.read_foreground(id).await) } else { None };
                if look {
                    crate::server::check_cancelled()?; // the caller can leave during that read
                }
                let (left, why) = {
                    let mut st = self.lock();
                    if let Some(now) = front {
                        self.set_foreground(&mut st, id, now);
                    }
                    let t = st.reg.terminals.get(&id).filter(|t| t.is_live()).ok_or_else(|| {
                        RpcError::new(
                            "finished",
                            format!("{} has finished", crate::terminals::address(id)),
                            format!("hc read {}", crate::terminals::address(id)),
                        )
                    })?;
                    t.check_program()?;
                    let (left, why) = wait(&st)?;
                    if left.is_zero() {
                        let (out, mut steps) = prepare(&st, t)?;
                        if matches!(steps.first(), Some(Step::Draft(_))) {
                            let Step::Draft(bytes) = steps.remove(0) else { unreachable!() };
                            let into = Staged::of(t);
                            let Some(link) = st.link(id) else {
                                return Err(unreachable_terminal(id));
                            };
                            if !link.try_send(&proto::frame(proto::INPUT, id, &bytes)) {
                                return Err(unreachable_terminal(id));
                            }
                            let gate = st.gates.entry(id).or_default();
                            gate.busy = true;
                            gate.esc = false;
                            gate.stale = true;
                            gate.stage(into);
                            break 'waiting (out, steps, turn);
                        }
                        let gate = st.gates.entry(id).or_default();
                        gate.busy = true;
                        gate.esc = false;
                        gate.stale = true;
                        let ends_draft = steps.iter().any(|step| matches!(step, Step::EndDraft(_)));
                        if submits || ends_draft {
                            gate.draft = 0;
                            gate.reply = None;
                        }
                        if ends_draft {
                            gate.draft_ended = true;
                        }
                        // The first frame is queued under the lock of the check: no report comes between.
                        if !matches!(steps.first(), None | Some(Step::Pause(_))) {
                            self.write(&mut st, id, steps.remove(0));
                        }
                        break 'waiting (out, steps, turn);
                    }
                    (left, why)
                };
                if submits {
                    drop(turn);
                    continue 'waiting;
                }
                sleep(left.min(Duration::from_millis(25)), why, held).await;
            }
        };
        for step in steps {
            match step {
                Step::Pause(d) => tokio::time::sleep(d).await,
                step => {
                    let mut st = self.lock();
                    self.write(&mut st, id, step);
                }
            }
        }
        let mut st = self.lock();
        let gate = st.gates.entry(id).or_default();
        let held = gate.set_busy(false);
        if let Some(link) = st.link(id) {
            link.input(id, &held);
        }
        Ok(out)
    }

    /// Puts a step's bytes in the queue of the holder that runs terminal `id`.
    fn write(&self, st: &mut State, id: u32, step: Step) {
        match step {
            Step::FirstTask(bytes) => {
                if st.link(id).is_some() {
                    if let Some(t) = st.reg.terminals.get_mut(&id) {
                        t.first_task_turn = Some(t.turn);
                    }
                    st.link(id).expect("delivery link").input(id, &bytes);
                    self.save(st);
                    self.changed.notify_waiters();
                }
            }
            Step::Write(bytes) | Step::EndDraft(bytes) => {
                if let Some(link) = st.link(id) {
                    link.input(id, &bytes);
                }
            }
            Step::Pause(_) | Step::Draft(_) => {}
        }
    }

    /// Paste + Enter, after a person has paused typing (at once with `no_draft_wait`).
    /// Refuses a blocked program (typing would answer its dialog) unless `force`,
    /// and a program that does not meet `only_if` as typing starts.
    pub async fn send(
        &self,
        id: u32,
        text: &str,
        force: bool,
        only_if: SendIf,
        no_draft_wait: bool,
    ) -> Result<Sent, RpcError> {
        self.send_message(id, text, force, only_if, false, no_draft_wait).await
    }

    pub(crate) async fn send_first_task(&self, id: u32, text: &str) -> Result<Sent, RpcError> {
        self.send_message(id, text, false, SendIf::default(), true, false).await
    }

    async fn send_message(
        &self,
        id: u32,
        text: &str,
        force: bool,
        only_if: SendIf,
        first_task: bool,
        no_draft_wait: bool,
    ) -> Result<Sent, RpcError> {
        let since = Instant::now();
        let mut held = Held::default();
        if let Some(t) = self.lock().reg.terminals.get(&id) {
            t.check_program()?;
        }
        if self.lock().gates.get(&id).is_some_and(Gate::has_staged) {
            let front = self.read_foreground(id).await;
            self.set_foreground(&mut self.lock(), id, front);
        }
        self.settle(id, &mut held).await?;
        let (status, turn, reported, held_ms) = self
            .type_in(id, quiet(), true, !no_draft_wait, only_if.looks(), &mut held, |st, t| {
                let word = state_word(t);
                refuse_blocked(t, force)?;
                only_if.check(t)?;
                let screen = st.screens.get(&id).expect("live terminal has a screen");
                // A template may say how its agent submits (default: Enter after 200 ms).
                let submit = match &t.submit {
                    Some(key) => crate::keys::encode(screen, key)?,
                    None => b"\r".to_vec(),
                };
                let gap = t.paste_gap_ms.map_or(PASTE_GAP, Duration::from_millis);
                let bytes = paste(screen.dec_mode(2004), text);
                let paste = if first_task { Step::FirstTask(bytes) } else { Step::Write(bytes) };
                let steps = vec![paste, Step::Pause(gap), Step::Write(submit)];
                let held_ms = since.elapsed().as_millis().min(u64::MAX as u128) as u64;
                Ok(((word, t.turn, t.reported, held_ms), steps))
            })
            .await?;
        let started = if reported {
            let went =
                |st: &State| st.reg.terminals.get(&id).is_none_or(|t| t.turn > turn || working(t) || !t.is_live());
            self.wait_for(started_window(), went).await;
            let st = self.lock();
            Some(st.reg.terminals.get(&id).is_some_and(|t| t.turn > turn || working(t)))
        } else {
            None
        };
        Ok(Sent { status, turn, started, held_ms, hold_reason: held.reason() })
    }

    /// A starting agent can report before it is ready for a paste (Pi swaps its
    /// input box right after its first report and drops a paste in flight):
    /// in its first seconds, wait until its screen has been still a moment.
    async fn settle(&self, id: u32, held: &mut Held) -> Result<(), RpcError> {
        let deadline = Instant::now() + SETTLE_MAX;
        let mut waited = Duration::ZERO;
        loop {
            crate::server::check_cancelled()?;
            let ready = {
                let st = self.lock();
                let age = st
                    .reg
                    .terminals
                    .get(&id)
                    .map(|t| Duration::from_millis(crate::runtime::now_ms().saturating_sub(t.created_ms)));
                age.is_none_or(|age| {
                    age >= Duration::from_millis(STARTUP_MS)
                        || st.last_output.get(&id).map_or(age, Instant::elapsed) >= env_ms("HC_SETTLE_MS", 800)
                })
            };
            if ready {
                if !waited.is_zero() {
                    held.add(HoldReason::Settle, waited);
                }
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(RpcError::new(
                    "unavailable",
                    format!("{} is still starting: its output has not settled", crate::terminals::address(id)),
                    format!("nothing was typed; check hc read {}, then retry", crate::terminals::address(id)),
                ));
            }
            let at = Instant::now();
            tokio::time::sleep(Duration::from_millis(50)).await;
            waited += at.elapsed();
        }
    }

    /// Named keys, after a person has paused typing. Checks `only_if` under the lock as the first key goes out,
    /// then refuses unknown keys (`invalid_params`) and Enter while a `terminal.type` draft is held (`draft_held`).
    pub async fn keys(&self, id: u32, names: &[String], only_if: SendIf) -> Result<(Option<String>, u64), RpcError> {
        let look = only_if.looks() || self.lock().gates.get(&id).is_some_and(Gate::has_staged);
        self.type_in(id, quiet(), false, true, look, &mut Held::default(), |st, t| {
            only_if.check(t)?;
            let screen = st.screens.get(&id).expect("live terminal has a screen");
            let staged = st.gates.get(&id).is_some_and(|g| g.staged(t));
            let mut steps = Vec::new();
            for name in names {
                let bytes = crate::keys::encode(screen, name)?;
                if staged && draft::submits_key(name, &bytes) {
                    return Err(draft_held(id));
                }
                let mut key = Gate::default();
                key.track(&bytes, None);
                steps.push(if key.draft_ended { Step::EndDraft(bytes) } else { Step::Write(bytes) });
                steps.push(Step::Pause(KEY_GAP));
            }
            Ok(((state_word(t), t.turn), steps))
        })
        .await
    }

    /// Explicitly ends a held draft left by `terminal.type`, typing nothing, and reports whether one was active.
    pub async fn release_draft(&self, id: u32) -> Result<crate::api::TypeResult, RpcError> {
        crate::server::check_cancelled()?;
        let finished = || {
            RpcError::new(
                "finished",
                format!("{} has finished", crate::terminals::address(id)),
                format!("hc read {}", crate::terminals::address(id)),
            )
        };
        let look = {
            let st = self.lock();
            if !st.reg.terminals.get(&id).is_some_and(Terminal::is_live) {
                return Err(finished());
            }
            st.gates.get(&id).is_some_and(Gate::has_staged)
        };
        if look {
            let front = self.read_foreground(id).await;
            crate::server::check_cancelled()?;
            self.set_foreground(&mut self.lock(), id, front);
        }
        crate::server::check_cancelled()?;
        let mut st = self.lock();
        let State { reg, gates, .. } = &mut *st;
        let t = reg.terminals.get(&id).filter(|t| t.is_live()).ok_or_else(finished)?;
        let (status, turn) = (state_word(t), t.turn);
        let released = gates.get_mut(&id).is_some_and(|g| g.release(t));
        Ok(crate::api::TypeResult { status, turn, held_ms: 0, hold_reason: None, released: Some(released) })
    }

    /// Text with no Enter, pasted after a person has paused typing, as a draft that holds sends, notes and Enter
    /// keys until a person presses Enter, its program ends, or it is explicitly released. Refuses a control
    /// character; then, as `send` does as typing starts, a blocked program unless `force` and a program that does
    /// not meet `only_if`; then a draft it typed that is still held.
    pub async fn type_text(
        &self,
        id: u32,
        text: &str,
        force: bool,
        only_if: SendIf,
    ) -> Result<crate::api::TypeResult, RpcError> {
        let hint = "hc type types one line of plain text with no Enter; press keys with hc keys";
        if let Some(c) = text.chars().find(|c| c.is_control()) {
            return Err(
                RpcError::invalid_params(format!("text has a control character (U+{:04X})", c as u32)).with_hint(hint)
            );
        }
        if text.is_empty() {
            return Err(RpcError::invalid_params("no text to type").with_hint(hint));
        }
        let since = Instant::now();
        let mut held = Held::default();
        if let Some(t) = self.lock().reg.terminals.get(&id) {
            t.check_program()?;
        }
        self.settle(id, &mut held).await?;
        // A fresh look at what runs in front: whether the text goes past the terminal's shell decides what ends it.
        let (status, turn, held_ms) = self
            .type_in(id, quiet(), false, true, true, &mut held, |st, t| {
                refuse_blocked(t, force)?;
                only_if.check(t)?;
                if st.gates.get(&id).is_some_and(|g| g.staged(t)) {
                    let address = crate::terminals::address(id);
                    return Err(RpcError::new(
                        "draft_present",
                        format!("{address}'s input still holds text that hc type typed"),
                        format!(
                            "nothing was typed; a person presses Enter or you run hc type --release {address} first (see hc read {address})"
                        ),
                    ));
                }
                let screen = st.screens.get(&id).expect("live terminal has a screen");
                let steps = vec![Step::Draft(paste(screen.dec_mode(2004), text))];
                let held_ms = since.elapsed().as_millis().min(u64::MAX as u128) as u64;
                Ok(((state_word(t), t.turn, held_ms), steps))
            })
            .await?;
        Ok(crate::api::TypeResult { status, turn, held_ms, hold_reason: held.reason(), released: None })
    }

    /// Esc for programs that report status, else ctrl+c; then watch what happens.
    pub async fn interrupt(&self, id: u32, timeout: Duration) -> Result<(Interrupted, String), RpcError> {
        let (reported, pid) = {
            let st = self.lock();
            let t = st.reg.terminals.get(&id).ok_or_else(|| RpcError::new("not_found", "terminal removed", ""))?;
            t.check_program()?;
            (t.reported, t.pid.unwrap_or(0) as i32)
        };
        let before = if reported { -1 } else { self.foreground(id).await };
        let look = self.lock().gates.get(&id).is_some_and(Gate::has_staged);
        let key = self
            .type_in(id, Duration::ZERO, false, true, look, &mut Held::default(), |st, t| {
                let default = if reported { "esc" } else { "ctrl+c" };
                let key = t.stop.clone().unwrap_or_else(|| default.into());
                let screen = st.screens.get(&id).expect("live terminal has a screen");
                let bytes = crate::keys::encode(screen, &key)?;
                if st.gates.get(&id).is_some_and(|g| g.staged(t)) && draft::submits_key(&key, &bytes) {
                    return Err(draft_held(id));
                }
                Ok((key, vec![Step::Write(bytes)]))
            })
            .await?;
        let live = |st: &State| st.reg.terminals.get(&id).is_some_and(|t| t.is_live());
        if reported {
            let settled = |st: &State| st.reg.terminals.get(&id).is_none_or(|t| !t.is_live() || !working(t));
            self.wait_for(timeout, settled).await;
            let st = self.lock();
            let outcome = match st.reg.terminals.get(&id) {
                Some(t) if !t.is_live() => Interrupted::Exited,
                Some(t) if working(t) => Interrupted::StillWorking,
                _ => Interrupted::Stopped,
            };
            return Ok((outcome, key));
        }
        // No status reports: a shell that gets the terminal back has stopped its job.
        let deadline = Instant::now() + timeout;
        loop {
            if !live(&self.lock()) {
                return Ok((Interrupted::Exited, key));
            }
            if before != pid && self.foreground(id).await == pid {
                return Ok((Interrupted::Stopped, key));
            }
            if Instant::now() >= deadline {
                return Ok((Interrupted::Unknown, key));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The process group in the foreground of terminal `id`, or -1.
    pub(crate) async fn foreground(&self, id: u32) -> i32 {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut st = self.lock();
            let Some(link) = st.link(id) else { return -1 };
            if !link.try_send(&proto::frame(proto::FOREGROUND, id, &[])) {
                return -1;
            }
            st.foreground.entry(id).or_default().push(tx);
        }
        tokio::time::timeout(Duration::from_secs(1), rx).await.ok().and_then(Result::ok).unwrap_or(-1)
    }
}

mod draft;

#[cfg(test)]
mod tests;
