//! Speech recognition for agents: the "ears" an MCP agent uses to test IVRs.
//!
//! - **Capture.** While an agent is joined (or `--mcp -a` runs), every call's *received*
//!   audio is copied off the RTP stream as it is decoded (see `media::Stream::set_tap`),
//!   over a bounded channel, so a slow recognizer can never make the call stutter. A worker
//!   thread resamples it to 16 kHz mono and keeps the last few minutes per call.
//!   Capture runs from the moment the call's audio starts, so the first prompt is heard
//!   even though the agent only calls `gather_speech` seconds later; `gather_speech` is
//!   still the only place the agent gets speech from.
//! - **VAD.** earshot scores every 16 ms frame; [`vad`] turns scores into voiced runs and
//!   groups runs into utterances with the caller's silence window.
//! - **Recognition.** A whole utterance at a time ([`recognizer`]; Whisper today). The
//!   model is loaded once per agent session and kept; never per call.
//! - **Timeline.** DTMF the agent sends (and DTMF received) is marked on the same sample
//!   clock as the speech, so a result can say whether a digit cut a prompt off (barge-in).
//! - **Asserts** ([`text`]) are pure functions over what `gather_speech` returned.

pub mod energy;
pub mod fingerprint;
pub mod models;
pub mod parakeet;
pub mod prompts;
pub mod recognizer;
pub mod text;
pub mod tts;
pub mod vad;

use crate::media::dsp::Resampler;
use crate::media::hub::AudioHub;
use crate::media::{Tap, TapChunk};
use recognizer::Recognizer;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use vad::{Run, Segmenter, Utterance, VadParams, FRAME, RATE};

pub const NO_MODEL: &str =
    "No speech model installed: download one in MegaSIP's Preferences > Agents > Speech Recognition.";

/// Audio kept per call, at 16 kHz (five minutes).
const MAX_BUFFER: usize = 5 * 60 * RATE as usize;
/// Runs and DTMF marks kept per call.
const MAX_MARKS: usize = 4000;
/// Ended calls kept (for a last gather, and assert_prompt after hangup).
const MAX_ENDED: usize = 16;
/// A gap in the packets longer than this is filled with silence, so the sample clock
/// follows the wall clock (silence suppression, a stalled far end).
const GAP_FILL: Duration = Duration::from_millis(200);
/// Chunks in flight between the RTP threads and the worker (about 10 s of 20 ms chunks).
const TAP_DEPTH: usize = 512;

/// A DTMF digit on a call's speech timeline.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DtmfMark {
    pub digit: char,
    /// "sent" (by the agent) or "received".
    pub direction: &'static str,
    /// Sample position (16 kHz) in the call's audio.
    #[serde(skip)]
    pub at: u64,
    pub at_ms: u64,
}

/// Audio the agent sent into a call (play_audio, speak_text), on the call's timeline.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SentMark {
    /// "speech" (speak_text) or "file" (play_audio).
    pub kind: &'static str,
    /// The text spoken, or the file's name.
    pub what: String,
    #[serde(skip)]
    pub at: u64,
    pub at_ms: u64,
    pub end_ms: u64,
    /// Cut short (stop_audio, or the call ended).
    pub stopped: bool,
}

/// One gathered utterance: what `gather_speech` returns and `assert_prompt` checks.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gathered {
    pub call_id: u64,
    pub heard: bool,
    pub text: String,
    /// Milliseconds since the call's audio started.
    pub start_ms: u64,
    pub end_ms: u64,
    pub duration_ms: u64,
    /// The end-of-speech silence window this gather used.
    pub silence_ms: u64,
    pub model: String,
    /// How long recognition took, and how long the agent waited after the prompt ended
    /// (silence window + waiting for the model + recognition).
    pub recognize_ms: u64,
    /// DTMF on the timeline since the previous gather (or the call's start) until this
    /// utterance was returned, digits sent between prompts included.
    pub dtmf: Vec<DtmfMark>,
    /// Audio the agent sent (play_audio, speak_text) over the same span as `dtmf`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sent_audio: Vec<SentMark>,
    /// The agent sent a digit while this utterance was being spoken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub barge_in: Option<BargeIn>,
    /// Cut off by max_s (the speaker was still going).
    pub truncated: bool,
    /// More speech is already captured after this utterance: gather again for it.
    pub more_queued: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BargeIn {
    pub digit: char,
    pub at_ms: u64,
    /// How long the prompt went on after the digit. Short (well under a second) means the
    /// IVR stopped talking for it; a prompt that played to its end ignored barge-in.
    pub prompt_stopped_after_ms: u64,
}

