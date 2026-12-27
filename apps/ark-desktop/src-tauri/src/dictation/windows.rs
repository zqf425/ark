//! Windows SAPI dictation. The recognizer, microphone and COM references all
//! live on one blocking thread. No global Windows Speech Recognition session.
use super::{Transcript, CANCEL, LISTEN, STOP};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use ::windows::core::{w, IUnknown, Interface, PCWSTR, PWSTR};
use ::windows::Win32::Media::Audio::WAVE_MAPPER;
use ::windows::Win32::Media::Speech::{
    ISpMMSysAudio, ISpObjectTokenCategory, ISpRecoContext, ISpRecoResult, ISpRecognizer,
    SpInprocRecognizer, SpMMAudioIn, SpObjectTokenCategory, SPCAT_RECOGNIZERS, SPEI_END_SR_STREAM,
    SPEI_PHRASE_START, SPEI_RECOGNITION, SPEI_RESERVED1, SPEI_RESERVED2, SPET_LPARAM_IS_OBJECT,
    SPEVENT, SPLO_STATIC, SPRST_ACTIVE, SPRST_INACTIVE, SPRST_INACTIVE_WITH_PURGE, SPRS_ACTIVE,
};
use ::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};

const SILENCE: Duration = Duration::from_secs(10);
const LIMIT: Duration = Duration::from_secs(60);
const DRAIN: Duration = Duration::from_secs(3);

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Recognize the default audio input until stopped. Takes a session signal
/// (AtomicU8) and returns local text or a stable error key.
pub(super) fn recognize(signal: &AtomicU8) -> Transcript {
    run(signal, microphone)
}

fn microphone() -> ::windows::core::Result<IUnknown> {
    // SAFETY: SAPI's multimedia mapper selects the system recording device.
    unsafe {
        let input: ISpMMSysAudio = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_INPROC_SERVER)?;
        input.SetDeviceId(WAVE_MAPPER)?;
        input.cast()
    }
}

fn mandarin() -> ::windows::core::Result<ISpRecognizer> {
    // SAFETY: all objects are local to the current initialized COM apartment.
    // SAPI stores language IDs in hex. Restrict the engine to Microsoft's
    // desktop recognizer instead of loading an arbitrary installed provider.
    unsafe {
        let category: ISpObjectTokenCategory =
            CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_INPROC_SERVER)?;
        category.SetId(SPCAT_RECOGNIZERS, false)?;
        let tokens = category.EnumTokens(w!("Language=804;Vendor=Microsoft"), PCWSTR::null())?;
        let token = tokens.Item(0)?;
        let recognizer: ISpRecognizer =
            CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_INPROC_SERVER)?;
        recognizer.SetRecognizer(&token)?;
        recognizer.SetRecoState(SPRST_INACTIVE)?;
        Ok(recognizer)
    }
}

fn run(signal: &AtomicU8, input: impl FnOnce() -> ::windows::core::Result<IUnknown>) -> Transcript {
    // SAFETY: no interface escapes this scope. Rust drops all dependent
    // objects before uninitializing COM, including on errors and cancellation.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|_| "failed")?;
        let _apartment = Apartment;
        let recognizer = mandarin().map_err(|_| "recognizer_missing")?;
        let audio = input().map_err(microphone_error)?;
        recognizer
            .SetInput(&audio, true)
            .map_err(microphone_error)?;
        let context = recognizer.CreateRecoContext().map_err(|_| "failed")?;
        context.SetNotifyWin32Event().map_err(|_| "failed")?;
        // SPFEI requires the two reserved check bits in both masks.
        let mask = [
            SPEI_RESERVED1,
            SPEI_RESERVED2,
            SPEI_PHRASE_START,
            SPEI_RECOGNITION,
            SPEI_END_SR_STREAM,
        ]
        .iter()
        .fold(0u64, |bits, id| bits | (1u64 << id.0));
        context.SetInterest(mask, mask).map_err(|_| "failed")?;
        let grammar = context.CreateGrammar(1).map_err(|_| "failed")?;
        grammar
            .LoadDictation(PCWSTR::null(), SPLO_STATIC)
            .map_err(|_| "recognizer_missing")?;
        grammar
            .SetDictationState(SPRS_ACTIVE)
            .map_err(|_| "recognizer_missing")?;
        if signal.load(Ordering::SeqCst) != LISTEN {
            return Err("cancelled");
        }
        recognizer
            .SetRecoState(SPRST_ACTIVE)
            .map_err(microphone_error)?;
        let text = listen(&recognizer, &context, signal);
        let _ = recognizer.SetRecoState(SPRST_INACTIVE_WITH_PURGE);
        text
    }
}

fn microphone_error(error: ::windows::core::Error) -> &'static str {
    if error.code() == ::windows::Win32::Foundation::E_ACCESSDENIED {
        "permission_denied"
    } else {
        "microphone"
    }
}

