//! `detect_sound_energy`: how loud a call's received audio is, window by window.
//!
//! The agent starts it on a call with a window length (100 ms by default), reads the
//! windows as they come (RMS and peak in dBFS), and stops it. It runs on the same 16 kHz
//! copy of the call's audio as speech recognition, so its clock matches gather_speech's
//! start and end times, and a gap in the packets reads as silence rather than a skip.
//!
//! Level alone doesn't tell hold music from a voice prompt (both sit at similar RMS);
//! continuity does: music is almost never quiet for more than a few tens of ms, while a
//! prompt pauses between phrases and goes silent for seconds after it. So the audio is
//! also judged in 5 ms slices against a silence threshold: each window says what share
//! of it was sound, and each read gives the longest silent gap and the gaps that count.

use serde::Serialize;
use std::collections::VecDeque;

use super::vad::RATE;

/// Quietest level reported: digital silence in 16-bit audio.
pub const FLOOR_DBFS: f32 = -96.0;
/// Windows kept between reads (ten minutes of 100 ms windows); older ones are dropped.
const MAX_WINDOWS: usize = 6000;

pub const MIN_WINDOW_MS: u32 = 10;
pub const MAX_WINDOW_MS: u32 = 10_000;
pub const DEFAULT_WINDOW_MS: u32 = 100;
/// A slice quieter than this (RMS) is silence, unless the agent picks another threshold.
pub const DEFAULT_SILENCE_DBFS: f32 = -45.0;
/// Slices for the activity measure: 5 ms at 16 kHz.
const SLICE: usize = 80;
const SLICE_MS: u64 = 5;
/// Silent gaps at least this long are listed (pauses between phrases and longer).
pub const GAP_MIN_MS: u64 = 200;
/// Gaps listed per read.
const MAX_GAPS: usize = 200;

/// One call's running detection.
#[derive(Debug, Clone)]
pub struct Meter {
    window_ms: u32,
    window: usize,
    /// The current, unfinished window.
    sum_sq: f64,
    peak: i32,
    n: usize,
    /// Finished windows not yet read: (rms dBFS, peak dBFS, active %).
    done: VecDeque<(f32, f32, u8)>,
    /// Sample position (16 kHz, since the call's audio started) where `done[0]` begins.
    next_at: u64,
    /// Where detection started.
    started_at: u64,
    /// Windows dropped because nobody read them in time.
    dropped: u64,
    /// Slices quieter than this (mean square, 16-bit units) are silence.
    silence_dbfs: f32,
    silence_power: f64,
    slice_sq: f64,
    slice_n: usize,
    /// Slices and sounding slices in the current window.
    win_slices: u32,
    win_active: u32,
    /// The silent run going on now: where it started and how many slices so far.
    gap_start: u64,
    gap_slices: u64,
    /// Sample position of the slice being filled.
    pos: u64,
    /// Since the last read: the longest silent run, and the long gaps (start, length).
    longest_gap_slices: u64,
    gaps: Vec<(u64, u64)>,
    gaps_dropped: usize,
}

/// What a read returns.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Readout {
    pub window_ms: u32,
    /// Milliseconds since the call's audio started (the same clock as gather_speech) where
    /// the first window below begins; the windows follow on without gaps.
    pub from_ms: u64,
    /// Milliseconds since detection started, for the same point.
    pub from_detection_ms: u64,
    /// Average energy of each window as RMS level, dBFS (0 is full scale, -96 silence).
    pub rms_dbfs: Vec<f32>,
    /// Loudest sample of each window, dBFS.
    pub peak_dbfs: Vec<f32>,
    /// Share of each window that was sound (5 ms slices above silenceDbfs), percent.
    pub active_pct: Vec<u8>,
    /// The threshold between silence and sound, dBFS.
    pub silence_dbfs: f32,
    /// Longest stretch of silence since the last read (a gap still going on counts so far),
    /// ms. Music stays near zero; speech has pauses of hundreds of ms and more.
    pub longest_gap_ms: u64,
    /// Silent gaps of at least 200 ms that ended since the last read.
    pub gaps: Vec<Gap>,
    /// Silent right now for this long, ms (0 when there is sound).
    pub silent_for_ms: u64,
    /// Windows lost because they weren't read for a long time (oldest first).
    pub dropped: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<Summary>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    /// On the call's clock (as fromMs).
    pub start_ms: u64,
    pub length_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub windows: usize,
    pub min_rms_dbfs: f32,
    pub max_rms_dbfs: f32,
    pub mean_rms_dbfs: f32,
    pub max_peak_dbfs: f32,
    /// Share of the whole read that was sound, percent.
    pub active_pct: f32,
}