struct CallAudio {
    t0: Instant,
    last_chunk: Instant,
    rate: u32,
    up: Resampler,
    buf: VecDeque<i16>,
    /// Sample position of buf[0].
    base: u64,
    /// Samples seen.
    total: u64,
    /// Samples not yet scored (less than a frame).
    pending: Vec<i16>,
    detector: Box<earshot::Detector>,
    seg: Segmenter,
    runs: VecDeque<Run>,
    dtmf: VecDeque<DtmfMark>,
    sent: VecDeque<SentMark>,
    /// Everything before this position has been returned by gather_speech.
    cursor: u64,
    ended: bool,
    last: Option<Gathered>,
    /// The order calls were seen in (for pruning and "the latest").
    serial: u64,
    /// detect_sound_energy, while it runs on this call.
    meter: Option<energy::Meter>,
    /// Fingerprint frames of the audio (for prompt matching), kept as long as `buf`.
    fp: fingerprint::Fingerprinter,
    frames: VecDeque<u32>,
    /// Frame index of frames[0].
    fbase: u64,
}

impl CallAudio {
    fn new(at: Instant, rate: u32, serial: u64) -> Self {
        CallAudio {
            t0: at,
            last_chunk: at,
            rate,
            up: Resampler::new(rate, RATE as u32),
            buf: VecDeque::new(),
            base: 0,
            total: 0,
            pending: Vec::with_capacity(FRAME),
            detector: earshot::Detector::default_boxed(),
            seg: Segmenter::new(VadParams::default()),
            runs: VecDeque::new(),
            dtmf: VecDeque::new(),
            sent: VecDeque::new(),
            cursor: 0,
            ended: false,
            last: None,
            serial,
            meter: None,
            fp: fingerprint::Fingerprinter::new(),
            frames: VecDeque::new(),
            fbase: 0,
        }
    }

    /// Feed 16 kHz audio: keep it and score it.
    fn feed(&mut self, pcm: &[i16]) {
        if let Some(m) = self.meter.as_mut() {
            m.feed(pcm);
        }
        let mut fr = Vec::with_capacity(pcm.len() / fingerprint::HOP + 1);
        self.fp.push(pcm, &mut fr);
        self.frames.extend(fr.iter().map(|f| f.bits));
        let max_frames = MAX_BUFFER / fingerprint::HOP;
        if self.frames.len() > max_frames {
            let extra = self.frames.len() - max_frames;
            self.frames.drain(..extra);
            self.fbase += extra as u64;
        }
        self.buf.extend(pcm.iter().copied());
        self.total += pcm.len() as u64;
        if self.buf.len() > MAX_BUFFER {
            let extra = self.buf.len() - MAX_BUFFER;
            self.buf.drain(..extra);
            self.base += extra as u64;
        }
        for &s in pcm {
            self.pending.push(s);
            if self.pending.len() == FRAME {
                let score = self.detector.predict(&self.pending[..]).as_f32();
                self.pending.clear();
                if let Some(r) = self.seg.push(score) {
                    if self.runs.len() >= MAX_MARKS {
                        self.runs.pop_front();
                    }
                    self.runs.push_back(r);
                }
            }
        }
    }

    fn silence(&mut self, n: u64) {
        // In 20 ms pieces, so a long gap doesn't need one big allocation.
        let mut left = n;
        let zeros = [0i16; 320];
        while left > 0 {
            let k = left.min(320) as usize;
            self.feed(&zeros[..k]);
            left -= k as u64;
        }
    }

