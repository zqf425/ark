//! Capture for explicit transcription services. Only a finalized in-memory
//! mono WAV leaves this module. No platform speech engine or file is used.
use super::Feedback;
use std::sync::atomic::AtomicU8;

/// Record until stopped, cancelled or silent. Takes the session signal and
/// progress sink, returning PCM16 WAV bytes or a localizable error key.
pub(super) fn record(signal: &AtomicU8, feedback: &Feedback) -> Result<Vec<u8>, &'static str> {
    #[cfg(any(windows, target_os = "macos"))]
    return native::record(signal, feedback);
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (signal, feedback);
        Err("microphone")
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use super::super::{CANCEL, STOP};
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use std::time::Instant;

    const HEADER: usize = 44;
    const LIMIT: Duration = Duration::from_secs(60);
    const SILENCE: Duration = Duration::from_secs(10);
    const POLL: Duration = Duration::from_millis(50);

    // Keep one allocation for both the recorder and the request body. A frame
    // limit protects the callback even if polling is suspended by the OS.
    struct Recording {
        rate: u32,
        channels: usize,
        bytes: Vec<u8>,
        limit: usize,
        energy: f64,
        frames: usize,
    }

    impl Recording {
        fn new(rate: u32, channels: usize) -> Result<Self, &'static str> {
            if !(8_000..=192_000).contains(&rate) || channels == 0 {
                return Err("microphone");
            }
            let limit = HEADER + rate as usize * 2 * LIMIT.as_secs() as usize;
            let mut bytes = Vec::with_capacity(limit);
            bytes.resize(HEADER, 0);
            Ok(Self {
                rate,
                channels,
                bytes,
                limit,
                energy: 0.,
                frames: 0,
            })
        }

        fn full(&self) -> bool {
            self.bytes.len() >= self.limit
        }

        fn push<T: Sample>(&mut self, samples: &[T])
        where
            f32: FromSample<T>,
        {
            for frame in samples.chunks_exact(self.channels) {
                if self.full() {
                    break;
                }
                let sum: f32 = frame.iter().map(|&x| f32::from_sample(x)).sum();
                // The saturating cast also handles over-range floats and NaNs.
                let pcm = (sum / self.channels as f32 * 32768.) as i16;
                self.bytes.extend_from_slice(&pcm.to_le_bytes());
                self.energy += f64::from(pcm).powi(2);
                self.frames += 1;
            }
        }

        // Average just the latest polling window. Missing input must not keep
        // an earlier loud reading alive, or automatic stop would never fire.
        fn level(&mut self) -> u8 {
            let energy = std::mem::take(&mut self.energy);
            let frames = std::mem::take(&mut self.frames);
            if frames == 0 || energy == 0. {
                return 0;
            }
            let power = energy / frames as f64 / 32768f64.powi(2);
            (100. + 20. * power.log10()).round().clamp(0., 100.) as u8
        }

        fn wav(&mut self) -> Result<Vec<u8>, &'static str> {
            if self.bytes[HEADER..].iter().all(|byte| *byte == 0) {
                return Err("no_speech");
            }
            let size = (self.bytes.len() - HEADER) as u32;
            let header = &mut self.bytes[..HEADER];
            header[..4].copy_from_slice(b"RIFF");
            header[4..8].copy_from_slice(&(size + 36).to_le_bytes());
            header[8..16].copy_from_slice(b"WAVEfmt ");
            header[16..20].copy_from_slice(&16u32.to_le_bytes());
            header[20..24].copy_from_slice(&[1, 0, 1, 0]); // PCM, mono
            header[24..28].copy_from_slice(&self.rate.to_le_bytes());
            header[28..32].copy_from_slice(&(self.rate * 2).to_le_bytes());
            header[32..40].copy_from_slice(b"\x02\0\x10\0data"); // 2-byte frames, 16 bits
            header[40..].copy_from_slice(&size.to_le_bytes());
            Ok(std::mem::take(&mut self.bytes))
        }
    }

    #[derive(Default)]
    struct Listening {
        heard: bool,
    }

    impl Listening {
        fn step(
            &mut self,
            intent: u8,
            level: u8,
            elapsed: Duration,
            feedback: &Feedback,
        ) -> Result<bool, &'static str> {
            if intent == CANCEL {
                return Err("cancelled");
            }
            // No local ASR is running. An audible window arms the existing
            // silence timer; a click followed by silence must not be posted.
            let audible = level >= 24;
            self.heard |= audible;
            if !self.heard && (intent == STOP || elapsed >= SILENCE) {
                return Err("no_speech");
            }
            let paused = feedback.update(level, None, audible);
            Ok(intent == STOP || elapsed >= LIMIT || paused)
        }
    }

    type Audio = Arc<Mutex<Recording>>;

    fn open<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        audio: Audio,
        failed: Arc<AtomicBool>,
    ) -> Result<Stream, &'static str>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        device
            .build_input_stream(
                config,
                move |samples: &[T], _| {
                    // The reader holds this lock only for a meter snapshot. Never
                    // hold it while notifying the UI, sleeping or stopping the device.
                    if let Ok(mut recording) = audio.lock() {
                        recording.push(samples);
                    }
                },
                move |_| failed.store(true, Ordering::Release),
                None,
            )
            .map_err(|_| "microphone")
    }

    #[cfg(target_os = "macos")]
    fn authorize(signal: &AtomicU8) -> Result<(), &'static str> {
        use std::ffi::{c_int, c_void};
        unsafe extern "C" {
            fn ark_authorize_microphone(
                context: *const c_void,
                poll: extern "C" fn(*const c_void) -> u8,
            ) -> c_int;
        }
        extern "C" fn poll(context: *const c_void) -> u8 {
            // SAFETY: only the synchronous permission wait polls this pointer.
            unsafe { &*context.cast::<AtomicU8>() }.load(Ordering::Acquire)
        }
        // SAFETY: signal outlives the synchronous call. No permission callback
        // captures the borrowed context.
        match unsafe { ark_authorize_microphone(std::ptr::from_ref(signal).cast(), poll) } {
            0 => Ok(()),
            -1 => Err("permission_denied"),
            -5 => Err("no_speech"),
            -6 => Err("timeout"),
            -7 => Err("cancelled"),
            _ => Err("microphone"),
        }
    }

    fn before_start(signal: &AtomicU8) -> Result<(), &'static str> {
        match signal.load(Ordering::Acquire) {
            CANCEL => Err("cancelled"),
            STOP => Err("no_speech"),
            _ => Ok(()),
        }
    }

    /// Capture the default input given an AtomicU8 signal and Feedback sink.
    /// Returns an in-memory WAV or a stable error key after releasing the device.
    pub(super) fn record(signal: &AtomicU8, feedback: &Feedback) -> Result<Vec<u8>, &'static str> {
        before_start(signal)?;
        #[cfg(target_os = "macos")]
        authorize(signal)?;
        let device = cpal::default_host()
            .default_input_device()
            .ok_or("microphone")?;
        let input = device.default_input_config().map_err(|_| "microphone")?;
        let config = input.config();
        let audio = Arc::new(Mutex::new(Recording::new(
            config.sample_rate,
            config.channels.into(),
        )?));
        let failed = Arc::new(AtomicBool::new(false));
        before_start(signal)?;
        let build = match input.sample_format() {
            SampleFormat::F32 => open::<f32>,
            SampleFormat::I16 => open::<i16>,
            SampleFormat::I24 => open::<cpal::I24>,
            SampleFormat::I32 => open::<i32>,
            SampleFormat::I64 => open::<i64>,
            SampleFormat::U8 => open::<u8>,
            _ => return Err("microphone"),
        };
        let stream = build(&device, &config, audio.clone(), failed.clone())?;
        before_start(signal)?;
        stream.play().map_err(|_| "microphone")?;
        let started = Instant::now();
        let mut state = Listening::default();
        feedback.update(0, None, false);
        loop {
            std::thread::sleep(POLL);
            let intent = signal.load(Ordering::Acquire);
            if failed.load(Ordering::Acquire) {
                return Err("microphone");
            }
            let (level, full) = {
                let mut recording = audio.lock().map_err(|_| "microphone")?;
                (recording.level(), recording.full())
            };
            if state.step(intent, level, started.elapsed(), feedback)? || full {
                break;
            }
        }
        drop(stream);
        if signal.load(Ordering::Acquire) == CANCEL {
            return Err("cancelled");
        }
        let mut recording = audio.lock().map_err(|_| "microphone")?;
        recording.wav()
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn stereo_samples_are_averaged_and_encoded_as_one_pcm16_channel() {
            let mut audio = Recording::new(48_000, 2).unwrap();
            audio.push(&[1f32, 0., -1., -1., 1., 1., 0.5, -0.5]);
            assert!(audio.level() > 40);
            assert_eq!(audio.level(), 0);
            let bytes = audio.wav().unwrap();
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[4..8], &44u32.to_le_bytes());
            assert_eq!(&bytes[8..16], b"WAVEfmt ");
            assert_eq!(&bytes[16..20], &16u32.to_le_bytes());
            assert_eq!(&bytes[20..24], &[1, 0, 1, 0]);
            assert_eq!(&bytes[24..28], &48_000u32.to_le_bytes());
            assert_eq!(&bytes[28..32], &96_000u32.to_le_bytes());
            assert_eq!(&bytes[32..40], b"\x02\0\x10\0data");
            assert_eq!(&bytes[40..44], &8u32.to_le_bytes());
            assert_eq!(&bytes[44..], &[0, 64, 0, 128, 255, 127, 0, 0]);
        }

        #[test]
        fn audio_is_bounded_even_if_the_worker_is_delayed() {
            assert!(Recording::new(0, 1).is_err());
            assert!(Recording::new(48_000, 0).is_err());
            assert!(Recording::new(u32::MAX, 2).is_err());
            let mut audio = Recording::new(8000, 1).unwrap();
            audio.push(&vec![10_000i16; 8000 * 61]);
            assert!(audio.full());
            assert!(audio.level() > 0);
            let bytes = audio.wav().unwrap();
            assert_eq!(bytes.len(), 44 + 8000 * 2 * 60);
            assert_eq!(&bytes[44..46], &10_000i16.to_le_bytes());
        }

        #[test]
        fn silent_recordings_and_empty_input_are_discarded() {
            let mut audio = Recording::new(16_000, 1).unwrap();
            audio.push(&[128u8; 500]);
            assert_eq!(audio.level(), 0);
            assert_eq!(audio.wav(), Err("no_speech"));
            assert_eq!(Recording::new(16_000, 1).unwrap().wav(), Err("no_speech"));
        }

        #[test]
        fn stop_uses_buffered_audio_cancel_always_discards_it() {
            let f = Feedback::default();
            let mut state = Listening::default();
            assert_eq!(state.step(0, 0, Duration::from_secs(3), &f), Ok(false));
            assert_eq!(state.step(0, 65, Duration::from_secs(4), &f), Ok(false));
            assert_eq!(state.step(STOP, 0, Duration::from_secs(5), &f), Ok(true));
            assert_eq!(
                state.step(CANCEL, 90, Duration::from_secs(5), &f),
                Err("cancelled")
            );
            assert_eq!(f.snapshot().unwrap()["preview"], "");
            assert_eq!(state.step(0, 80, Duration::from_secs(60), &f), Ok(true));
        }

        #[test]
        fn silence_times_out_without_upload_or_preview() {
            let f = Feedback::default();
            let mut state = Listening::default();
            assert_eq!(state.step(0, 0, Duration::from_secs(9), &f), Ok(false));
            assert_eq!(
                state.step(0, 0, Duration::from_secs(10), &f),
                Err("no_speech")
            );
            assert_eq!(state.step(STOP, 0, Duration::ZERO, &f), Err("no_speech"));
        }
    }
}