fn dbfs(x: f64) -> f32 {
    if x <= 0.0 {
        return FLOOR_DBFS;
    }
    let db = 20.0 * (x / 32768.0).log10();
    ((db.max(FLOOR_DBFS as f64) * 10.0).round() / 10.0) as f32
}

impl Meter {
    /// Start measuring at sample position `at`, in windows of `window_ms`; slices quieter
    /// than `silence_dbfs` are silence.
    pub fn new(window_ms: u32, silence_dbfs: f32, at: u64) -> Self {
        let window_ms = window_ms.clamp(MIN_WINDOW_MS, MAX_WINDOW_MS);
        let silence_dbfs = silence_dbfs.clamp(FLOOR_DBFS, 0.0);
        let amp = 32768.0 * 10f64.powf(silence_dbfs as f64 / 20.0);
        Meter {
            silence_dbfs,
            silence_power: amp * amp,
            slice_sq: 0.0,
            slice_n: 0,
            win_slices: 0,
            win_active: 0,
            gap_start: at,
            gap_slices: 0,
            pos: at,
            longest_gap_slices: 0,
            gaps: Vec::new(),
            gaps_dropped: 0,
            window_ms,
            window: (window_ms as u64 * RATE / 1000) as usize,
            sum_sq: 0.0,
            peak: 0,
            n: 0,
            done: VecDeque::new(),
            next_at: at,
            started_at: at,
            dropped: 0,
        }
    }

    pub fn window_ms(&self) -> u32 {
        self.window_ms
    }

    /// More audio (16 kHz mono).
    pub fn feed(&mut self, pcm: &[i16]) {
        for &s in pcm {
            let v = s as i32;
            self.sum_sq += (v * v) as f64;
            self.peak = self.peak.max(v.abs());
            self.n += 1;
            self.slice_sq += (v * v) as f64;
            self.slice_n += 1;
            if self.slice_n == SLICE {
                self.slice_done();
            }
            if self.n == self.window {
                let rms = (self.sum_sq / self.n as f64).sqrt();
                if self.done.len() >= MAX_WINDOWS {
                    self.done.pop_front();
                    self.next_at += self.window as u64;
                    self.dropped += 1;
                }
                let active = match (self.win_active * 100).checked_div(self.win_slices) {
                    Some(pct) => pct as u8,
                    // A window shorter than a slice: judge it by its own level.
                    None if self.sum_sq / self.n as f64 >= self.silence_power => 100,
                    None => 0,
                };
                self.done
                    .push_back((dbfs(rms), dbfs(self.peak as f64), active));
                self.sum_sq = 0.0;
                self.peak = 0;
                self.n = 0;
                self.win_slices = 0;
                self.win_active = 0;
            }
        }
    }

    /// A 5 ms slice is complete: sound or silence?
    fn slice_done(&mut self) {
        let start = self.pos;
        self.pos += SLICE as u64;
        let sound = self.slice_sq / SLICE as f64 >= self.silence_power;
        self.slice_sq = 0.0;
        self.slice_n = 0;
        self.win_slices += 1;
        if sound {
            self.win_active += 1;
            if self.gap_slices > 0 {
                self.end_gap();
            }
        } else {
            if self.gap_slices == 0 {
                self.gap_start = start;
            }
            self.gap_slices += 1;
            self.longest_gap_slices = self.longest_gap_slices.max(self.gap_slices);
        }
    }

