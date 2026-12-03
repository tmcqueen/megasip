//! Voice activity: per-call audio at 16 kHz in, voiced runs out, and the pure function
//! that groups runs into utterances for `gather_speech`.
//!
//! Two layers, on purpose:
//! - [`Segmenter`] turns per-frame voice scores (earshot, 16 ms frames) into *runs* of
//!   voice with a short hangover. It knows nothing about prompts or silence windows.
//! - [`next_utterance`] groups runs into one utterance using the caller's end-of-speech
//!   silence window, so each `gather_speech` can pick its own window ("for billing...
//!   press 1" stays one prompt with 800 ms, splits in two with 300 ms) over the same
//!   captured audio.
//!
//! Positions are sample indexes at 16 kHz from the start of the call's audio.

use std::collections::VecDeque;

pub const RATE: u64 = 16_000;
/// earshot's frame: 256 samples, 16 ms.
pub const FRAME: usize = 256;

pub fn ms_to_samples(ms: u64) -> u64 {
    ms * RATE / 1000
}
pub fn samples_to_ms(s: u64) -> u64 {
    s * 1000 / RATE
}

/// Thresholds for turning frame scores into runs.
#[derive(Clone, Copy, Debug)]
pub struct VadParams {
    /// A frame scoring at least this is voice...
    pub attack: f32,
    /// ...and once in a run, a frame below this is silence.
    pub release: f32,
    /// This many voiced frames in a row start a run (filters clicks and DTMF blips).
    pub start_frames: u32,
    /// This many silent frames in a row end a run (bridges the gaps between words).
    pub hangover_frames: u32,
}

impl Default for VadParams {
    fn default() -> Self {
        VadParams {
            attack: 0.5,
            release: 0.3,
            start_frames: 3,     // 48 ms
            hangover_frames: 12, // 192 ms
        }
    }
}

/// A stretch of voice, [start, end) in samples. `end` is the end of the last voiced
/// frame, not of the hangover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub start: u64,
    pub end: u64,
}

/// Frame scores in, runs out. Pure apart from its own counters.
#[derive(Debug)]
pub struct Segmenter {
    p: VadParams,
    /// Frames seen so far.
    frame: u64,
    /// Voiced frames in a row while idle, and where the streak began.
    streak: u32,
    streak_start: u64,
    /// The run in progress: where it began, the end of its last voiced frame, and the
    /// silent frames since.
    open: Option<(u64, u64, u32)>,
}

impl Segmenter {
    pub fn new(p: VadParams) -> Self {
        Segmenter {
            p,
            frame: 0,
            streak: 0,
            streak_start: 0,
            open: None,
        }
    }

    /// The run in progress, if any: (start, end of its last voiced frame).
    pub fn open(&self) -> Option<(u64, u64)> {
        self.open.map(|(s, e, _)| (s, e))
    }

    /// Feed one frame's voice score; returns a run when one has just ended.
    pub fn push(&mut self, score: f32) -> Option<Run> {
        let start = self.frame * FRAME as u64;
        let end = start + FRAME as u64;
        self.frame += 1;
        match self.open.as_mut() {
            Some((s, last_end, quiet)) => {
                if score >= self.p.release {
                    *last_end = end;
                    *quiet = 0;
                    None
                } else {
                    *quiet += 1;
                    if *quiet >= self.p.hangover_frames {
                        let run = Run {
                            start: *s,
                            end: *last_end,
                        };
                        self.open = None;
                        self.streak = 0;
                        Some(run)
                    } else {
                        None
                    }
                }
            }
            None => {
                if score >= self.p.attack {
                    if self.streak == 0 {
                        self.streak_start = start;
                    }
                    self.streak += 1;
                    if self.streak >= self.p.start_frames {
                        self.open = Some((self.streak_start, end, 0));
                    }
                } else {
                    self.streak = 0;
                }
                None
            }
        }
    }

    /// The audio stopped for good (the call ended): close the run in progress.
    pub fn finish(&mut self) -> Option<Run> {
        self.open.take().map(|(start, end, _)| Run { start, end })
    }
}

/// What `gather_speech` sees when it looks at a call's runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Utterance {
    /// No voice after the cursor yet.
    Nothing,
    /// Voice started at `start` and hasn't been followed by a long enough silence yet;
    /// `end` is the end of the latest voice so far.
    Open { start: u64, end: u64 },
    /// A whole utterance: voice from `start` to `end`, then at least the silence window.
    Done { start: u64, end: u64 },
}

