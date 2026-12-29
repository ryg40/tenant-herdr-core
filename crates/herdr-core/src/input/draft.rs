//! How a person's keys change the draft count of a [`Gate`]: legacy bytes, pastes, kitty and win32 key
//! records, terminal replies typed by a viewer, and the staged hold of `terminal.type`.

use super::PASTE_GAP;
use crate::api::HoldReason;
use crate::terminals::Terminal;
use crate::wire::Conn;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum ReplyKind {
    StOnly,
    OscStart,
    OscCode,
    OscBody,
}

pub(super) struct ReplyStart {
    kind: ReplyKind,
    draft: usize,
    draft_ended: bool,
}

/// A person's typing, as it affects agent input to one terminal.
#[derive(Default)]
pub struct Gate {
    pub(super) last_human: Option<Instant>,
    /// An agent's input is going in right now: viewer input waits.
    pub(super) busy: bool,
    held: Vec<u8>,
    held_human: bool,
    pub(super) draft: usize,
    pub(super) pasting: bool,
    sequence: Vec<u8>,
    pub(super) draft_ended: bool,
    /// The last key was an encoded Esc press: another one empties the draft (Esc Esc clears many agents' prompts).
    /// A legacy ESC byte also starts sequences and Alt chords, so it never counts.
    pub(super) esc: bool,
    /// A write, a reply, another viewer or a restore came inside the open sequence: its tail is no Esc press.
    pub(super) stale: bool,
    // A reply can undo provisional typing only within one viewer stream.
    // The reply and its source expire when the core restarts.
    pub(super) reply: Option<ReplyStart>,
    viewer: Option<(Weak<Conn>, u32)>,
    /// Text `terminal.type` left in the input: no send, note or Enter key goes in until a person presses Enter,
    /// its program ends, or it is explicitly released.
    staged: Option<Staged>,
    /// The hold of text about to go out: saved first, so no crash leaves the text without it.
    pub(super) staging: Option<Staged>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct SavedGate {
    last_human_ms: u64,
    #[serde(default)]
    held: Vec<u8>,
    #[serde(default)]
    held_human: bool,
    draft: usize,
    pasting: bool,
    sequence: Vec<u8>,
    draft_ended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    staged: Option<Staged>,
}

/// The program instance that text typed by `terminal.type` went into: the hold ends with it.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Staged {
    pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_ms: Option<u64>,
    /// Typed past the terminal's own shell (and the foreground was readable): that shell back in front ends it.
    #[serde(default)]
    past_shell: bool,
}

impl Staged {
    pub(crate) fn of(t: &Terminal) -> Self {
        Staged {
            pid: t.pid,
            started_ms: t.program_started_ms,
            past_shell: crate::platform::foreground_tracks_jobs()
                && t.foreground.is_some()
                && !crate::foreground::at_shell(t),
        }
    }
}

/// Whether a named key (or its encoded bytes) can submit a held draft.
pub(super) fn submits_key(spec: &str, bytes: &[u8]) -> bool {
    let base = spec.rsplit('+').next().unwrap_or(spec);
    base.eq_ignore_ascii_case("enter")
        || base.eq_ignore_ascii_case("return")
        || bytes.iter().any(|b| matches!(b, b'\r' | b'\n'))
        || Gate::is_enter(bytes)
}

impl Gate {
    pub fn snapshot(&self) -> Option<SavedGate> {
        if self.last_human.is_none() && self.held.is_empty() && self.staged.is_none() {
            return None;
        }
        Some(SavedGate {
            last_human_ms: self.last_human.map_or(0, |at| {
                let elapsed = at.elapsed().as_millis().min(u64::MAX as u128) as u64;
                crate::runtime::now_ms().saturating_sub(elapsed)
            }),
            held: self.held.clone(),
            held_human: self.held_human,
            draft: self.draft,
            pasting: self.pasting,
            sequence: self.sequence.clone(),
            draft_ended: self.draft_ended,
            staged: self.staged,
        })
    }

    pub fn restore(saved: SavedGate) -> Self {
        let elapsed = Duration::from_millis(crate::runtime::now_ms().saturating_sub(saved.last_human_ms));
        Self {
            last_human: (saved.last_human_ms != 0).then(|| Instant::now().checked_sub(elapsed)).flatten(),
            held: saved.held,
            held_human: saved.held_human,
            draft: saved.draft,
            pasting: saved.pasting,
            sequence: saved.sequence,
            draft_ended: saved.draft_ended,
            staged: saved.staged,
            stale: true,
            ..Self::default()
        }
    }

