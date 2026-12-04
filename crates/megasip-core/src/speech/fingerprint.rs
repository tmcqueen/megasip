//! Audio fingerprints for recorded prompts: is this call playing `main-menu.wav`?
//!
//! The recognizer turns speech into words, which is right for an IVR we don't know. For
//! one whose prompt recordings we have (our own), comparing the audio itself is cheaper,
//! needs no model and never mishears: the same recording, sent over a phone line, still
//! has the same fingerprint.
//!
//! The fingerprint is a Haitsma-Kalker ("Philips") style one, adapted to phone speech:
//!
//! - **Frames.** 128 ms windows every 8 ms of 16 kHz audio (the speech capture's rate).
//! - **Bands.** 33 log-spaced bands from 300 to 3400 Hz, the band a narrowband call
//!   carries, so a wideband studio recording and its G.711 or G.729 copy look alike.
//! - **Bits.** Bit `m` of frame `n` is the sign of the band energy's change across
//!   neighbouring bands, between frame `n - 1` and `n`. A level change, a codec's tilt or
//!   line noise moves energies but rarely flips that sign. 32 bits a frame, one `u32`.
//! - **Quiet frames** of a prompt (pauses, its fade-in and tail) count for nothing: their
//!   bits are noise in both the recording and the call.
//!
//! Matching slides a prompt's frames along the call's and counts differing bits (the bit
//! error rate, BER: 0 identical, 0.5 unrelated). The prompt is scored in blocks of about
//! 0.3 s, each allowed to shift a few frames on its own (a far end's playout can slip a
//! little); a match needs a low BER overall **and** in every block, so "For billing,
//! press 1" doesn't pass for "For billing, press 2" just because most of it agrees.
//!
//! Everything here is a pure function of the audio: same audio in, same answer out.

use realfft::{RealFftPlanner, RealToComplex};
use serde::Serialize;
use std::sync::Arc;

/// Sample rate fingerprints are taken at (the speech capture's).
pub const RATE: u32 = 16_000;
/// Window and hop, in samples.
pub const WIN: usize = 2048;
pub const HOP: usize = 128;
const BANDS: usize = 33;
const LO_HZ: f32 = 300.0;
const HI_HZ: f32 = 3400.0;

/// Template frames per scoring block (~0.3 s).
const BLOCK: usize = 40;
/// How far (frames) each block may shift from where the prompt's start puts it.
const SLIP: isize = 3;
/// A frame is quiet when it's this far (dB) below the prompt's loudest frame.
const QUIET_DB: f32 = 30.0;
/// ...or below this absolute level (dB of the band energy sum; full-scale noise ~ 140).
const FLOOR_DB: f32 = 60.0;
/// A block with fewer loud frames than this isn't scored on its own.
const MIN_BLOCK_FRAMES: usize = 12;

/// Pass thresholds: overall BER, and BER of the worst block.
pub const MAX_BER: f32 = 0.30;
pub const MAX_BLOCK_BER: f32 = 0.36;
/// The cheap first look at an offset (its first block, unshifted) must be below this.
const PRESCREEN_BER: f32 = 0.42;

/// Frames past a hit's end before it can't change any more.
pub const SETTLE: usize = SLIP as usize * 2 + 1;

/// Shortest prompt (loud frames) worth matching: shorter ones match too easily.
pub const MIN_FRAMES: usize = 40;

pub fn frames_to_ms(f: u64) -> u64 {
    f * HOP as u64 * 1000 / RATE as u64
}

pub fn ms_to_frames(ms: u64) -> u64 {
    ms * RATE as u64 / (1000 * HOP as u64)
}

/// Frame `k` of a stream covers samples [k * HOP, k * HOP + WIN): the sample at its
/// middle, which is where a prompt matched from frame `k` is taken to start.
pub fn frame_to_sample(k: u64) -> u64 {
    k * HOP as u64 + WIN as u64 / 2
}

/// Turns audio into frames of bits, as it arrives.
pub struct Fingerprinter {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// FFT bin ranges of the bands.
    bands: Vec<(usize, usize)>,
    /// Samples from the next frame's start on.
    pending: Vec<f32>,
    prev: Option<[f32; BANDS]>,
    /// Frames produced (the next frame's index).
    pub next: u64,
    buf: Vec<f32>,
    spec: Vec<realfft::num_complex::Complex<f32>>,
}

/// One frame: its bits and loudness (dB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub bits: u32,
    pub db: f32,
}

