//! Trigger phrases: Ditto listens to your mic, cuts it into utterances with a
//! simple voice-activity detector, transcribes each one locally, and plays
//! the clips whose trigger phrase you said.
//!
//! Cost control: nothing is transcribed during silence, utterances are capped
//! at a few seconds, and a new one is dropped while the last is still being
//! transcribed, so a game never fights a backlog of speech jobs.

use super::search;

/// Energy-based voice-activity detector, fed one level reading per tick.
pub struct Vad {
    /// Slowly tracked background level.
    floor: f32,
    speaking: Option<Utterance>,
    silent_ms: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Utterance {
    start: u64,
    loud_ms: f32,
}

/// A finished utterance: the sample range (in tap totals) to transcribe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
}

pub const MAX_SECS: f32 = 4.0;
const END_SILENCE_MS: f32 = 350.0;
const MIN_LOUD_MS: f32 = 120.0;
pub const PREROLL_SECS: f32 = 0.15;
/// Longest stretch the hold-to-trigger key sends to speech recognition.
pub const MAX_HOLD_SECS: f32 = 8.0;

impl Default for Vad {
    fn default() -> Self {
        Self { floor: 0.003, speaking: None, silent_ms: 0.0 }
    }
}

impl Vad {
    fn threshold(&self) -> f32 {
        (self.floor * 4.0).clamp(0.012, 0.2)
    }

    /// `level` is the peak of the newest `dt_ms` of audio; `total` is the
    /// tap's running sample count. Returns a segment when an utterance ends.
    pub fn feed(&mut self, level: f32, dt_ms: f32, total: u64, rate: u32) -> Option<Segment> {
        let loud = level > self.threshold();
        if !loud {
            // Follow the room noise down fast and up slowly.
            let k = if level < self.floor { 0.3 } else { 0.01 };
            self.floor += (level.max(1e-5) - self.floor) * k;
        }
        match &mut self.speaking {
            None => {
                if loud {
                    let pre = (PREROLL_SECS * rate as f32) as u64 + (dt_ms / 1000.0 * rate as f32) as u64;
                    self.speaking = Some(Utterance { start: total.saturating_sub(pre), loud_ms: dt_ms });
                    self.silent_ms = 0.0;
                }
                None
            }
            Some(u) => {
                if loud {
                    u.loud_ms += dt_ms;
                    self.silent_ms = 0.0;
                } else {
                    self.silent_ms += dt_ms;
                }
                let len = (total - u.start) as f32 / rate as f32;
                if self.silent_ms >= END_SILENCE_MS || len >= MAX_SECS {
                    let u = self.speaking.take().unwrap();
                    self.silent_ms = 0.0;
                    // A click or a cough isn't speech.
                    (u.loud_ms >= MIN_LOUD_MS).then_some(Segment { start: u.start, end: total })
                } else {
                    None
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.speaking = None;
        self.silent_ms = 0.0;
    }
}

/// Which triggers appear in `text`, as whole words in order. `triggers` is
/// (clip id, phrase). Longer phrases win when one contains another, so
/// "nice shot" doesn't also fire "nice".
pub fn find(text: &str, triggers: &[(String, String)]) -> Vec<String> {
    let said = search::words(text);
    let mut hits: Vec<(usize, usize, &str, Vec<String>)> = Vec::new(); // (start, len, id, words)
    for (id, phrase) in triggers {
        let w = search::words(phrase);
        if w.is_empty() || w.len() > said.len() {
            continue;
        }
        for start in 0..=said.len() - w.len() {
            if said[start..start + w.len()] == w[..] {
                hits.push((start, w.len(), id, w.clone()));
                break;
            }
        }
    }
    // Drop hits covered by a longer one.
    let keep: Vec<String> = hits
        .iter()
        .filter(|(s, l, _, _)| !hits.iter().any(|(s2, l2, _, _)| l2 > l && *s2 <= *s && s + l <= s2 + l2))
        .map(|(_, _, id, _)| id.to_string())
        .collect();
    let mut out = Vec::new();
    for id in keep {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// Bias whisper toward the trigger words (its "initial prompt").
pub fn prompt(triggers: &[(String, String)]) -> Option<String> {
    if triggers.is_empty() {
        return None;
    }
    let mut p: String = triggers.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join(", ");
    p.truncate(400);
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn finds_whole_word_phrases() {
        let trig = t(&[("boom", "boom"), ("ns", "nice shot"), ("nice", "nice"), ("gg", "good game")]);
        assert_eq!(find("Okay, BOOM!", &trig), vec!["boom"]);
        assert_eq!(find("Nice shot, let's go again.", &trig), vec!["ns"]);
        assert_eq!(find("that was nice", &trig), vec!["nice"]);
        assert!(find("boomerang", &trig).is_empty());
        assert!(find("good, game", &trig) == vec!["gg"]); // punctuation ignored
        assert!(find("", &trig).is_empty());
    }

    #[test]
    fn vad_cuts_utterances() {
        let rate = 48_000;
        let mut v = Vad::default();
        let mut total = 0u64;
        let step = 50.0;
        let mut seg = None;
        // 1 s of quiet room, 0.8 s of speech, then quiet.
        let levels: Vec<f32> = (0..20).map(|_| 0.002).chain((0..16).map(|_| 0.2)).chain((0..20).map(|_| 0.002)).collect();
        for l in levels {
            total += (rate as f32 * step / 1000.0) as u64;
            if let Some(s) = v.feed(l, step, total, rate) {
                seg = Some(s);
            }
        }
        let s = seg.expect("utterance");
        let len = (s.end - s.start) as f32 / rate as f32;
        assert!(len > 0.8 && len < 1.6, "{len}");
    }

    #[test]
    fn vad_ignores_clicks_and_caps_length() {
        let rate = 48_000;
        let mut v = Vad::default();
        let mut total = 0u64;
        let mut segs = Vec::new();
        let levels: Vec<f32> = (0..10).map(|_| 0.002).chain([0.5]).chain((0..10).map(|_| 0.002)).chain((0..200).map(|_| 0.3)).collect();
        for l in levels {
            total += 2400;
            if let Some(s) = v.feed(l, 50.0, total, rate) {
                segs.push(s);
            }
        }
        // The click made nothing; 10 s of talking is cut into ~4 s pieces.
        assert!(segs.len() >= 2);
        for s in segs {
            assert!((s.end - s.start) as f32 / rate as f32 <= MAX_SECS + 0.3);
        }
    }
}
