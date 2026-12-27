//! One in-memory snapshot per capture. The recognizer owns the clock, so
//! pausing and stopping work even while the WebView is in the background.
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PAUSE: Duration = Duration::from_secs(2);
// Volume can sustain speech between recognition updates, never start it.
const VOICE_LEVEL: u8 = 24;

#[derive(Default)]
struct Progress {
    started: Option<Instant>,
    last_voice: Option<Instant>,
    elapsed: Duration,
    level: u8,
    preview: String,
    finishing: bool,
    service: bool,
}

impl Progress {
    fn sample(&mut self, now: Instant, level: u8, preview: Option<&str>, speech: bool) -> bool {
        if self.finishing {
            return true;
        }
        let start = *self.started.get_or_insert(now);
        self.elapsed = now.saturating_duration_since(start);
        self.level = level.min(100);
        if let Some(text) = preview {
            text.clone_into(&mut self.preview);
        }
        if speech || (self.last_voice.is_some() && self.level >= VOICE_LEVEL) {
            self.last_voice = Some(now);
        }
        self.last_voice
            .is_some_and(|last| now.saturating_duration_since(last) >= PAUSE)
    }
}

#[derive(Default)]
pub(super) struct Feedback(Mutex<Progress>);

impl Feedback {
    /// Sample a 0..100 level, optional live text and speech flag. Returns true at the end of a pause.
    pub(super) fn update(&self, level: u8, preview: Option<&str>, speech: bool) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).sample(
            Instant::now(),
            level,
            preview,
            speech,
        )
    }

    /// Mark a service-backed capture before recording starts. Returns unit.
    pub(super) fn use_service(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).service = true;
    }

    /// Freeze this capture's duration and clear the meter during finalization. Returns unit.
    pub(super) fn finishing(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.finishing = true;
        state.level = 0;
    }

    /// Read the latest UI data. Returns no JSON until capture actually starts.
    pub(super) fn snapshot(&self) -> Option<serde_json::Value> {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.started?;
        Some(serde_json::json!({
            "phase": if state.finishing { "finishing" } else { "listening" },
            "elapsedMs": state.elapsed.as_millis() as u64,
            "level": state.level,
            "preview": state.preview,
            "service": state.service,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_speech_arms_the_two_second_pause_and_new_speech_resets_it() {
        let mut state = Progress::default();
        let now = Instant::now();
        let tick = |ms| now + Duration::from_millis(ms);
        assert!(!state.sample(tick(0), 80, None, false));
        assert!(!state.sample(tick(3000), 0, None, false));
        assert!(!state.sample(tick(4000), 12, Some("part"), true));
        assert!(!state.sample(tick(5900), 0, None, false));
        assert!(!state.sample(tick(5950), 18, Some("part two"), true));
        assert!(!state.sample(tick(7800), 55, None, false));
        assert!(!state.sample(tick(9799), 1, None, false));
        assert!(state.sample(tick(9800), 1, None, false));
        assert_eq!(state.preview, "part two");
    }

    #[test]
    fn weak_background_noise_does_not_extend_a_pause() {
        let mut state = Progress::default();
        let now = Instant::now();
        assert!(!state.sample(now, 105, Some("word"), true));
        assert_eq!(state.level, 100);
        assert!(state.sample(now + Duration::from_secs(2), 6, None, false));
    }
}