    /// Submitting input also waits for the draft, bounded since the last human key.
    /// With the wait comes its name: past the quiet pause only a draft holds.
    pub(super) fn hold(&self, quiet: Duration, submits: bool, draft: Duration) -> (Duration, HoldReason) {
        let Some(at) = self.last_human else { return (Duration::ZERO, HoldReason::Quiet) };
        let age = at.elapsed();
        if submits && self.draft_ended {
            return (PASTE_GAP.saturating_sub(age), HoldReason::Gap);
        }
        let hold = if submits && self.draft > 0 { quiet.max(draft) } else { quiet };
        (hold.saturating_sub(age), if age >= quiet { HoldReason::Draft } else { HoldReason::Quiet })
    }

    #[cfg(test)]
    pub(super) fn wait(&self, quiet: Duration, submits: bool, draft: Duration) -> Duration {
        self.hold(quiet, submits, draft).0
    }

    #[cfg(test)]
    pub(crate) fn age(&mut self, by: Duration) {
        self.last_human = self.last_human.and_then(|at| at.checked_sub(by));
    }

    /// A person pressed keys while an agent's input was going in.
    pub fn has_held(&self) -> bool {
        self.held_human
    }

    /// Starts or ends an agent's input; ending returns the viewer bytes held meanwhile.
    pub fn set_busy(&mut self, busy: bool) -> Vec<u8> {
        self.busy = busy;
        if busy {
            Vec::new()
        } else {
            self.held_human = false;
            std::mem::take(&mut self.held)
        }
    }

