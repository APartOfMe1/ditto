//! Melodies: notes from MIDI files, or found in audio by pitch tracking.

use std::path::Path;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

use super::dsp::{hz_note, yin};
use ditto_strings::tr;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    /// Seconds from the start of the song.
    pub start: f64,
    pub end: f64,
    pub key: u8,
    pub vel: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MidiTrack {
    pub index: usize,
    pub name: String,
    pub notes: Vec<Note>,
    pub drums: bool,
}

impl MidiTrack {
    pub fn avg_key(&self) -> f32 {
        if self.notes.is_empty() {
            return 0.0;
        }
        self.notes.iter().map(|n| n.key as f32).sum::<f32>() / self.notes.len() as f32
    }
}

/// Reads every track's notes, with tempo changes applied.
pub fn read_midi(path: &Path) -> Result<Vec<MidiTrack>> {
    let bytes = std::fs::read(path)?;
    let smf = midly::Smf::parse(&bytes).map_err(|e| anyhow!(tr!("vocoder.not_midi_file_error", error = e)))?;
    let tpq = match smf.header.timing {
        midly::Timing::Metrical(t) => t.as_int() as f64,
        midly::Timing::Timecode(fps, sub) => return read_timecode(&smf, fps.as_f32() as f64 * sub as f64),
    };

    // Tempo map (absolute tick -> microseconds per quarter), from all tracks.
    let mut tempos: Vec<(u64, f64)> = vec![(0, 500_000.0)];
    for track in &smf.tracks {
        let mut tick = 0u64;
        for ev in track {
            tick += ev.delta.as_int() as u64;
            if let midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(t)) = ev.kind {
                tempos.push((tick, t.as_int() as f64));
            }
        }
    }
    tempos.sort_by_key(|t| t.0);
    let to_secs = |tick: u64| -> f64 {
        let mut secs = 0.0;
        let mut last_tick = 0u64;
        let mut us = 500_000.0;
        for &(t, tempo) in &tempos {
            if t >= tick {
                break;
            }
            secs += (t - last_tick) as f64 * us / tpq / 1e6;
            last_tick = t;
            us = tempo;
        }
        secs + (tick - last_tick) as f64 * us / tpq / 1e6
    };

    let mut out = Vec::new();
    for (index, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        let mut name = String::new();
        let mut open: Vec<(u8, u8, u64, u8)> = Vec::new(); // channel, key, start, vel
        let mut notes = Vec::new();
        let mut drums = true;
        let mut any = false;
        for ev in track {
            tick += ev.delta.as_int() as u64;
            match ev.kind {
                midly::TrackEventKind::Meta(midly::MetaMessage::TrackName(n)) => name = String::from_utf8_lossy(n).trim().to_string(),
                midly::TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        midly::MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            open.push((ch, key.as_int(), tick, vel.as_int()));
                            any = true;
                            if ch != 9 {
                                drums = false;
                            }
                        }
                        midly::MidiMessage::NoteOn { key, .. } | midly::MidiMessage::NoteOff { key, .. } => {
                            if let Some(i) = open.iter().position(|o| o.0 == ch && o.1 == key.as_int()) {
                                let (_, k, start, vel) = open.remove(i);
                                notes.push(Note { start: to_secs(start), end: to_secs(tick), key: k, vel });
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if any {
            notes.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap());
            out.push(MidiTrack { index, name: if name.is_empty() { tr!("vocoder.track_n", n = index + 1) } else { name }, notes, drums });
        }
    }
    if out.is_empty() {
        return Err(anyhow!(tr!("vocoder.midi_file_has_no_notes")));
    }
    Ok(out)
}

fn read_timecode(smf: &midly::Smf, ticks_per_sec: f64) -> Result<Vec<MidiTrack>> {
    let mut out = Vec::new();
    for (index, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        let mut open: Vec<(u8, u64, u8)> = Vec::new();
        let mut notes = Vec::new();
        for ev in track {
            tick += ev.delta.as_int() as u64;
            if let midly::TrackEventKind::Midi { message, .. } = ev.kind {
                match message {
                    midly::MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => open.push((key.as_int(), tick, vel.as_int())),
                    midly::MidiMessage::NoteOn { key, .. } | midly::MidiMessage::NoteOff { key, .. } => {
                        if let Some(i) = open.iter().position(|o| o.0 == key.as_int()) {
                            let (k, s, v) = open.remove(i);
                            notes.push(Note { start: s as f64 / ticks_per_sec, end: tick as f64 / ticks_per_sec, key: k, vel: v });
                        }
                    }
                    _ => {}
                }
            }
        }
        if !notes.is_empty() {
            out.push(MidiTrack { index, name: tr!("vocoder.track_n", n = index + 1), notes, drums: false });
        }
    }
    Ok(out)
}

/// Guesses the melody: the non-drum track that is highest on average,
/// preferring tracks named like a lead and ignoring near-empty ones.
pub fn guess_melody_track(tracks: &[MidiTrack]) -> Option<usize> {
    let max_notes = tracks.iter().map(|t| t.notes.len()).max().unwrap_or(0);
    tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.drums && t.notes.len() * 8 >= max_notes)
        .max_by(|(_, a), (_, b)| {
            let bonus = |t: &MidiTrack| {
                let n = t.name.to_lowercase();
                if ["melody", "lead", "vocal", "voice", "sing"].iter().any(|k| n.contains(k)) {
                    12.0
                } else {
                    0.0
                }
            };
            (a.avg_key() + bonus(a)).partial_cmp(&(b.avg_key() + bonus(b))).unwrap()
        })
        .map(|(i, _)| i)
}

