//! One microphone owner per desktop process. Transient feedback and
//! transcripts stay scoped to one capture ID. Audio never crosses IPC.
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc, Mutex,
};

mod capture;
mod feedback;
mod service;
pub(super) mod settings;
use feedback::Feedback;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

const LISTEN: u8 = 0;
const STOP: u8 = 1;
const CANCEL: u8 = 2;
type Transcript = Result<String, &'static str>;

#[derive(Clone, Default)]
pub(super) struct Dictation(Arc<Mutex<Slot>>);

#[derive(Default)]
struct Slot {
    active: Option<(String, Arc<Control>)>,
    // A fast second click can reach the IPC handler before the async start.
    early_stops: VecDeque<String>,
}

#[derive(Default)]
struct Control {
    signal: AtomicU8,
    feedback: Feedback,
}

struct Session {
    owner: Dictation,
    control: Arc<Control>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut slot = self.owner.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .active
            .as_ref()
            .is_some_and(|(_, s)| Arc::ptr_eq(s, &self.control))
        {
            slot.active = None;
        }
    }
}

fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Dictation {
    fn acquire(&self, id: String) -> Result<Session, &'static str> {
        if !valid(&id) {
            return Err("failed");
        }
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = slot.early_stops.iter().position(|stopped| stopped == &id) {
            slot.early_stops.remove(index);
            return Err("cancelled");
        }
        if slot.active.is_some() {
            return Err("busy");
        }
        let control = Arc::new(Control::default());
        slot.active = Some((id, control.clone()));
        Ok(Session {
            owner: self.clone(),
            control,
        })
    }

    fn progress(&self, id: &str) -> Option<serde_json::Value> {
        let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (owner, control) = slot.active.as_ref()?;
        if owner != id || control.signal.load(Ordering::SeqCst) == CANCEL {
            return None;
        }
        control.feedback.snapshot()
    }

    fn stop(&self, id: &str, cancel: bool) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((owner, control)) = &slot.active {
            if owner == id {
                // A late finish must not downgrade an earlier cancellation.
                control
                    .signal
                    .fetch_max(if cancel { CANCEL } else { STOP }, Ordering::SeqCst);
                return;
            }
        }
        // An earlier session may still be shutting down. Keep a bounded
        // history because a late stop for a completed ID has no future start.
        if valid(id) && !slot.early_stops.iter().any(|stopped| stopped == id) {
            if slot.early_stops.len() >= 32 {
                slot.early_stops.pop_front();
            }
            slot.early_stops.push_back(id.to_owned());
        }
    }

    /// Release capture on reload or shutdown. Takes only the shared state and returns unit.
    pub(super) fn cancel_active(&self) {
        let slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, control)) = &slot.active {
            control.signal.store(CANCEL, Ordering::SeqCst);
        }
    }
}

impl Session {
    fn run(self, recognize: impl FnOnce(&AtomicU8, &Feedback) -> Transcript) -> Transcript {
        if self.control.signal.load(Ordering::SeqCst) != LISTEN {
            return Err("cancelled");
        }
        let result = recognize(&self.control.signal, &self.control.feedback);
        if self.control.signal.load(Ordering::SeqCst) == CANCEL {
            return Err("cancelled");
        }
        let text = result?;
        if text.trim().is_empty() {
            return Err("no_speech");
        }
        Ok(text.trim().to_owned())
    }
}

#[cfg(target_os = "macos")]
use macos::recognize;
#[cfg(windows)]
use windows::recognize;
#[cfg(not(any(windows, target_os = "macos")))]
fn recognize(_: &AtomicU8, _: &Feedback) -> Transcript {
    Err("offline_unavailable")
}

/// Reports platform support without touching the microphone. No inputs, returns bool.
#[tauri::command]
pub(super) fn dictation_supported() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

fn recognize_with(
    config: Option<&settings::Service>,
    signal: &AtomicU8,
    feedback: &Feedback,
) -> Transcript {
    let Some(service) = config else {
        return recognize(signal, feedback);
    };
    feedback.use_service();
    let wav = capture::record(signal, feedback)?;
    feedback.finishing();
    tauri::async_runtime::block_on(service::transcribe(service, wav, signal))
}