fn listen(recognizer: &ISpRecognizer, context: &ISpRecoContext, signal: &AtomicU8) -> Transcript {
    let start = Instant::now();
    let mut draining = None;
    let mut heard = false;
    let mut text = String::new();
    loop {
        let intent = signal.load(Ordering::SeqCst);
        if intent == CANCEL {
            return Err("cancelled");
        }
        let elapsed = start.elapsed();
        if !heard && elapsed >= SILENCE {
            return Err("no_speech");
        }
        if draining.is_none() && (intent == STOP || elapsed >= LIMIT) {
            // INACTIVE closes input but lets SAPI commit its last phrase.
            unsafe { recognizer.SetRecoState(SPRST_INACTIVE) }.map_err(|_| "failed")?;
            draining = Some(Instant::now());
        }
        if draining.is_some_and(|t| t.elapsed() >= DRAIN) {
            return if text.is_empty() {
                Err("timeout")
            } else {
                Ok(text)
            };
        }
        // SAFETY: wait in short intervals to observe cancellation even in silence.
        unsafe { context.WaitForNotifyEvent(60) }.map_err(|_| "failed")?;
        while let Some(event) = next_event(context)? {
            match event {
                Event::PhraseStart => heard = true,
                Event::Phrase(value) => {
                    heard = true;
                    text.push_str(value.trim());
                }
                Event::End => {
                    return if text.is_empty() {
                        Err("no_speech")
                    } else {
                        Ok(text)
                    }
                }
            }
        }
    }
}

enum Event {
    PhraseStart,
    Phrase(String),
    End,
}

fn next_event(context: &ISpRecoContext) -> Result<Option<Event>, &'static str> {
    let mut event = SPEVENT::default();
    let mut count = 0;
    // SAFETY: GetEvents transfers one owned reference for the recognition
    // event. PHRASE_START and END_SR_STREAM carry no owned lParam pointers.
    unsafe { context.GetEvents(1, &mut event, &mut count) }.map_err(|_| "failed")?;
    if count == 0 {
        return Ok(None);
    }
    // SAFETY: this event was obtained directly from GetEvents.
    unsafe { decode_event(event) }.map(Some)
}

// The caller must own a SAPI event and any reference carried by its lParam.
unsafe fn decode_event(event: SPEVENT) -> Result<Event, &'static str> {
    let id = event._bitfield & 0xffff;
    if id == SPEI_END_SR_STREAM.0 {
        let status = ::windows::core::HRESULT(event.lParam.0 as i32);
        status.ok().map_err(microphone_error)?;
        return Ok(Event::End);
    }
    if id == SPEI_PHRASE_START.0 {
        return Ok(Event::PhraseStart);
    }
    if id != SPEI_RECOGNITION.0
        || (event._bitfield >> 16) != SPET_LPARAM_IS_OBJECT.0
        || event.lParam.0 == 0
    {
        return Err("failed");
    }
    // SAFETY: only SPEI_RECOGNITION supplies this ISpRecoResult. GetText
    // allocates a null-terminated COM string that we free before dropping it.
    unsafe {
        let result = ISpRecoResult::from_raw(event.lParam.0 as *mut _);
        let mut ptr = PWSTR::null();
        result
            .GetText(0, u32::MAX, true, &mut ptr, None)
            .map_err(|_| "failed")?;
        if ptr.is_null() {
            return Err("no_speech");
        }
        let text = ptr.to_string();
        CoTaskMemFree(Some(ptr.0.cast()));
        Ok(Event::Phrase(text.map_err(|_| "failed")?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::windows::core::HSTRING;
    use ::windows::Win32::Media::Speech::{ISpStream, SpStream, SPFM_OPEN_READONLY};

    #[test]
    fn failed_stream_is_never_treated_as_a_successful_transcript() {
        use ::windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL, LPARAM};
        for (code, expected) in [
            (E_ACCESSDENIED, "permission_denied"),
            (E_FAIL, "microphone"),
        ] {
            let end = SPEVENT {
                _bitfield: SPEI_END_SR_STREAM.0,
                lParam: LPARAM(code.0 as isize),
                ..Default::default()
            };
            // SAFETY: an end event uses a status code, never an object pointer.
            assert_eq!(unsafe { decode_event(end) }.err(), Some(expected));
        }
    }

    // Check the same recording device mapper the app will use, without
    // attaching it to a running recognizer or recording any samples.
    #[test]
    #[ignore = "needs a Windows default input device"]
    fn initializes_the_default_input_without_listening() {
        // SAFETY: the audio object is released before COM is uninitialized.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
        let _apartment = Apartment;
        let _input = microphone().unwrap();
    }

    // No microphone access. The fixture is supplied explicitly so CI hosts
    // without the Mandarin language pack can still run the lifecycle tests.
    #[test]
    #[ignore = "needs Chinese desktop recognition and ARK_TEST_DICTATION_WAV"]
    fn recognizes_mandarin_fixture_through_sapi() {
        let path = HSTRING::from(std::env::var("ARK_TEST_DICTATION_WAV").unwrap());
        let text = run(&AtomicU8::new(LISTEN), || unsafe {
            let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_INPROC_SERVER)?;
            stream.BindToFile(&path, SPFM_OPEN_READONLY, None, None, 0)?;
            stream.cast()
        })
        .unwrap();
        assert_eq!(text.trim_end_matches(['。', '.']), "请帮我检查一下代码");
    }
}