/// Keeps one note at a time (the highest), so a chordal track still gives a line.
pub fn monophonic(notes: &[Note]) -> Vec<Note> {
    let mut v: Vec<Note> = notes.to_vec();
    v.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap().then(b.key.cmp(&a.key)));
    let mut out: Vec<Note> = Vec::new();
    for n in v {
        if let Some(last) = out.last_mut() {
            if n.start < last.end - 0.01 {
                if n.key > last.key && n.start - last.start < 0.03 {
                    *last = n;
                } else if n.start > last.start + 0.03 {
                    last.end = n.start;
                    out.push(n);
                }
                continue;
            }
        }
        out.push(n);
    }
    out
}

/// Finds a single melody line in audio by pitch tracking (best on simple tunes
/// with a clear lead). `x` is mono at `rate`.
pub fn extract(x: &[f32], rate: u32, progress: &mut dyn FnMut(f32)) -> Vec<Note> {
    let dec = (rate as f32 / 12_000.0).round().max(1.0) as usize;
    let sr = rate as f32 / dec as f32;
    // Box-filter decimation.
    let y: Vec<f32> = x.chunks(dec).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let win = (sr * 0.046) as usize;
    let hop = (sr * 0.012) as usize;
    let mut diff = vec![0.0f32; win / 2 + 2];
    let mut frames: Vec<Option<f32>> = Vec::new();
    let total = y.len().saturating_sub(win) / hop.max(1);
    let mut i = 0;
    while i + win <= y.len() {
        let f = yin(&y[i..i + win], sr, 140.0, 1400.0, &mut diff).filter(|(_, c)| *c > 0.75).map(|(hz, _)| hz_note(hz));
        frames.push(f);
        if frames.len() % 500 == 0 {
            progress(frames.len() as f32 / total.max(1) as f32);
        }
        i += hop;
    }
    // Median-smooth, then merge stable runs into notes.
    let smooth: Vec<Option<f32>> = (0..frames.len())
        .map(|k| {
            let mut w: Vec<f32> = frames[k.saturating_sub(2)..(k + 3).min(frames.len())].iter().flatten().copied().collect();
            if w.len() < 3 {
                return None;
            }
            w.sort_by(|a, b| a.partial_cmp(b).unwrap());
            Some(w[w.len() / 2])
        })
        .collect();
    let dt = hop as f64 / sr as f64;
    let mut notes = Vec::new();
    let mut run: Option<(usize, u8)> = None;
    for (k, f) in smooth.iter().enumerate().chain(std::iter::once((smooth.len(), &None))) {
        let key = f.map(|n| n.round().clamp(0.0, 127.0) as u8);
        match (run, key) {
            (Some((_, rk)), Some(nk)) if rk == nk => {}
            (prev, next) => {
                if let Some((start, rk)) = prev {
                    if (k - start) as f64 * dt >= 0.07 {
                        notes.push(Note { start: start as f64 * dt, end: k as f64 * dt, key: rk, vel: 100 });
                    }
                }
                run = next.map(|nk| (k, nk));
            }
        }
    }
    progress(1.0);
    notes
}