    /// A chunk off the RTP stream.
    fn chunk(&mut self, c: &TapChunk) {
        if c.rate != self.rate {
            self.rate = c.rate;
            self.up = Resampler::new(c.rate, RATE as u32);
        }
        let pcm = self.up.process(&c.pcm);
        // Where the wall clock says this chunk ends; fill a long gap with silence.
        let wall = (c.at.saturating_duration_since(self.t0).as_secs_f64() * RATE as f64) as u64;
        let fill_after =
            self.total + pcm.len() as u64 + vad::ms_to_samples(GAP_FILL.as_millis() as u64);
        if wall > fill_after {
            self.silence(wall - self.total - pcm.len() as u64);
        }
        self.last_chunk = c.at;
        self.feed(&pcm);
    }

    /// No packets for a while: catch the sample clock up with silence, so a prompt
    /// followed by silence suppression still ends.
    fn tick(&mut self, now: Instant) {
        if self.ended || now.saturating_duration_since(self.last_chunk) < GAP_FILL {
            return;
        }
        let wall = (now.saturating_duration_since(self.t0).as_secs_f64() * RATE as f64) as u64;
        let target = wall.saturating_sub(vad::ms_to_samples(100));
        if target > self.total {
            self.silence(target - self.total);
        }
    }

    fn audio(&self, from: u64, to: u64) -> Vec<i16> {
        let from = from.max(self.base);
        let to = to.min(self.total);
        if to <= from {
            return Vec::new();
        }
        self.buf
            .range((from - self.base) as usize..(to - self.base) as usize)
            .copied()
            .collect()
    }

    fn peek(&self, silence: u64) -> Utterance {
        vad::next_utterance(
            &self.runs,
            self.seg.open(),
            self.cursor,
            self.total,
            silence,
        )
    }
}

enum ModelState {
    Idle,
    Loading(&'static str),
    Ready(Arc<dyn Recognizer>),
    Failed(&'static str, String),
}

struct Calls {
    map: BTreeMap<u64, CallAudio>,
    serial: u64,
    /// detect_sound_energy started on a call whose audio hasn't begun yet:
    /// (window ms, silence dBFS), applied when it does.
    pending_meters: BTreeMap<u64, (u32, f32)>,
}

/// The process's speech engine (one per process: a window or a headless `--mcp`).
pub struct Speech {
    calls: Mutex<Calls>,
    tx: Tap,
    model: Mutex<ModelState>,
    /// Is capture on (the hub's tap set)?
    capturing: Mutex<bool>,
    pub downloads: Arc<models::Downloads>,
}

static SPEECH: OnceLock<Arc<Speech>> = OnceLock::new();

/// The speech engine, started on first use.
pub fn speech() -> &'static Arc<Speech> {
    SPEECH.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<TapChunk>(TAP_DEPTH);
        let sp = Arc::new(Speech {
            calls: Mutex::new(Calls {
                map: BTreeMap::new(),
                serial: 0,
                pending_meters: BTreeMap::new(),
            }),
            tx,
            model: Mutex::new(ModelState::Idle),
            capturing: Mutex::new(false),
            downloads: Arc::new(models::Downloads::default()),
        });
        let w = Arc::downgrade(&sp);
        let _ = std::thread::Builder::new()
            .name("megasip-speech".into())
            .spawn(move || worker(w, rx));
        sp
    })
}

