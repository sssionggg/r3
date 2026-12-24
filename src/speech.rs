#![allow(unsafe_code)]
//! Native macOS Speech Recognition bridge (`SFSpeechRecognizer` + `AVAudioEngine`).
//!
//! Links exclusively against Apple's system `Speech.framework` and `AVFoundation.framework`
//! via `macos/speech_bridge.m` and an embedded `__TEXT,__info_plist`, keeping `r3`
//! a single self-contained binary with zero third-party audio dylibs.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use rune::Waker;

#[derive(Clone, Debug, PartialEq)]
pub enum SpeechEvent {
    Started,
    Partial(String),
    Final(String),
    Level(f32),
    Error(String),
    Stopped,
}

struct SpeechSink {
    tx: Sender<(u64, SpeechEvent)>,
    waker: Mutex<Option<Waker>>,
}

impl SpeechSink {
    fn emit(&self, id: u64, ev: SpeechEvent) {
        let _ = self.tx.send((id, ev));
        if let Ok(guard) = self.waker.lock()
            && let Some(wake) = guard.as_ref()
        {
            wake();
        }
    }
}

// Native recognition has one active session. A weak reference also makes callbacks
// arriving after the controller has gone away harmless.
#[cfg(target_os = "macos")]
static ACTIVE_SINK: Mutex<Option<(u64, std::sync::Weak<SpeechSink>)>> = Mutex::new(None);

pub struct SpeechController {
    rx: Receiver<(u64, SpeechEvent)>,
    sink: Arc<SpeechSink>,
    #[cfg(target_os = "macos")]
    active_id: Option<u64>,
}

impl Default for SpeechController {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechController {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            rx,
            sink: Arc::new(SpeechSink {
                tx,
                waker: Mutex::new(None),
            }),
            #[cfg(target_os = "macos")]
            active_id: None,
        }
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut guard) = self.sink.waker.lock() {
            *guard = Some(waker);
        }
    }

    pub fn is_available(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: pure read-only availability check in Speech.framework.
            unsafe { t3_speech_is_available() }
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    pub fn start(&mut self, on_device_only: bool) -> Result<u64, String> {
        #[cfg(target_os = "macos")]
        {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT_ID: AtomicU64 = AtomicU64::new(1);
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            *ACTIVE_SINK.lock().expect("speech session") = Some((id, Arc::downgrade(&self.sink)));
            self.active_id = Some(id);
            // SAFETY: only a static callback, numeric session ID, and bool cross the boundary.
            unsafe { t3_speech_start(macos_speech_callback, id, on_device_only) };
            Ok(id)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = on_device_only;
            Err("Native voice dictation is currently supported on macOS.".to_owned())
        }
    }

    pub fn stop(&mut self) {
        #[cfg(target_os = "macos")]
        {
            if let Some(id) = self.active_id.take() {
                // SAFETY: dispatches teardown of this session to the main queue.
                unsafe { t3_speech_stop(id) };
            }
        }
    }

    pub fn drain(&self) -> Vec<(u64, SpeechEvent)> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }

    #[cfg(test)]
    pub fn push_test_event(&self, ev: SpeechEvent) {
        self.push_session_event(1, ev);
    }

    #[cfg(test)]
    pub fn push_session_event(&self, id: u64, ev: SpeechEvent) {
        self.sink.emit(id, ev);
    }
}

impl Drop for SpeechController {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn t3_speech_is_available() -> bool;
    fn t3_speech_start(
        cb: extern "C" fn(i32, *const std::ffi::c_char, f32, u64),
        id: u64,
        require_on_device: bool,
    );
    fn t3_speech_stop(id: u64);
}

#[cfg(target_os = "macos")]
extern "C" fn macos_speech_callback(
    kind: i32,
    text: *const std::ffi::c_char,
    level: f32,
    id: u64,
) {
    let Some(sink) = ACTIVE_SINK.lock().ok().and_then(|active| {
        let (current, sink) = active.as_ref()?;
        (*current == id).then(|| sink.upgrade()).flatten()
    }) else {
        return;
    };
    let msg = if text.is_null() {
        String::new()
    } else {
        // SAFETY: `text` is a valid NUL-terminated UTF-8 string from `NSString::UTF8String`.
        unsafe { std::ffi::CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    };
    let ev = match kind {
        0 => SpeechEvent::Started,
        1 => SpeechEvent::Partial(msg),
        2 => SpeechEvent::Final(msg),
        3 => SpeechEvent::Level(level.clamp(0.0, 1.0)),
        4 => SpeechEvent::Error(msg),
        _ => SpeechEvent::Stopped,
    };
    sink.emit(id, ev);
}
