//! Audio an agent sends into one call (`play_audio`, `speak_text`): a queue that a worker
//! thread fills (decoding a file, or synthesizing a sentence at a time) and the mixer
//! drains a 20 ms frame per tick. The mixer never waits for it: if the queue runs dry while
//! more is still coming, the call gets silence for that frame, not a stall.
//!
//! While a playback is on a call, it replaces the microphone on that call only (and is
//! heard on the speaker, so the user follows both sides). Mute is the user's microphone
//! and doesn't silence the agent.

use super::dsp::Resampler;
use super::FRAME;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The mixer's rate.
const RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackState {
    /// Queued but not on the wire yet.
    Waiting,
    Playing,
    /// Everything was sent.
    Done,
    /// Cut short: stop_audio, another playback took the call, or the call ended.
    Stopped,
}

struct Inner {
    queue: VecDeque<i16>,
    up: Resampler,
    /// More audio is coming (the worker hasn't called finish()).
    more: bool,
    state: PlaybackState,
    sent: u64,
    started: Option<Instant>,
    ended: Option<Instant>,
}

pub struct Playback {
    inner: Mutex<Inner>,
}

/// What a finished (or running) playback did.
#[derive(Clone, Copy, Debug)]
pub struct PlaybackReport {
    pub state: PlaybackState,
    /// Audio sent so far, ms.
    pub sent_ms: u64,
    pub started: Option<Instant>,
    pub ended: Option<Instant>,
}

impl Playback {
    /// Audio will be pushed at `rate` Hz (mono).
    pub fn new(rate: u32) -> Arc<Playback> {
        Arc::new(Playback {
            inner: Mutex::new(Inner {
                queue: VecDeque::new(),
                up: Resampler::new(rate, RATE),
                more: true,
                state: PlaybackState::Waiting,
                sent: 0,
                started: None,
                ended: None,
            }),
        })
    }

    fn lk(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queue more audio. False once the playback was stopped (the worker should give up).
    pub fn push(&self, pcm: &[i16]) -> bool {
        let mut g = self.lk();
        if g.state == PlaybackState::Stopped {
            return false;
        }
        let out = g.up.process(pcm);
        g.queue.extend(out);
        true
    }

    /// No more audio is coming: the playback is done once the queue drains.
    pub fn finish(&self) {
        let mut g = self.lk();
        g.more = false;
        if g.queue.is_empty() && g.state == PlaybackState::Playing {
            g.state = PlaybackState::Done;
            g.ended = Some(Instant::now());
        }
    }

    pub fn stop(&self) {
        let mut g = self.lk();
        if matches!(g.state, PlaybackState::Waiting | PlaybackState::Playing) {
            g.state = PlaybackState::Stopped;
            g.ended = Some(Instant::now());
            g.queue.clear();
        }
    }

    /// Audio queued and not yet sent, ms (for feeding a long file a little at a time).
    pub fn queued_ms(&self) -> u64 {
        self.lk().queue.len() as u64 * 1000 / RATE as u64
    }

    pub fn report(&self) -> PlaybackReport {
        let g = self.lk();
        PlaybackReport {
            state: g.state,
            sent_ms: g.sent * 1000 / RATE as u64,
            started: g.started,
            ended: g.ended,
        }
    }

    pub fn is_over(&self) -> bool {
        matches!(
            self.lk().state,
            PlaybackState::Done | PlaybackState::Stopped
        )
    }

    /// The mixer's 20 ms: fill `frame` and say whether the playback holds the call (it
    /// does from its first audio until it's done, gaps included).
    pub(super) fn next_frame(&self, frame: &mut [i16], now: Instant) -> bool {
        let mut g = self.lk();
        match g.state {
            PlaybackState::Done | PlaybackState::Stopped => return false,
            PlaybackState::Waiting if g.queue.is_empty() => {
                if !g.more {
                    // Nothing at all to play (an empty file or text).
                    g.state = PlaybackState::Done;
                    g.started = Some(now);
                    g.ended = Some(now);
                }
                return false;
            }
            PlaybackState::Waiting => {
                g.state = PlaybackState::Playing;
                g.started = Some(now);
            }
            PlaybackState::Playing => {}
        }
        let n = frame.len().min(g.queue.len());
        for (f, s) in frame.iter_mut().zip(g.queue.drain(..n)) {
            *f = s;
        }
        frame[n..].fill(0);
        g.sent += n as u64;
        if g.queue.is_empty() && !g.more {
            g.state = PlaybackState::Done;
            // The last samples go out with this frame.
            g.ended = Some(now + std::time::Duration::from_millis(20));
        }
        true
    }
}

const _: () = assert!(FRAME == 960);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_through_gaps_then_ends() {
        let p = Playback::new(48_000);
        let mut f = [1i16; FRAME];
        let t = Instant::now();
        assert!(!p.next_frame(&mut f, t), "nothing queued yet");
        assert_eq!(p.report().state, PlaybackState::Waiting);
        p.push(&vec![100; FRAME + FRAME / 2]);
        assert!(p.next_frame(&mut f, t));
        assert_eq!(f[0], 100);
        assert!(p.next_frame(&mut f, t));
        assert_eq!((f[FRAME / 2 - 1], f[FRAME / 2]), (100, 0));
        // Dry, but more is coming: still holds the call, with silence.
        assert!(p.next_frame(&mut f, t));
        assert!(f.iter().all(|&s| s == 0));
        p.push(&[7; 10]);
        p.finish();
        assert!(p.next_frame(&mut f, t));
        let r = p.report();
        assert_eq!(r.state, PlaybackState::Done);
        assert_eq!(r.sent_ms, (FRAME as u64 * 3 / 2 + 10) * 1000 / 48_000);
        assert!(!p.next_frame(&mut f, t));
    }

    #[test]
    fn stopping_drops_the_rest() {
        let p = Playback::new(24_000);
        p.push(&vec![5; 4800]);
        assert!(p.queued_ms() >= 190, "{} ms", p.queued_ms());
        p.stop();
        assert!(!p.push(&[1, 2, 3]));
        let mut f = [0i16; FRAME];
        assert!(!p.next_frame(&mut f, Instant::now()));
        assert_eq!(p.report().state, PlaybackState::Stopped);
        assert!(p.is_over());
    }

    #[test]
    fn empty_playback_is_done_at_once() {
        let p = Playback::new(48_000);
        p.finish();
        let mut f = [0i16; FRAME];
        assert!(!p.next_frame(&mut f, Instant::now()));
        assert_eq!(p.report().state, PlaybackState::Done);
    }
}