impl Default for Fingerprinter {
    fn default() -> Self {
        Self::new()
    }
}

impl Fingerprinter {
    pub fn new() -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WIN);
        let window = (0..WIN)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / WIN as f32).cos())
            .collect();
        let hz_per_bin = RATE as f32 / WIN as f32;
        let edge = |i: usize| LO_HZ * (HI_HZ / LO_HZ).powf(i as f32 / BANDS as f32);
        let bands = (0..BANDS)
            .map(|b| {
                let lo = (edge(b) / hz_per_bin).round() as usize;
                let hi = ((edge(b + 1) / hz_per_bin).round() as usize).max(lo + 1);
                (lo, hi)
            })
            .collect();
        let spec = fft.make_output_vec();
        Fingerprinter {
            fft,
            window,
            bands,
            pending: Vec::with_capacity(WIN * 2),
            prev: None,
            next: 0,
            buf: vec![0.0; WIN],
            spec,
        }
    }

    /// Feed audio (16 kHz mono); returns the frames it completes. The first frame of a
    /// stream has no predecessor: its bits are all zero and it is marked silent.
    pub fn push(&mut self, pcm: &[i16], out: &mut Vec<Frame>) {
        self.pending.extend(pcm.iter().map(|&s| s as f32));
        let mut at = 0;
        while self.pending.len() - at >= WIN {
            for (i, b) in self.buf.iter_mut().enumerate() {
                *b = self.pending[at + i] * self.window[i];
            }
            let _ = self.fft.process(&mut self.buf, &mut self.spec);
            let mut e = [0f32; BANDS];
            for (b, &(lo, hi)) in self.bands.iter().enumerate() {
                e[b] = self.spec[lo..hi].iter().map(|c| c.norm_sqr()).sum();
            }
            let total: f32 = e.iter().sum();
            let db = 10.0 * (total + 1.0).log10();
            let frame = match &self.prev {
                Some(p) => {
                    let mut bits = 0u32;
                    for m in 0..BANDS - 1 {
                        let d = (e[m] - e[m + 1]) - (p[m] - p[m + 1]);
                        if d > 0.0 {
                            bits |= 1 << m;
                        }
                    }
                    Frame { bits, db }
                }
                None => Frame { bits: 0, db: 0.0 },
            };
            self.prev = Some(e);
            out.push(frame);
            self.next += 1;
            at += HOP;
        }
        self.pending.drain(..at);
    }
}

/// Fingerprint a whole recording (16 kHz mono).
pub fn frames_of(pcm: &[i16]) -> Vec<Frame> {
    let mut f = Fingerprinter::new();
    let mut out = Vec::with_capacity(pcm.len() / HOP + 1);
    f.push(pcm, &mut out);
    out
}

/// A prompt recording, ready to look for.
#[derive(Clone, Debug)]
pub struct Template {
    pub bits: Vec<u32>,
    /// Which frames count (loud enough).
    pub loud: Vec<bool>,
    /// Where the kept frames start in the recording (its leading silence trimmed).
    pub lead_frames: usize,
    /// Scoring blocks: (first frame, frames, loud frames).
    blocks: Vec<(usize, usize, usize)>,
    pub loud_frames: usize,
}

impl Template {
    /// From a recording (16 kHz mono). None if it's too short or quiet to match reliably.
    pub fn new(pcm: &[i16]) -> Option<Template> {
        Self::from_frames(&frames_of(pcm))
    }

    pub fn from_frames(frames: &[Frame]) -> Option<Template> {
        let peak = frames.iter().map(|f| f.db).fold(0f32, f32::max);
        let gate = (peak - QUIET_DB).max(FLOOR_DB);
        let loud: Vec<bool> = frames.iter().map(|f| f.db >= gate).collect();
        let first = loud.iter().position(|&l| l)?;
        let last = loud.iter().rposition(|&l| l)?;
        let bits: Vec<u32> = frames[first..=last].iter().map(|f| f.bits).collect();
        let loud: Vec<bool> = loud[first..=last].to_vec();
        let loud_frames = loud.iter().filter(|&&l| l).count();
        if loud_frames < MIN_FRAMES {
            return None;
        }
        // Even blocks of about BLOCK frames.
        let n = bits.len();
        let count = (n + BLOCK / 2) / BLOCK;
        let count = count.max(1);
        let blocks = (0..count)
            .map(|b| {
                let s = b * n / count;
                let e = (b + 1) * n / count;
                (s, e - s, loud[s..e].iter().filter(|&&l| l).count())
            })
            .collect();
        Some(Template {
            bits,
            loud,
            lead_frames: first,
            blocks,
            loud_frames,
        })
    }