    fn end_gap(&mut self) {
        if self.gap_slices * SLICE_MS >= GAP_MIN_MS {
            if self.gaps.len() < MAX_GAPS {
                self.gaps.push((self.gap_start, self.gap_slices));
            } else {
                self.gaps_dropped += 1;
            }
        }
        self.gap_slices = 0;
    }

    /// The finished windows since the last read; the meter carries on from there.
    pub fn take(&mut self) -> Readout {
        let ms = |samples: u64| samples * 1000 / RATE;
        let from = self.next_at;
        let windows: Vec<(f32, f32, u8)> = self.done.drain(..).collect();
        self.next_at += (windows.len() * self.window) as u64;
        let summary = (!windows.is_empty()).then(|| {
            let rms = windows.iter().map(|w| w.0);
            // Mean of the energy, not of the decibels, so a loud burst counts properly.
            let mean_power = windows
                .iter()
                .map(|w| 10f64.powf(w.0 as f64 / 10.0))
                .sum::<f64>()
                / windows.len() as f64;
            Summary {
                windows: windows.len(),
                min_rms_dbfs: rms.clone().fold(f32::INFINITY, f32::min),
                max_rms_dbfs: rms.fold(f32::NEG_INFINITY, f32::max),
                mean_rms_dbfs: ((10.0 * mean_power.log10()).max(FLOOR_DBFS as f64) * 10.0).round()
                    as f32
                    / 10.0,
                max_peak_dbfs: windows
                    .iter()
                    .map(|w| w.1)
                    .fold(f32::NEG_INFINITY, f32::max),
                active_pct: ((windows.iter().map(|w| w.2 as f32).sum::<f32>()
                    / windows.len() as f32)
                    * 10.0)
                    .round()
                    / 10.0,
            }
        });
        let gaps = std::mem::take(&mut self.gaps)
            .into_iter()
            .map(|(start, slices)| Gap {
                start_ms: ms(start),
                length_ms: slices * SLICE_MS,
            })
            .collect();
        // A gap going on now counts towards the next read's longest too.
        let longest = std::mem::replace(&mut self.longest_gap_slices, self.gap_slices);
        Readout {
            window_ms: self.window_ms,
            from_ms: ms(from),
            from_detection_ms: ms(from.saturating_sub(self.started_at)),
            rms_dbfs: windows.iter().map(|w| w.0).collect(),
            peak_dbfs: windows.iter().map(|w| w.1).collect(),
            active_pct: windows.iter().map(|w| w.2).collect(),
            silence_dbfs: self.silence_dbfs,
            longest_gap_ms: longest * SLICE_MS,
            gaps,
            silent_for_ms: self.gap_slices * SLICE_MS,
            dropped: std::mem::take(&mut self.dropped),
            summary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, n: usize) -> Vec<i16> {
        (0..n)
            .map(|i| {
                (amp * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 16000.0).sin()) as i16
            })
            .collect()
    }

    #[test]
    fn windows_report_rms_and_peak() {
        let mut m = Meter::new(100, DEFAULT_SILENCE_DBFS, 0);
        // 100 ms silence, 100 ms of a full-scale-ish sine, then half a window.
        m.feed(&vec![0; 1600]);
        m.feed(&tone(32767.0, 1600));
        m.feed(&tone(32767.0, 800));
        let r = m.take();
        assert_eq!(r.window_ms, 100);
        assert_eq!(r.from_ms, 0);
        assert_eq!(r.rms_dbfs.len(), 2);
        assert_eq!(r.rms_dbfs[0], FLOOR_DBFS);
        // A sine's RMS is 3 dB under its peak.
        assert!((r.rms_dbfs[1] + 3.0).abs() < 0.2, "{:?}", r.rms_dbfs);
        assert!(r.peak_dbfs[1] > -0.1);
        let s = r.summary.unwrap();
        assert_eq!(s.windows, 2);
        assert_eq!(s.min_rms_dbfs, FLOOR_DBFS);
        // Energy mean of silence and -3 dB is about -6 dB.
        assert!((s.mean_rms_dbfs + 6.0).abs() < 0.3, "{}", s.mean_rms_dbfs);

        // The next read carries on where this one stopped; the half window is finished.
        m.feed(&tone(3276.7, 800));
        let r = m.take();
        assert_eq!(r.from_ms, 200);
        assert_eq!(r.rms_dbfs.len(), 1);
        assert!(m.take().rms_dbfs.is_empty());
    }