/// The note sounding at `t`, binary search over a sorted, monophonic list.
pub fn note_at(notes: &[Note], t: f64) -> Option<&Note> {
    let i = notes.partition_point(|n| n.start <= t);
    notes[..i].last().filter(|n| t < n.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_a_simple_tune() {
        let rate = 48_000;
        let keys = [69u8, 72, 76, 72];
        let mut x = Vec::new();
        for k in keys {
            let hz = 440.0 * 2f32.powf((k as f32 - 69.0) / 12.0);
            x.extend((0..rate / 4).map(|i| 0.4 * (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin()));
        }
        let notes = extract(&x, rate, &mut |_| {});
        let got: Vec<u8> = notes.iter().map(|n| n.key).collect();
        assert_eq!(got, keys.to_vec(), "{notes:?}");
        assert!((notes[1].start - 0.25).abs() < 0.05);
    }

    #[test]
    fn monophonic_keeps_top_line() {
        let n = |s: f64, e: f64, k: u8| Note { start: s, end: e, key: k, vel: 100 };
        let chords = vec![n(0.0, 1.0, 60), n(0.0, 1.0, 64), n(0.0, 1.0, 67), n(1.0, 2.0, 62)];
        let m = monophonic(&chords);
        assert_eq!(m.iter().map(|n| n.key).collect::<Vec<_>>(), vec![67, 62]);
        assert_eq!(note_at(&m, 0.5).unwrap().key, 67);
        assert!(note_at(&m, 2.5).is_none());
    }

    #[test]
    fn reads_a_written_midi_file() {
        use midly::num::{u15, u24, u28, u4, u7};
        use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
        let ev = |d: u32, kind| TrackEvent { delta: u28::new(d), kind };
        let on = |k: u8| TrackEventKind::Midi { channel: u4::new(0), message: MidiMessage::NoteOn { key: u7::new(k), vel: u7::new(100) } };
        let off = |k: u8| TrackEventKind::Midi { channel: u4::new(0), message: MidiMessage::NoteOff { key: u7::new(k), vel: u7::new(0) } };
        let track = vec![
            ev(0, TrackEventKind::Meta(MetaMessage::Tempo(u24::new(500_000)))),
            ev(0, on(76)),
            ev(480, off(76)),
            ev(0, on(71)),
            ev(240, off(71)),
            ev(0, TrackEventKind::Meta(MetaMessage::EndOfTrack)),
        ];
        let smf = Smf { header: Header::new(Format::SingleTrack, Timing::Metrical(u15::new(480))), tracks: vec![track] };
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.mid");
        smf.save(&p).unwrap();
        let tracks = read_midi(&p).unwrap();
        assert_eq!(tracks.len(), 1);
        let ns = &tracks[0].notes;
        assert_eq!(ns.len(), 2);
        assert!((ns[0].end - 0.5).abs() < 1e-6, "{:?}", ns);
        assert!((ns[1].end - 0.75).abs() < 1e-6);
        assert_eq!(guess_melody_track(&tracks), Some(0));
    }
}