    pub fn len(&self) -> usize {
        self.bits.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bits.is_empty()
    }

    /// Differing bits and bits compared for block `b` placed at `at` in `hay`
    /// (None if it doesn't fit).
    fn block_errors(&self, b: usize, hay: &[u32], at: isize) -> Option<(u32, u32)> {
        let (s, n, _) = self.blocks[b];
        if at < 0 || at as usize + n > hay.len() {
            return None;
        }
        let at = at as usize;
        let mut err = 0;
        let mut cmp = 0;
        for i in 0..n {
            if self.loud[s + i] {
                err += (self.bits[s + i] ^ hay[at + i]).count_ones();
                cmp += 32;
            }
        }
        Some((err, cmp))
    }

    /// Score the template with its first frame at `at` in `hay`. With `partial`, a
    /// template running past the end of `hay` (a prompt still playing) is scored on the
    /// blocks that are there, if they hold at least MIN_FRAMES loud frames; without it,
    /// the whole template must fit.
    pub fn score_at(&self, hay: &[u32], at: usize, partial: bool) -> Option<Score> {
        let mut err = 0u32;
        let mut cmp = 0u32;
        let mut worst = 0f32;
        let mut max_slip = 0u32;
        let mut loud_scored = 0usize;
        let mut complete = true;
        for b in 0..self.blocks.len() {
            let (s, n, loud) = self.blocks[b];
            let base = (at + s) as isize;
            if partial && base as usize + n + SLIP as usize > hay.len() {
                complete = false;
                break;
            }
            let mut best: Option<(u32, u32, isize)> = None;
            for d in -SLIP..=SLIP {
                if let Some((e, c)) = self.block_errors(b, hay, base + d) {
                    let better = match best {
                        None => true,
                        Some((be, _, bd)) => e < be || (e == be && d.abs() < bd.abs()),
                    };
                    if better {
                        best = Some((e, c, d));
                    }
                }
            }
            let (e, c, d) = best?;
            if loud == 0 {
                continue;
            }
            err += e;
            cmp += c;
            loud_scored += loud;
            max_slip = max_slip.max(d.unsigned_abs() as u32);
            if loud >= MIN_BLOCK_FRAMES {
                worst = worst.max(e as f32 / c as f32);
            }
        }
        if cmp == 0 || loud_scored < MIN_FRAMES.min(self.loud_frames) {
            return None;
        }
        Some(Score {
            ber: err as f32 / cmp as f32,
            worst_block_ber: worst,
            max_slip,
            complete,
        })
    }

    /// The quick look: the first block with enough loud frames, unshifted.
    fn prescreen(&self, hay: &[u32], at: usize) -> bool {
        let b = self
            .blocks
            .iter()
            .position(|&(_, _, l)| l >= MIN_BLOCK_FRAMES)
            .unwrap_or(0);
        match self.block_errors(b, hay, (at + self.blocks[b].0) as isize) {
            Some((e, c)) if c > 0 => (e as f32 / c as f32) < PRESCREEN_BER,
            _ => false,
        }
    }

    /// Every place the template matches in `hay` with its first frame at `from` or later:
    /// the best-scoring offset of each run of passing offsets.
    ///
    /// `complete`: no more audio will follow `hay`. Otherwise the result can also hold
    /// one pending hit at the end: the prompt may still be playing (scored on what has
    /// arrived), or its run of passing offsets may still improve. Look again with more
    /// audio before trusting a pending hit.
    pub fn find(&self, hay: &[u32], from: usize, complete: bool) -> Vec<Hit> {
        let mut out = Vec::new();
        let n = self.len();
        let mut run: Option<Hit> = None;
        let mut gap = 0usize;
        for at in from..hay.len() {
            let fits = at + n <= hay.len();
            if !fits && complete {
                break;
            }
            let s = if self.prescreen(hay, at) {
                self.score_at(hay, at, !fits).filter(Score::passes)
            } else {
                None
            };
            match s {
                Some(s) => {
                    gap = 0;
                    let better = run.as_ref().is_none_or(|r| s.ber < r.score.ber);
                    if better {
                        run = Some(Hit {
                            at,
                            len: n,
                            score: s,
                            pending: !s.complete,
                        });
                    }
                }
                None => {
                    gap += 1;
                    // A run ends after a stretch of failing offsets as long as the slip room.
                    if gap > SLIP as usize * 2 {
                        if let Some(r) = run.take() {
                            out.push(r);
                        }
                    }
                }
            }
        }
        if let Some(mut r) = run {
            if !complete && !r.pending {
                // Offsets after the last one tried may still beat it.
                r.pending = hay.len() < r.at + n + SETTLE;
            }
            out.push(r);
        }
        out
    }
}