    #[test]
    fn detection_time_is_relative_to_its_start() {
        let mut m = Meter::new(20, DEFAULT_SILENCE_DBFS, 16_000);
        m.feed(&vec![1000; 320 * 3]);
        let r = m.take();
        assert_eq!(r.from_ms, 1000);
        assert_eq!(r.from_detection_ms, 0);
        assert_eq!(r.rms_dbfs.len(), 3);
        let r = m.take();
        assert_eq!(r.from_detection_ms, 60);
        assert!(r.summary.is_none());
    }

    #[test]
    fn unread_windows_are_dropped_oldest_first() {
        let mut m = Meter::new(10, DEFAULT_SILENCE_DBFS, 0);
        m.feed(&vec![0; 160 * (MAX_WINDOWS + 5)]);
        let r = m.take();
        assert_eq!(r.rms_dbfs.len(), MAX_WINDOWS);
        assert_eq!(r.dropped, 5);
        assert_eq!(r.from_ms, 50);
    }

    #[test]
    fn continuity_tells_music_from_a_prompt() {
        // "Music": sound all the way, with a 10 ms dip now and then.
        let mut m = Meter::new(100, DEFAULT_SILENCE_DBFS, 0);
        for _ in 0..20 {
            m.feed(&tone(8000.0, 1440));
            m.feed(&vec![0; 160]);
        }
        let r = m.take();
        assert!(r.longest_gap_ms <= 10, "{}", r.longest_gap_ms);
        assert!(r.gaps.is_empty());
        assert!(r.summary.unwrap().active_pct > 85.0);

        // "A prompt": a phrase, a 600 ms pause, another phrase, then silence.
        let mut m = Meter::new(100, DEFAULT_SILENCE_DBFS, 0);
        m.feed(&tone(8000.0, 16_000));
        m.feed(&vec![0; 9600]);
        m.feed(&tone(8000.0, 8000));
        m.feed(&vec![0; 16_000]);
        let r = m.take();
        assert_eq!(r.gaps.len(), 1, "{:?}", r.gaps);
        assert_eq!(r.gaps[0].start_ms, 1000);
        assert_eq!(r.gaps[0].length_ms, 600);
        // The silence at the end is still going on: longest so far, and silent for 1 s.
        assert_eq!(r.longest_gap_ms, 1000);
        assert_eq!(r.silent_for_ms, 1000);
        assert_eq!(r.active_pct[0], 100);
        assert_eq!(*r.active_pct.last().unwrap(), 0);
        // When the sound comes back, the gap is listed once, with its full length.
        m.feed(&vec![0; 1600]);
        m.feed(&tone(8000.0, 1600));
        let r = m.take();
        assert_eq!(r.gaps.len(), 1);
        assert_eq!(r.gaps[0].start_ms, 2100);
        assert_eq!(r.gaps[0].length_ms, 1100);
        assert_eq!(r.silent_for_ms, 0);
    }

    #[test]
    fn window_length_is_clamped() {
        assert_eq!(Meter::new(1, -45.0, 0).window_ms(), MIN_WINDOW_MS);
        assert_eq!(Meter::new(60_000, -45.0, 0).window_ms(), MAX_WINDOW_MS);
    }
}
