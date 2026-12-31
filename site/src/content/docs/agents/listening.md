---
title: Listening to IVRs
description: How MegaSIP turns what the far end says into text, locally, and checks it against what you expect.
---

`gather_speech` gives an agent ears for testing IVRs and auto attendants. It waits for the
next thing the far end says and returns it as text, with timestamps. `assert_prompt` then
checks it against the words you expect.

## How it works

While an agent is connected, MegaSIP copies each call's received audio off the RTP stream as
it's decoded. That happens before the playout buffer, over a channel that drops rather than
waits, so recognition can never make the call stutter. The audio is resampled to 16 kHz and
run through voice activity detection ([earshot](https://github.com/pykeio/earshot)).

Capture starts with the call's audio, so the first prompt is heard from its start even though
the agent asks for it a few seconds later.

`gather_speech` waits for the next utterance to end: a silence of `silence_ms`, 800 ms by
default. IVRs pause mid-prompt, and too short a window splits "for billing… press 1" in two.
The utterance then goes through one of two engines, on your machine:

| Engine | Accuracy on phone audio | Memory |
| --- | --- | --- |
| [Whisper](https://github.com/ggml-org/whisper.cpp) (whisper-rs) | good with `base.en` | about 200 MB |
| NVIDIA [Parakeet TDT](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2) on ONNX Runtime | far better: words, numbers as digits and punctuation | about 800 MB |

Expect roughly the silence window plus under a second for a short prompt with either
`base.en` or Parakeet on a recent CPU. The result says how long recognition took.

DTMF the agent sends goes on the same timeline, so a result reports `barge_in` when a digit
interrupted a prompt.

## Checking a prompt

`assert_prompt` checks the last gathered utterance, and the agent isn't the judge. MegaSIP
normalizes both sides (lowercase, no punctuation, number words as digits, so "press one"
equals "Press 1") and the words must match exactly. With `match=contains`, they must appear
together and in order. A failure returns what was heard next to what was expected.

## Music or voice?

`detect_sound_energy` measures how loud the far end is while the agent listens. Start it on a
call with a window length (`window_ms`, 100 ms by default), read the windows as often as
needed (`listen_ms` waits first), and stop it. Each window has its RMS level and peak in dBFS
and `activePct`, the share of it that was sound in 5 ms slices. Each read also gives the
longest silence, the silent gaps of 200 ms or more, and how long it has been silent now.

Level alone doesn't tell hold music from a voice prompt; continuity does. Music hardly ever
goes quiet for more than a few tens of milliseconds, while a prompt pauses between phrases
and goes silent when it ends.

## Models

Recognition needs a model, which isn't shipped with MegaSIP. Pick and download one in
**Preferences > Agents > Speech Recognition**:

- **Whisper** models, with `base.en` (142 MiB) as the default. They're checked against
  whisper.cpp's published checksums.
- **Parakeet** models: `parakeet-tdt-v2` for English and `parakeet-tdt-v3` for 25 European
  languages (CC BY 4.0). These are sherpa-onnx's int8 exports, about 460 MiB each, checked and
  unpacked by MegaSIP. They need ONNX Runtime, the same download the agent's
  [voice](/agents/talking/) uses.

Models are kept in `~/.local/share/megasip/models` (`%LOCALAPPDATA%\megasip\models` on
Windows). MegaSIP loads the model when an agent connects (or, with **Pre-load model when
agent connects** off, when its first call connects) and keeps it until the agent leaves.
Without a model, `gather_speech` says to download one.

### Tuning

- Whisper's window is fitted to each prompt, which is about 4 times faster than its full 30
  seconds on a short prompt. Set `MEGASIP_SPEECH_AUDIO_CTX=full` if a prompt comes back worse
  than expected.
- Recognition uses at most 4 threads. `MEGASIP_SPEECH_THREADS` sets another number.