/// Start one capture with managed state, session ID and optional runtime token strings.
/// Resolves to the final text or a stable, localizable error key.
#[tauri::command]
pub(super) async fn dictation_start(
    state: tauri::State<'_, Dictation>,
    session_id: String,
    runtime_token: Option<String>,
) -> Result<String, &'static str> {
    let session = state.acquire(session_id)?;
    let config = settings::resolve(runtime_token).await?;
    tauri::async_runtime::spawn_blocking(move || {
        session.run(|signal, feedback| recognize_with(config.as_ref(), signal, feedback))
    })
    .await
    .map_err(|_| "failed")?
}

/// Read live progress by session ID string. Returns a snapshot or null for inactive sessions.
#[tauri::command]
pub(super) fn dictation_progress(
    state: tauri::State<'_, Dictation>,
    session_id: String,
) -> Option<serde_json::Value> {
    state.progress(&session_id)
}

/// Request a final result or discard it. Takes managed state, ID and cancel flag. Returns unit.
#[tauri::command]
pub(super) fn dictation_stop(state: tauri::State<'_, Dictation>, session_id: String, cancel: bool) {
    state.stop(&session_id, cancel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_private_to_a_live_capture_and_dies_on_cancel() {
        let state = Dictation::default();
        let session = state.acquire("one".into()).unwrap();
        assert_eq!(state.progress("one"), None);
        session.control.feedback.update(55, Some("temp"), true);
        assert_eq!(state.progress("other"), None);
        let first = state.progress("one").unwrap();
        assert_eq!(first["preview"], "temp");
        assert_eq!(first["level"], 55);
        assert_eq!(first["phase"], "listening");
        assert!(first["elapsedMs"].is_number());
        session.control.feedback.finishing();
        let last = state.progress("one").unwrap();
        assert_eq!(last["phase"], "finishing");
        assert_eq!(last["level"], 0);
        state.stop("one", true);
        assert_eq!(state.progress("one"), None);
        drop(session);
        let _second = state.acquire("two".into()).unwrap();
        assert_eq!(state.progress("two"), None);
        assert_eq!(state.progress("one"), None);
    }

    #[test]
    fn a_stop_only_affects_its_own_session_and_cancel_wins() {
        let state = Dictation::default();
        let session = state.acquire("one".into()).unwrap();
        assert_eq!(state.acquire("two".into()).err(), Some("busy"));
        assert_eq!(
            session.run(|signal, _| {
                state.stop("old", true);
                assert_eq!(signal.load(Ordering::SeqCst), LISTEN);
                state.stop("one", false);
                assert_eq!(signal.load(Ordering::SeqCst), STOP);
                state.stop("one", true);
                state.stop("one", false);
                Ok("late".into())
            }),
            Err("cancelled")
        );
        let next = state.acquire("two".into()).unwrap();
        state.stop("one", true);
        assert_eq!(next.run(|_, _| Ok(" text ".into())), Ok("text".into()));
    }

    #[test]
    fn an_early_stop_or_shutdown_prevents_microphone_access() {
        let state = Dictation::default();
        state.stop("early", false);
        assert_eq!(state.acquire("early".into()).err(), Some("cancelled"));
        let session = state.acquire("new".into()).unwrap();
        state.cancel_active();
        assert_eq!(session.run(|_, _| panic!("cancelled")), Err("cancelled"));
    }

    #[test]
    fn cancellation_before_start_survives_another_owner_shutting_down() {
        let state = Dictation::default();
        let first = state.acquire("first".into()).unwrap();
        state.stop("second", true);
        state.stop("third", false);
        drop(first);
        assert_eq!(state.acquire("second".into()).err(), Some("cancelled"));
        assert_eq!(state.acquire("third".into()).err(), Some("cancelled"));
        assert!(state.acquire("fresh".into()).is_ok());
    }

    #[test]
    fn invalid_requests_and_empty_or_failed_input_are_recoverable() {
        let state = Dictation::default();
        for bad in ["", "/", &"a".repeat(65)] {
            assert_eq!(state.acquire(bad.into()).err(), Some("failed"));
        }
        let first = state.acquire("a".into()).unwrap();
        assert_eq!(first.run(|_, _| Err("microphone")), Err("microphone"));
        let second = state.acquire("b".into()).unwrap();
        assert_eq!(second.run(|_, _| Ok("  ".into())), Err("no_speech"));
    }
}