    /// The core wrote `bytes` to the terminal itself: they cut an open record, and no Esc pair spans them.
    pub(crate) fn wrote(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.esc = false;
            self.stale = true;
        }
    }

    /// Viewer bytes: straight through, or held while an agent types.
    /// Only human input resets the quiet period.
    pub fn viewer(&mut self, bytes: &[u8], human: bool) -> Vec<u8> {
        self.viewer_from(bytes, human, None)
    }

    pub(crate) fn viewer_from(&mut self, bytes: &[u8], human: bool, viewer: Option<(&Arc<Conn>, u32)>) -> Vec<u8> {
        if human {
            self.last_human = Some(Instant::now());
            self.track(bytes, viewer);
        } else {
            self.wrote(bytes);
        }
        if self.busy {
            self.held_human |= human && !bytes.is_empty();
            self.held.extend_from_slice(bytes);
            Vec::new()
        } else {
            bytes.to_vec()
        }
    }
    /// `terminal.type` left text in `into`: sends, notes and Enter keys wait or fail until Enter, program end, or release.
    pub(crate) fn stage(&mut self, into: Staged) {
        self.draft_ended = false;
        self.reply = None;
        self.staged = Some(into);
        self.staging = None;
    }

    /// The hold a crash must keep.
    pub(crate) fn saved_hold(&self) -> Option<Staged> {
        self.staged.or(self.staging)
    }

    /// Whether a hold of `terminal.type` is active on `t` (its input can be empty): nobody pressed Enter or released it,
    /// its program instance still runs, and when typed past the terminal's shell, that shell is not back in front.
    pub(crate) fn staged(&self, t: &Terminal) -> bool {
        t.is_live()
            && !t.program_lost()
            && self.staged.is_some_and(|s| {
                s.pid == t.pid
                    && s.started_ms == t.program_started_ms
                    && (!s.past_shell || !crate::foreground::at_shell(t))
            })
    }

    pub(crate) fn has_staged(&self) -> bool {
        self.staged.is_some()
    }

    /// Ends any staged hold on program loss or replacement.
    pub(crate) fn clear_staged(&mut self) {
        self.staged = None;
    }

    /// Explicitly ends a staged hold and reports whether one was active.
    pub(crate) fn release(&mut self, t: &Terminal) -> bool {
        let had = self.staged(t);
        self.staged = None;
        if had {
            self.draft = 0;
            self.reply = None;
        }
        had
    }

    /// Ends a typed draft that no longer holds `t`, so a program that comes to the front later does not bring it back.
    /// True when it ended one.
    pub(crate) fn forget_stale(&mut self, t: &Terminal) -> bool {
        !self.staged(t) && self.staged.take().is_some()
    }

    /// Whether `bytes` carries a plain Enter press as the draft gate parses viewer input.
    pub(super) fn is_enter(bytes: &[u8]) -> bool {
        let mut g = Gate { staged: Some(Staged::default()), ..Gate::default() };
        g.track(bytes, None);
        g.staged.is_none()
    }

    fn key(&mut self, code: u32, modifiers: u32) {
        self.draft_ended = false;
        self.esc = false;
        let modifiers = modifiers.saturating_sub(1) & !0xc0;
        match (code, modifiers + 1) {
            (13, 1) => {
                self.draft = 0;
                self.draft_ended = true;
                self.staged = None;
            }
            (3 | 21, 1) | (99 | 117, 5) => {
                self.draft = 0;
                self.draft_ended = true;
            }
            (8 | 127, 1) => self.draft = self.draft.saturating_sub(1),
            (32..=0x10ffff, 1 | 2)
                if char::from_u32(code).is_some_and(|c| !c.is_control()) && !(57344..=63743).contains(&code) =>
            {
                self.draft = self.draft.saturating_add(1);
            }
            _ => {}
        }
    }

    /// An encoded plain Esc. The second press in a row empties the count but ends no draft: a send still waits
    /// the quiet pause. A repeat changes nothing.
    fn esc_key(&mut self, after_esc: bool, press: bool) {
        self.draft_ended = false;
        self.esc = after_esc || press;
        if after_esc && press {
            self.draft = 0;
        }
    }

    /// Common CSI-u and Win32 press forms; other terminal sequences type no text.
    fn escape(&mut self) {
        // Every sequence ends the Esc state except an Esc press or repeat; a release or key-up puts it back.
        let fresh = !std::mem::take(&mut self.stale);
        let after_esc = std::mem::take(&mut self.esc) && fresh;
        let seq = &self.sequence;
        if seq == b"\x1b[200~" {
            self.pasting = true;
        } else if seq.starts_with(b"\x1b[") && seq.ends_with(b"_") {
            let Ok(body) = std::str::from_utf8(&seq[2..seq.len() - 1]) else { return };
            // Omitted fields default to zero, the repeat count to one.
            let mut params = [0, 0, 0, 0, 0, 1];
            let mut fields = body.split(';');
            for (param, field) in params.iter_mut().zip(&mut fields) {
                if !field.is_empty() {
                    let Ok(value) = field.parse::<u32>() else { return };
                    *param = value;
                }
            }
            if fields.next().is_some() {
                return;
            }
            let [key, scan, code, down, control, repeat] = &params;
            // A Windows key record: WORD fields, key-down 0 or 1, a repeat count of 1 or more.
            let record = [key, scan, code, repeat].iter().all(|v| **v <= 0xffff) && *down <= 1 && *repeat >= 1;
            if *down == 0 {
                self.esc = after_esc && record;
                return;
            }
            if *repeat == 0 || (0xdc00..=0xdfff).contains(code) {
                return;
            }
            // Only the Esc key itself, down, with no Shift, Ctrl or Alt.
            if record && (*key, *down, control & 0x1f) == (27, 1, 0) && matches!(code, 0 | 27) {
                self.esc_key(after_esc, fresh && *repeat == 1);
                return;
            }
            // UnicodeChar can be a UTF-16 pair: count its leading event once.
            let code = if (0xd800..=0xdbff).contains(code) { 0xfffd } else { *code };
            // AltGr arrives as Ctrl+Alt with the character it typed.
            let altgr = control & 3 != 0 && control & 12 != 0 && code >= 32;
            let modifiers = if altgr {
                1
            } else {
                1 + u32::from(control & 16 != 0)
                    + 2 * u32::from(control & 3 != 0)
                    + 4 * u32::from(control & 12 != 0 && !matches!(code, 3 | 21))
            };
            let before = self.draft;
            self.key(code, modifiers);
            let repeats = (*repeat - 1) as usize;
            if self.draft > before {
                self.draft = self.draft.saturating_add(repeats);
            } else if self.draft < before && !self.draft_ended {
                self.draft = self.draft.saturating_sub(repeats);
            }
            return;
        } else if seq.starts_with(b"\x1b[") && seq.ends_with(b"u") {
            let Ok(body) = std::str::from_utf8(&seq[2..seq.len() - 1]) else { return };
            let mut params = body.split(';');
            let code = params.next().and_then(|p| p.split(':').next()?.parse::<u32>().ok());
            let mut mods = params.next().unwrap_or("").split(':');
            let modifiers = mods.next().filter(|s| !s.is_empty()).unwrap_or("1").parse::<u32>().ok();
            let event = mods.next().unwrap_or("1");
            let esc = kitty_esc(body);
            // Releases do not type another character.
            if event == "3" {
                self.esc = after_esc && kitty_release(body);
                return;
            }
            match (esc, code, modifiers) {
                (Some(event), ..) => self.esc_key(after_esc, fresh && event == "1"),
                (_, Some(code), Some(modifiers)) => self.key(code, modifiers),
                _ => {}
            }
            return;
        }
        self.draft_ended = false;
    }

    pub(super) fn track(&mut self, bytes: &[u8], viewer: Option<(&Arc<Conn>, u32)>) {
        let same_viewer = match (&self.viewer, viewer) {
            (None, None) => true,
            (Some((last, old)), Some((conn, channel))) => *old == channel && last.as_ptr() == Arc::as_ptr(conn),
            _ => false,
        };
        if !same_viewer {
            self.reply = None;
            self.esc = false;
            self.stale = true;
            self.viewer = viewer.map(|(conn, channel)| (Arc::downgrade(conn), channel));
        }

        for (index, &b) in bytes.iter().enumerate() {
            if self.sequence.is_empty() {
                self.stale = false;
            }
            if let Some(reply) = &mut self.reply {
                let after_esc = self.sequence == b"\x1b";
                match (reply.kind, after_esc, b) {
                    (ReplyKind::OscStart | ReplyKind::OscCode, _, b'0'..=b'9') => reply.kind = ReplyKind::OscCode,
                    (ReplyKind::OscCode, _, b';') => reply.kind = ReplyKind::OscBody,
                    (ReplyKind::OscStart | ReplyKind::OscCode, _, _) => self.reply = None,
                    (_, true, b'\\') | (ReplyKind::OscBody, false, 0x07) => {
                        self.draft = reply.draft;
                        self.draft_ended = reply.draft_ended;
                        self.sequence.clear();
                        self.reply = None;
                        continue;
                    }
                    (_, true, _) => self.reply = None,
                    (_, false, 0x1b) => {}
                    (_, false, b) if b.is_ascii_control() => self.reply = None,
                    _ => {}
                }
            }
            if self.pasting {
                if b == 0x1b || !self.sequence.is_empty() {
                    self.sequence.push(b);
                    if self.sequence == b"\x1b[201~" {
                        self.pasting = false;
                        self.sequence.clear();
                    } else if !b"\x1b[201~".starts_with(&self.sequence) {
                        let restart = b == 0x1b;
                        self.draft = self.draft.saturating_add(
                            self.sequence.iter().filter(|b| **b & 0xc0 != 0x80).count() - usize::from(restart),
                        );
                        self.sequence.clear();
                        if restart {
                            self.sequence.push(b);
                        }
                    }
                } else if b & 0xc0 != 0x80 {
                    self.draft = self.draft.saturating_add(1);
                }
                self.draft_ended = false;
            } else if self.sequence == b"\x1b" && (b == 0x1b || (index == 0 && (b < 0x20 || b == 0x7f))) {
                self.sequence.clear();
                self.esc = false;
                self.stale = false;
                if b == 0x1b {
                    self.sequence.push(b);
                    self.draft_ended = false;
                } else {
                    self.key(b.into(), 1);
                }
            } else if b == 0x1b || !self.sequence.is_empty() {
                self.sequence.push(b);
                let seq = &self.sequence;
                let complete = match seq.as_slice() {
                    [0x1b] | [0x1b, b'[' | b'O'] => false,
                    [0x1b, opener @ (b'P' | b'X' | b']' | b'^' | b'_')] if index != 0 || same_viewer => {
                        // A legacy Alt key sends the same two bytes. Count
                        // subsequent keys normally until a terminator
                        // completes the sequence.
                        self.reply = Some(ReplyStart {
                            kind: if *opener == b']' { ReplyKind::OscStart } else { ReplyKind::StOnly },
                            draft: self.draft,
                            draft_ended: self.draft_ended,
                        });
                        true
                    }
                    [0x1b, b'[', b'M', ..] => seq.len() >= 6, // X10 mouse coordinates
                    [0x1b, b'[', ..] => (0x40..=0x7e).contains(&b),
                    _ => true,
                };
                if complete || self.sequence.len() >= 128 {
                    self.escape();
                    self.sequence.clear();
                }
            } else if b < 0x80 {
                self.key(b.into(), 1);
            } else {
                self.esc = false;
                if b & 0xc0 != 0x80 {
                    self.draft_ended = false;
                    self.draft = self.draft.saturating_add(1);
                }
            }
        }
    }
}