/// How well a template matched at one place.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Score {
    /// Bit error rate over the prompt's loud frames (0 identical, 0.5 unrelated).
    pub ber: f32,
    /// The worst ~0.3 s block's.
    pub worst_block_ber: f32,
    /// The furthest any block had to shift (frames of 8 ms).
    pub max_slip: u32,
    /// Scored over the whole prompt (not only the part that has played so far).
    #[serde(skip)]
    pub complete: bool,
}

impl Score {
    pub fn passes(&self) -> bool {
        self.ber <= MAX_BER && self.worst_block_ber <= MAX_BLOCK_BER
    }

    /// 0..1, 1 identical and 0 no better than chance: easier to read than a BER.
    pub fn similarity(&self) -> f64 {
        ((1.0 - 2.0 * self.ber as f64).clamp(0.0, 1.0) * 1000.0).round() / 1000.0
    }
}

/// A template found with its first frame at `at` (of the frames it was looked for in).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub at: usize,
    /// The template's length in frames: the hit spans [at, at + len).
    pub len: usize,
    pub score: Score,
    /// Not final yet (see [`Template::find`]).
    pub pending: bool,
}

impl Hit {
    pub fn end(&self) -> usize {
        self.at + self.len
    }

    /// Do two hits cover mostly the same audio (over half of the shorter)?
    fn overlaps(&self, o: &Hit) -> bool {
        let lo = self.at.max(o.at);
        let hi = self.end().min(o.end());
        hi > lo && (hi - lo) * 2 > self.len.min(o.len)
    }
}

/// A library prompt identified in the audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// Index of the template it matched.
    pub prompt: usize,
    pub hit: Hit,
    /// The best other prompt that also matched there (and lost).
    pub runner_up: Option<(usize, Score)>,
}

/// What a set of prompts identifies in `hay` from frame `from` on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Identified {
    /// Settled identifications, in the order they play.
    pub found: Vec<Found>,
    /// The first frame of audio that can't be settled yet: a prompt that may still be
    /// playing there (None when nothing is pending). Found items starting after it may
    /// still change.
    pub pending_from: Option<usize>,
}