fn worker(sp: std::sync::Weak<Speech>, rx: std::sync::mpsc::Receiver<TapChunk>) {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        let got = rx.recv_timeout(Duration::from_millis(50));
        let Some(sp) = sp.upgrade() else { return };
        let mut g = sp.lk();
        match got {
            Ok(c) => {
                let serial = g.serial + 1;
                let ca = match g.map.get_mut(&c.call) {
                    Some(ca) => ca,
                    None => {
                        g.serial = serial;
                        let pending = g.pending_meters.remove(&c.call);
                        let ca = g
                            .map
                            .entry(c.call)
                            .or_insert_with(|| CallAudio::new(c.at, c.rate, serial));
                        if let Some((w, th)) = pending {
                            ca.meter = Some(energy::Meter::new(w, th, 0));
                        }
                        ca
                    }
                };
                if !ca.ended {
                    ca.chunk(&c);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                for ca in g.map.values_mut() {
                    ca.tick(now);
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Fingerprint frames of a call (see [`Speech::frames`]).
pub struct FrameView {
    /// Frame index of bits[0] (frame k covers samples [k * HOP, k * HOP + WIN)).
    pub first: u64,
    pub bits: Vec<u32>,
    pub ended: bool,
    /// Samples captured so far.
    pub now: u64,
}

/// The first frame whose window centre is at or after `sample`, less a little slack (a
/// prompt's first loud frame can sit just before where the VAD put its start).
pub fn frame_from(sample: u64) -> u64 {
    let slack = (fingerprint::WIN / 2) as u64 + vad::ms_to_samples(100);
    sample.saturating_sub(slack) / fingerprint::HOP as u64
}

/// What a gather sees on one look.
pub struct Peek {
    pub utterance: Utterance,
    /// Audio so far (samples), and whether the call's audio has ended.
    pub now: u64,
    pub ended: bool,
}

impl Speech {
    fn lk(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start copying calls' received audio from `hub`.
    pub fn attach(&self, hub: &AudioHub) {
        hub.set_tap(Some(self.tx.clone()));
        *self.capturing.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }

    /// Stop capturing, forget captured audio and unload the model (the agent left).
    pub fn detach(&self, hub: Option<&AudioHub>) {
        if let Some(h) = hub {
            h.set_tap(None);
        }
        *self.capturing.lock().unwrap_or_else(|e| e.into_inner()) = false;
        let mut g = self.lk();
        g.map.clear();
        g.pending_meters.clear();
        drop(g);
        self.unload();
    }

    pub fn capturing(&self) -> bool {
        *self.capturing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The call is over: close its last utterance and stop the clock.
    pub fn call_ended(&self, id: u64) {
        let mut g = self.lk();
        g.pending_meters.remove(&id);
        if let Some(ca) = g.map.get_mut(&id) {
            ca.ended = true;
            if let Some(r) = ca.seg.finish() {
                ca.runs.push_back(r);
            }
        }
        let mut ended: Vec<(u64, u64)> = g
            .map
            .iter()
            .filter(|(_, c)| c.ended)
            .map(|(id, c)| (c.serial, *id))
            .collect();
        if ended.len() > MAX_ENDED {
            ended.sort();
            for (_, id) in &ended[..ended.len() - MAX_ENDED] {
                g.map.remove(id);
            }
        }
    }

    /// Mark a DTMF digit at the current point of the call's audio.
    pub fn note_dtmf(&self, id: u64, digit: char, sent: bool) {
        let mut g = self.lk();
        if let Some(ca) = g.map.get_mut(&id) {
            if ca.dtmf.len() >= MAX_MARKS {
                ca.dtmf.pop_front();
            }
            let at = ca.total;
            ca.dtmf.push_back(DtmfMark {
                digit,
                direction: if sent { "sent" } else { "received" },
                at,
                at_ms: vad::samples_to_ms(at),
            });
        }
    }

    /// Mark audio the agent sent into call `id` between `started` and `ended`.
    /// Returns where it landed on the call's timeline (ms), if the call is being captured.
    pub fn note_sent(
        &self,
        id: u64,
        kind: &'static str,
        what: String,
        started: Instant,
        ended: Instant,
        stopped: bool,
    ) -> Option<(u64, u64)> {
        let mut g = self.lk();
        let ca = g.map.get_mut(&id)?;
        let pos =
            |t: Instant| (t.saturating_duration_since(ca.t0).as_secs_f64() * RATE as f64) as u64;
        let (at, end) = (pos(started), pos(ended).max(pos(started)));
        if ca.sent.len() >= MAX_MARKS {
            ca.sent.pop_front();
        }
        let m = SentMark {
            kind,
            what,
            at,
            at_ms: vad::samples_to_ms(at),
            end_ms: vad::samples_to_ms(end),
            stopped,
        };
        let r = (m.at_ms, m.end_ms);
        ca.sent.push_back(m);
        Some(r)
    }

    pub fn peek(&self, id: u64, silence_ms: u64) -> Option<Peek> {
        let g = self.lk();
        let ca = g.map.get(&id)?;
        Some(Peek {
            utterance: ca.peek(vad::ms_to_samples(silence_ms)),
            now: ca.total,
            ended: ca.ended,
        })
    }

    /// The utterance's audio, with a little lead-in and tail so first and last sounds
    /// aren't clipped.
    pub fn audio(&self, id: u64, start: u64, end: u64) -> Vec<i16> {
        let g = self.lk();
        g.map
            .get(&id)
            .map(|ca| {
                ca.audio(
                    start.saturating_sub(vad::ms_to_samples(250)),
                    end + vad::ms_to_samples(200),
                )
            })
            .unwrap_or_default()
    }

    /// Build the result for [start, end), move the call's cursor to `cursor`, keep it for
    /// assert_prompt and return it.
    #[allow(clippy::too_many_arguments)]
    pub fn commit(
        &self,
        id: u64,
        start: u64,
        end: u64,
        cursor: u64,
        text: String,
        model: &str,
        silence_ms: u64,
        recognize_ms: u64,
        truncated: bool,
    ) -> Gathered {
        let mut g = self.lk();
        let Some(ca) = g.map.get_mut(&id) else {
            return Gathered::nothing(id, silence_ms);
        };
        // Digits since the previous gather, so ones sent between prompts (the usual case:
        // hear "enter your ID", send it, gather the next prompt) show up too.
        let since = ca.cursor.min(start);
        ca.cursor = ca.cursor.max(cursor);
        let dtmf: Vec<DtmfMark> = ca
            .dtmf
            .iter()
            .filter(|d| d.at >= since && d.at <= ca.total)
            .cloned()
            .collect();
        let sent_audio: Vec<SentMark> = ca
            .sent
            .iter()
            .filter(|m| m.at >= since && m.at <= ca.total)
            .cloned()
            .collect();
        let barge_in = dtmf
            .iter()
            // Up to the VAD's hangover after the last voiced frame: a digit pressed in a
            // short pause between words is still "during" the prompt.
            .find(|d| {
                d.direction == "sent" && d.at >= start && d.at < end + vad::ms_to_samples(300)
            })
            .map(|d| BargeIn {
                digit: d.digit,
                at_ms: d.at_ms,
                prompt_stopped_after_ms: vad::samples_to_ms(end.saturating_sub(d.at)),
            });
        let more_queued = !matches!(ca.peek(vad::ms_to_samples(silence_ms)), Utterance::Nothing);
        let r = Gathered {
            call_id: id,
            heard: true,
            text,
            start_ms: vad::samples_to_ms(start),
            end_ms: vad::samples_to_ms(end),
            duration_ms: vad::samples_to_ms(end - start),
            silence_ms,
            model: model.to_string(),
            recognize_ms,
            dtmf,
            sent_audio,
            barge_in,
            truncated,
            more_queued,
        };
        ca.last = Some(r.clone());
        r
    }

    /// Nothing was said: remember that (an assert after it fails, rather than checking an
    /// older utterance).
    pub fn commit_nothing(&self, id: u64, silence_ms: u64) -> Gathered {
        let r = Gathered::nothing(id, silence_ms);
        if let Some(ca) = self.lk().map.get_mut(&id) {
            ca.last = Some(r.clone());
        }
        r
    }

    /// The last gather_speech result on `id` (or on the call gathered from most recently).
    pub fn last(&self, id: Option<u64>) -> Option<Gathered> {
        let g = self.lk();
        match id {
            Some(id) => g.map.get(&id).and_then(|c| c.last.clone()),
            None => g
                .map
                .values()
                .filter(|c| c.last.is_some())
                .max_by_key(|c| c.serial)
                .and_then(|c| c.last.clone()),
        }
    }

    // ------------------------------------------------------------------ prompt fingerprints

    /// Where the next listen on `id` starts (samples): everything before it was returned
    /// by gather_speech or matched by wait_for_prompt.
    pub fn cursor(&self, id: u64) -> Option<u64> {
        self.lk().map.get(&id).map(|c| c.cursor)
    }

    /// Fingerprint frames of call `id` from frame `from` on (see [`frame_from`]).
    pub fn frames(&self, id: u64, from: u64) -> Option<FrameView> {
        let g = self.lk();
        let ca = g.map.get(&id)?;
        let first = from.max(ca.fbase);
        let skip = (first - ca.fbase) as usize;
        Some(FrameView {
            first,
            bits: ca.frames.iter().skip(skip).copied().collect(),
            ended: ca.ended,
            now: ca.total,
        })
    }

    /// Voiced stretches (VAD) of call `id` within [from, to), joined across pauses
    /// shorter than `join` samples.
    pub fn voiced(&self, id: u64, from: u64, to: u64, join: u64) -> Vec<(u64, u64)> {
        let g = self.lk();
        let Some(ca) = g.map.get(&id) else {
            return Vec::new();
        };
        let mut out: Vec<(u64, u64)> = Vec::new();
        let runs = ca
            .runs
            .iter()
            .map(|r| (r.start, r.end))
            .chain(ca.seg.open());
        for (s, e) in runs {
            let (s, e) = (s.max(from), e.min(to));
            if e <= s {
                continue;
            }
            match out.last_mut() {
                Some(last) if s.saturating_sub(last.1) < join => last.1 = last.1.max(e),
                _ => out.push((s, e)),
            }
        }
        out
    }

    /// A prompt was matched on `id` up to sample `end`: move the cursor past it (and past
    /// the VAD's tail of it, so the next gather_speech doesn't return a scrap of it).
    /// Speech that goes straight on (a dynamic tail: "your balance is" + an amount) stays
    /// for the next gather_speech.
    pub fn consume(&self, id: u64, end: u64) {
        let mut g = self.lk();
        let Some(ca) = g.map.get_mut(&id) else { return };
        let mut to = end;
        let runs = ca
            .runs
            .iter()
            .map(|r| (r.start, r.end))
            .chain(ca.seg.open());
        for (s, e) in runs {
            if s <= end + vad::ms_to_samples(150) && e > end {
                // Voice running on past the prompt: its own tail, if it stops soon.
                if e - end <= vad::ms_to_samples(400) {
                    to = to.max(e);
                }
            }
        }
        ca.cursor = ca.cursor.max(to.min(ca.total));
    }

    // ------------------------------------------------------------------ sound energy

    /// Start (or restart) detect_sound_energy on call `id`. Returns where it starts, ms
    /// on the call's audio clock (None: the call's audio hasn't started; it starts then).
    pub fn meter_start(&self, id: u64, window_ms: u32, silence_dbfs: f32) -> Option<u64> {
        let mut g = self.lk();
        match g.map.get_mut(&id).filter(|ca| !ca.ended) {
            Some(ca) => {
                ca.meter = Some(energy::Meter::new(window_ms, silence_dbfs, ca.total));
                Some(vad::samples_to_ms(ca.total))
            }
            None => {
                g.pending_meters.insert(id, (window_ms, silence_dbfs));
                None
            }
        }
    }

    /// Is detection running (or waiting for the call's audio) on `id`?
    pub fn meter_running(&self, id: u64) -> bool {
        let g = self.lk();
        g.pending_meters.contains_key(&id) || g.map.get(&id).is_some_and(|c| c.meter.is_some())
    }

    /// The windows since the last read on `id`, and whether the call's audio has ended;
    /// `stop` ends detection. None if detection isn't running there.
    pub fn meter_take(&self, id: u64, stop: bool) -> Option<(energy::Readout, bool)> {
        let mut g = self.lk();
        if let Some(&(w, th)) = g.pending_meters.get(&id) {
            if stop {
                g.pending_meters.remove(&id);
            }
            // Nothing heard yet.
            let mut r = energy::Meter::new(w, th, 0).take();
            r.silent_for_ms = 0;
            return Some((r, false));
        }
        let ca = g.map.get_mut(&id)?;
        let ended = ca.ended;
        let r = ca.meter.as_mut()?.take();
        if stop {
            ca.meter = None;
        }
        Some((r, ended))
    }

    // ------------------------------------------------------------------ model

    /// Load `m` in the background unless it's loaded or loading already. Replaces a
    /// different loaded model.
    /// `runtime` is the ONNX Runtime setting (Parakeet runs on it).
    pub fn ensure_loaded(self: &Arc<Self>, m: &'static models::ModelInfo, runtime: String) {
        {
            let mut st = self.model.lock().unwrap_or_else(|e| e.into_inner());
            match &*st {
                ModelState::Ready(r) if r.model() == m.id => return,
                ModelState::Loading(id) if *id == m.id => return,
                ModelState::Failed(id, _) if *id == m.id && !models::installed(m) => return,
                _ => {}
            }
            if !models::installed(m) {
                *st = ModelState::Failed(m.id, NO_MODEL.into());
                return;
            }
            *st = ModelState::Loading(m.id);
        }
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("megasip-speech-load".into())
            .spawn(move || {
                let res = recognizer::load(m, &runtime);
                let mut st = me.model.lock().unwrap_or_else(|e| e.into_inner());
                // Only if nobody asked for another model (or unloaded) meanwhile.
                if matches!(&*st, ModelState::Loading(id) if *id == m.id) {
                    *st = match res {
                        Ok(r) => ModelState::Ready(Arc::from(r)),
                        Err(e) => {
                            tracing::warn!("speech model {}: {e}", m.id);
                            ModelState::Failed(m.id, e)
                        }
                    };
                }
            });
    }

    pub fn unload(&self) {
        *self.model.lock().unwrap_or_else(|e| e.into_inner()) = ModelState::Idle;
    }

    /// The loaded recognizer for `id`: Ok(Some) when ready, Ok(None) while loading.
    pub fn recognizer(&self, id: &str) -> Result<Option<Arc<dyn Recognizer>>, String> {
        match &*self.model.lock().unwrap_or_else(|e| e.into_inner()) {
            ModelState::Ready(r) if r.model() == id => Ok(Some(r.clone())),
            ModelState::Loading(l) if *l == id => Ok(None),
            ModelState::Failed(f, e) if *f == id => Err(e.clone()),
            _ => Err(format!("Speech model {id} isn't loading")),
        }
    }

    /// "idle", "loading", "loaded" or "failed", the model it's about, and the error.
    pub fn model_state(&self) -> (&'static str, Option<String>, Option<String>) {
        match &*self.model.lock().unwrap_or_else(|e| e.into_inner()) {
            ModelState::Idle => ("idle", None, None),
            ModelState::Loading(id) => ("loading", Some(id.to_string()), None),
            ModelState::Ready(r) => ("loaded", Some(r.model().to_string()), None),
            ModelState::Failed(id, e) => ("failed", Some(id.to_string()), Some(e.clone())),
        }
    }
}

impl Gathered {
    fn nothing(id: u64, silence_ms: u64) -> Self {
        Gathered {
            call_id: id,
            heard: false,
            text: String::new(),
            start_ms: 0,
            end_ms: 0,
            duration_ms: 0,
            silence_ms,
            model: String::new(),
            recognize_ms: 0,
            dtmf: Vec::new(),
            sent_audio: Vec::new(),
            barge_in: None,
            truncated: false,
            more_queued: false,
        }
    }
}

/// Run VAD over a whole recording (16 kHz mono) the way a live call would be, and return
/// the utterances `gather_speech` would return one after another with `silence_ms`.
/// For tests with saved recordings and for checking the VAD settings on real prompts.
pub fn utterances(pcm: &[i16], silence_ms: u64) -> Vec<(u64, u64)> {
    let mut ca = CallAudio::new(Instant::now(), RATE as u32, 0);
    ca.feed(pcm);
    // A second of silence after the end, as a live call would have.
    ca.silence(RATE);
    let silence = vad::ms_to_samples(silence_ms);
    let mut out = Vec::new();
    while let Utterance::Done { start, end } = ca.peek(silence) {
        out.push((start, end));
        ca.cursor = end;
    }
    out
}

#[cfg(test)]
mod tests;