/// The event type of a kitty plain Esc in full: `27`, then at most a modifier field with only lock bits and an
/// event type. Text, alternate keys and other fields make it no Esc.
fn kitty_esc(body: &str) -> Option<&str> {
    let mods = match body.split_once(';') {
        None if body == "27" => return Some("1"),
        Some(("27", mods)) => mods,
        _ => return None,
    };
    let (modifiers, event) = mods.split_once(':').unwrap_or((mods, "1"));
    let plain = modifiers.bytes().all(|b| b.is_ascii_digit())
        && modifiers.parse::<u32>().is_ok_and(|m| m >= 1 && (m - 1) & !0xc0 == 0);
    (plain && matches!(event, "1" | "2" | "3")).then_some(event)
}

/// A kitty release in full: a key code, then a modifier field with event type 3, and nothing else. A release of
/// Esc must also be plain.
fn kitty_release(body: &str) -> bool {
    let Some((code, mods)) = body.split_once(';') else { return false };
    let Some(modifiers) = mods.strip_suffix(":3") else { return false };
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok();
    number(code)
        && (modifiers.is_empty() || number(modifiers) && modifiers.parse::<u32>().is_ok_and(|m| m >= 1))
        && (code.parse::<u32>() != Ok(27) || kitty_esc(body).is_some())
}