/// Identify which of `templates` play in `hay`. Where several match the same audio
/// (one prompt's recording contains another's, or two differ only in a word), the
/// lowest bit error rate wins: so keep every prompt an IVR can play in its library,
/// "press 1" and "press 2" alike, and the right one is picked.
pub fn identify(templates: &[&Template], hay: &[u32], from: usize, complete: bool) -> Identified {
    let mut hits: Vec<(usize, Hit)> = Vec::new();
    for (i, t) in templates.iter().enumerate() {
        for h in t.find(hay, from, complete) {
            hits.push((i, h));
        }
    }
    // Best first; ties broken so the answer never depends on the order of the library.
    hits.sort_by(|a, b| {
        a.1.score
            .ber
            .total_cmp(&b.1.score.ber)
            .then(b.1.len.cmp(&a.1.len))
            .then(a.1.at.cmp(&b.1.at))
            .then(a.0.cmp(&b.0))
    });
    let mut kept: Vec<Found> = Vec::new();
    for (i, h) in hits {
        match kept.iter_mut().find(|k| k.hit.overlaps(&h)) {
            Some(k) => {
                if k.runner_up.is_none() && k.prompt != i {
                    k.runner_up = Some((i, h.score));
                }
            }
            None => kept.push(Found {
                prompt: i,
                hit: h,
                runner_up: None,
            }),
        }
    }
    let pending_from = kept
        .iter()
        .filter(|k| k.hit.pending)
        .map(|k| k.hit.at)
        .min();
    let mut found: Vec<Found> = kept.into_iter().filter(|k| !k.hit.pending).collect();
    found.sort_by_key(|k| (k.hit.at, k.prompt));
    Identified {
        found,
        pending_from,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Speech-like test audio: a pseudo-random sequence of "syllables" (tones with
    /// harmonics, moving pitch, amplitude envelopes), deterministic per seed.
    pub(crate) fn babble(seed: u64, secs: f32) -> Vec<i16> {
        let mut x = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 10_000) as f32 / 10_000.0
        };
        let n = (secs * RATE as f32) as usize;
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let len = (0.12 + rnd() * 0.25) * RATE as f32;
            let f0 = 90.0 + rnd() * 160.0;
            let glide = (rnd() - 0.5) * 80.0;
            let formant = 500.0 + rnd() * 2200.0;
            let formant2 = 1000.0 + rnd() * 2000.0;
            let gap = rnd() < 0.25;
            let len = len as usize;
            let mut ph = 0f32;
            for i in 0..len {
                let t = i as f32 / len as f32;
                let env = (std::f32::consts::PI * t).sin().powf(0.6);
                let f = f0 + glide * t;
                ph += f / RATE as f32;
                let mut s = 0f32;
                if !gap {
                    for h in 1..=24 {
                        let hf = f * h as f32;
                        if hf > 3800.0 {
                            break;
                        }
                        let g1 = 1.0 / (1.0 + ((hf - formant) / 180.0).powi(2));
                        let g2 = 0.6 / (1.0 + ((hf - formant2) / 250.0).powi(2));
                        s += (g1 + g2) * (2.0 * std::f32::consts::PI * ph * h as f32).sin();
                    }
                }
                out.push((s * env * 6000.0).clamp(-32000.0, 32000.0) as i16);
            }
        }
        out.truncate(n);
        out
    }

    fn silence(ms: u64) -> Vec<i16> {
        vec![0; (ms * RATE as u64 / 1000) as usize]
    }

    /// Phone-line damage: 8 kHz G.711 mu-law round trip, a level change and a little noise.
    pub(crate) fn phone_line(pcm: &[i16], gain: f32, seed: u64) -> Vec<i16> {
        use crate::media::dsp::Resampler;
        let narrow = Resampler::new(RATE, 8000).process(pcm);
        let mut x = seed | 1;
        let coded: Vec<i16> = narrow
            .iter()
            .map(|&s| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let noise = (x % 200) as f32 - 100.0;
                let v = (s as f32 * gain + noise).clamp(-32000.0, 32000.0) as i16;
                mulaw_decode(mulaw_encode(v))
            })
            .collect();
        Resampler::new(8000, RATE).process(&coded)
    }

    fn mulaw_encode(s: i16) -> u8 {
        let sign = if s < 0 { 0x80 } else { 0 };
        let v = (s as i32).abs().min(32635) + 0x84;
        let mut exp = 7;
        let mut mask = 0x4000;
        while exp > 0 && v & mask == 0 {
            exp -= 1;
            mask >>= 1;
        }
        let mant = (v >> (exp + 3)) & 0x0f;
        !((sign | (exp << 4) | mant) as u8)
    }

    fn mulaw_decode(u: u8) -> i16 {
        let u = !u;
        let sign = u & 0x80;
        let exp = (u >> 4) & 0x07;
        let mant = u & 0x0f;
        let v = (((mant as i32) << 3) + 0x84) << exp;
        let v = v - 0x84;
        (if sign != 0 { -v } else { v }) as i16
    }

    fn bits(pcm: &[i16]) -> Vec<u32> {
        frames_of(pcm).iter().map(|f| f.bits).collect()
    }

    #[test]
    fn a_prompt_is_found_where_it_plays_over_a_phone_line() {
        let prompt = babble(1, 2.0);
        let t = Template::new(&prompt).expect("long enough");
        let mut call = silence(700);
        call.extend(babble(9, 1.5));
        call.extend(silence(300));
        call.extend(&prompt);
        call.extend(silence(500));
        let call = phone_line(&call, 0.4, 3);
        let hits = t.find(&bits(&call), 0, true);
        assert_eq!(hits.len(), 1, "{hits:?}");
        let h = hits[0];
        assert!(h.score.passes() && h.score.ber < 0.2, "{h:?}");
        // Starts 2.5 s in (+ the prompt's own trimmed lead-in), to within a few frames.
        let start_ms = frames_to_ms(h.at as u64) as i64;
        let expected = 2500 + frames_to_ms(t.lead_frames as u64) as i64;
        assert!(
            (start_ms - expected).abs() <= 40,
            "{start_ms} vs {expected}"
        );
    }

    #[test]
    fn other_audio_does_not_match() {
        let t = Template::new(&babble(1, 2.0)).unwrap();
        for seed in 2..12 {
            let other = phone_line(&babble(seed, 6.0), 1.0, seed);
            assert!(t.find(&bits(&other), 0, true).is_empty(), "seed {seed}");
        }
        assert!(t.find(&bits(&silence(5000)), 0, true).is_empty());
    }

    #[test]
    fn a_different_ending_fails_the_worst_block() {
        // Same first 1.6 s, different last 0.6 s: "press 1" vs "press 2".
        let common = babble(5, 1.6);
        let mut one = common.clone();
        one.extend(babble(6, 0.6));
        let mut two = common;
        two.extend(babble(7, 0.6));
        let t = Template::new(&one).unwrap();
        let hay = bits(&phone_line(&two, 1.0, 1));
        let best = (0..hay.len().saturating_sub(t.len()))
            .filter_map(|at| t.score_at(&hay, at, false))
            .min_by(|a, b| a.ber.total_cmp(&b.ber))
            .unwrap();
        assert!(!best.passes(), "{best:?}");
        assert!(t.find(&hay, 0, true).is_empty());
    }

    #[test]
    fn mulaw_round_trips_closely() {
        for s in [-30000i16, -1000, -10, 0, 10, 1000, 30000] {
            let d = mulaw_decode(mulaw_encode(s));
            assert!(
                (d as i32 - s as i32).abs() <= (s as i32).abs() / 16 + 8,
                "{s} {d}"
            );
        }
    }

    /// Calibration over real recordings: FP_EVAL_DIR holds lib/*.wav (prompts) and
    /// calls/*.wav (recordings of calls playing them). Prints what is identified where,
    /// and when a live call would have settled each answer:
    /// FP_EVAL_DIR=/path cargo test -p megasip-core --lib eval_dir -- --ignored --nocapture
    #[test]
    #[ignore]
    fn eval_dir() {
        let Ok(dir) = std::env::var("FP_EVAL_DIR") else {
            return;
        };
        let load = |p: &std::path::Path| {
            let pcm = crate::media::dsp::load_sound_max(p.to_str().unwrap(), 600)
                .unwrap()
                .0;
            crate::media::dsp::Resampler::new(48_000, RATE).process(&pcm)
        };
        let mut lib: Vec<(String, Template)> = Vec::new();
        let mut names: Vec<_> = std::fs::read_dir(format!("{dir}/lib"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        names.sort();
        for p in names {
            let t = Template::new(&load(&p)).unwrap();
            lib.push((p.file_stem().unwrap().to_string_lossy().into(), t));
        }
        let mut calls: Vec<_> = std::fs::read_dir(format!("{dir}/calls"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        calls.sort();
        let ts: Vec<&Template> = lib.iter().map(|(_, t)| t).collect();
        for c in calls {
            let hay = bits(&load(&c));
            println!("== {}", c.file_name().unwrap().to_string_lossy());
            let full = identify(&ts, &hay, 0, true);
            for f in &full.found {
                println!(
                    "  {:6.2}-{:6.2}s {:16} ber {:.3} worst {:.3} runner-up {:?}",
                    frame_to_sample(f.hit.at as u64) as f32 / 16000.0,
                    frame_to_sample(f.hit.end() as u64) as f32 / 16000.0,
                    lib[f.prompt].0,
                    f.hit.score.ber,
                    f.hit.score.worst_block_ber,
                    f.runner_up
                        .map(|(i, s)| format!("{} {:.3}", lib[i].0, s.ber))
                );
            }
            // Live: settled answers must never change as audio arrives.
            let mut settled: Vec<(usize, usize)> = Vec::new();
            let mut step = 25;
            while step <= hay.len() {
                let id = identify(&ts, &hay[..step], 0, false);
                for f in &id.found {
                    if id.pending_from.is_none_or(|p| f.hit.at < p)
                        && !settled.contains(&(f.prompt, f.hit.at))
                    {
                        settled.push((f.prompt, f.hit.at));
                        let ok = full
                            .found
                            .iter()
                            .any(|g| g.prompt == f.prompt && g.hit.at == f.hit.at);
                        let lag = frames_to_ms((step - f.hit.end()) as u64);
                        println!(
                            "    live: {} at {:.2}s settled {}ms after its end{}",
                            lib[f.prompt].0,
                            frame_to_sample(f.hit.at as u64) as f32 / 16000.0,
                            lag,
                            if ok { "" } else { "  <-- NOT IN FINAL" }
                        );
                    }
                }
                step += 25;
            }
        }
    }
}