/// The first utterance at or after `cursor`: runs closer together than `silence` samples
/// are one utterance. `open` is the run still in progress, `now` how much audio there is.
pub fn next_utterance(
    runs: &VecDeque<Run>,
    open: Option<(u64, u64)>,
    cursor: u64,
    now: u64,
    silence: u64,
) -> Utterance {
    let mut it = runs
        .iter()
        .copied()
        .filter(|r| r.end > cursor)
        .map(|r| (r.start.max(cursor), r.end, false))
        .chain(
            open.filter(|(_, e)| *e > cursor)
                .map(|(s, e)| (s.max(cursor), e, true)),
        );
    let Some((start, mut end, mut still_open)) = it.next() else {
        return Utterance::Nothing;
    };
    for (s, e, o) in it {
        if s.saturating_sub(end) < silence {
            end = end.max(e);
            still_open |= o;
        } else {
            // A gap long enough to end the utterance, already heard.
            return Utterance::Done { start, end };
        }
    }
    if !still_open && now.saturating_sub(end) >= silence {
        Utterance::Done { start, end }
    } else {
        Utterance::Open { start, end }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(seg: &mut Segmenter, score: f32, n: usize) -> Vec<Run> {
        (0..n).filter_map(|_| seg.push(score)).collect()
    }

    #[test]
    fn short_blips_are_not_voice() {
        let mut s = Segmenter::new(VadParams::default());
        let mut runs = frames(&mut s, 0.9, 2);
        runs.extend(frames(&mut s, 0.0, 50));
        assert!(runs.is_empty());
        assert!(s.open().is_none());
    }

    #[test]
    fn a_run_ends_after_the_hangover() {
        let mut s = Segmenter::new(VadParams::default());
        frames(&mut s, 0.0, 10);
        frames(&mut s, 0.9, 50);
        // A short dip between words keeps the run going.
        frames(&mut s, 0.1, 5);
        frames(&mut s, 0.9, 10);
        let runs = frames(&mut s, 0.0, 30);
        assert_eq!(
            runs,
            vec![Run {
                start: 10 * FRAME as u64,
                end: 75 * FRAME as u64
            }]
        );
    }

    #[test]
    fn finish_closes_an_open_run() {
        let mut s = Segmenter::new(VadParams::default());
        frames(&mut s, 0.9, 20);
        assert_eq!(
            s.finish(),
            Some(Run {
                start: 0,
                end: 20 * FRAME as u64
            })
        );
    }

    fn ms(v: u64) -> u64 {
        ms_to_samples(v)
    }
    fn run(a: u64, b: u64) -> Run {
        Run {
            start: ms(a),
            end: ms(b),
        }
    }

    #[test]
    fn the_silence_window_decides_what_is_one_prompt() {
        // "For billing..." (0-1.2 s), 600 ms pause, "...press 1" (1.8-2.6 s).
        let runs: VecDeque<Run> = [run(0, 1200), run(1800, 2600)].into();
        let now = ms(5000);
        assert_eq!(
            next_utterance(&runs, None, 0, now, ms(800)),
            Utterance::Done {
                start: 0,
                end: ms(2600)
            }
        );
        assert_eq!(
            next_utterance(&runs, None, 0, now, ms(300)),
            Utterance::Done {
                start: 0,
                end: ms(1200)
            }
        );
        // After the first part was taken, the next gather gets the second.
        assert_eq!(
            next_utterance(&runs, None, ms(1200), now, ms(300)),
            Utterance::Done {
                start: ms(1800),
                end: ms(2600)
            }
        );
        assert_eq!(
            next_utterance(&runs, None, ms(2600), now, ms(800)),
            Utterance::Nothing
        );
    }

    #[test]
    fn an_utterance_is_open_until_the_silence_has_passed() {
        let runs: VecDeque<Run> = [run(0, 1000)].into();
        assert_eq!(
            next_utterance(&runs, None, 0, ms(1500), ms(800)),
            Utterance::Open {
                start: 0,
                end: ms(1000)
            }
        );
        assert_eq!(
            next_utterance(&runs, None, 0, ms(1800), ms(800)),
            Utterance::Done {
                start: 0,
                end: ms(1000)
            }
        );
        // Still talking.
        assert_eq!(
            next_utterance(&runs, Some((ms(1500), ms(2000))), 0, ms(2000), ms(800)),
            Utterance::Open {
                start: 0,
                end: ms(2000)
            }
        );
        // A new run that began after a long gap doesn't hold the first one open.
        assert_eq!(
            next_utterance(&runs, Some((ms(3000), ms(3100))), 0, ms(3100), ms(800)),
            Utterance::Done {
                start: 0,
                end: ms(1000)
            }
        );
    }
}
