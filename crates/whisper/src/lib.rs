//! Local speech-to-text with whisper.cpp, running on the CPU.
//!
//! Used to title clips automatically. Models are GGML files such as
//! `ggml-base.en.bin`, kept in the data folder's `models/whisper`.

use std::ffi::{c_char, c_int, c_void, CString};
use std::path::Path;

use anyhow::{anyhow, bail, Result};
use ditto_strings::tr;

extern "C" {
    fn ditto_whisper_load(path: *const c_char) -> *mut c_void;
    fn ditto_whisper_free(ctx: *mut c_void);
    fn ditto_whisper_transcribe(ctx: *mut c_void, pcm: *const f32, n: c_int, threads: c_int, lang: *const c_char, prompt: *const c_char, out: *mut c_char, out_len: c_int) -> c_int;
}

/// Sample rate whisper expects.
pub const RATE: u32 = 16_000;

pub struct Whisper {
    ctx: *mut c_void,
    threads: i32,
}

// The context is only used from one thread at a time (we own it).
unsafe impl Send for Whisper {}

impl Whisper {
    pub fn load(model: &Path) -> Result<Self> {
        if !model.exists() {
            bail!(tr!("library.speech_model_not_found_model", model = model.display()));
        }
        let path = CString::new(model.to_string_lossy().as_bytes())?;
        let ctx = unsafe { ditto_whisper_load(path.as_ptr()) };
        if ctx.is_null() {
            bail!(tr!("library.could_not_load_speech_model", model = model.display()));
        }
        // Leave most cores to the game.
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Ok(Self { ctx, threads: (cores / 4).clamp(1, 4) as i32 })
    }

    pub fn set_threads(&mut self, n: usize) {
        self.threads = n.clamp(1, 16) as i32;
    }

    /// Transcribes 16 kHz mono audio. `prompt` can list expected words.
    pub fn transcribe(&mut self, pcm: &[f32], prompt: Option<&str>) -> Result<String> {
        // Whisper needs at least a second of input; pad short clips with silence.
        let mut padded;
        let pcm = if pcm.len() < RATE as usize + RATE as usize / 10 {
            padded = pcm.to_vec();
            padded.resize(RATE as usize + RATE as usize / 5, 0.0);
            &padded[..]
        } else {
            pcm
        };
        let lang = CString::new("en")?;
        let prompt = prompt.map(CString::new).transpose()?;
        let mut out = vec![0u8; 4096];
        let n = unsafe {
            ditto_whisper_transcribe(
                self.ctx,
                pcm.as_ptr(),
                pcm.len() as c_int,
                self.threads,
                lang.as_ptr(),
                prompt.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                out.as_mut_ptr() as *mut c_char,
                out.len() as c_int,
            )
        };
        if n < 0 {
            return Err(anyhow!(tr!("library.transcription_failed")));
        }
        out.truncate(n as usize);
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }
}

impl Drop for Whisper {
    fn drop(&mut self) {
        unsafe { ditto_whisper_free(self.ctx) };
    }
}

/// Turns raw transcript text into a clip title: drops [BLANK_AUDIO]-style
/// tags and the trailing full stop whisper adds to single words.
pub fn clean_title(text: &str) -> Option<String> {
    let mut s = String::new();
    let mut depth = 0;
    for ch in text.chars() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            c if depth == 0 => s.push(c),
            _ => {}
        }
    }
    let s = s.trim().trim_end_matches(['.', '!', ',']).trim().trim_start_matches(['-', '♪']).trim();
    if s.is_empty() || !s.chars().any(char::is_alphanumeric) {
        return None;
    }
    // Whisper capitalizes some words and not others: always start with a capital.
    let mut out = String::with_capacity(s.len());
    let mut done = false;
    for c in s.chars() {
        if !done && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            done = true;
        } else {
            out.push(c);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_whisper_output() {
        assert_eq!(clean_title(" Hello."), Some("Hello".into()));
        assert_eq!(clean_title(" test"), Some("Test".into()));
        assert_eq!(clean_title("“nice shot”"), Some("“Nice shot”".into()));
        assert_eq!(clean_title("[BLANK_AUDIO]"), None);
        assert_eq!(clean_title(" (wind blowing) Nice shot!"), Some("Nice shot".into()));
        assert_eq!(clean_title("Absolutely not, "), Some("Absolutely not".into()));
    }

    #[test]
    fn missing_model_is_an_error() {
        assert!(Whisper::load(Path::new("nope.bin")).is_err());
    }
}
