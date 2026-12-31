---
title: Recorded prompts
description: Recognize an IVR's own prompt recordings by audio fingerprint, with no speech model.
---

Words are the right check for an IVR you don't control. For one whose prompt recordings you
have, MegaSIP can recognize the recordings themselves by audio fingerprint: no speech model,
nothing to mishear, and the same answer every run.

## Set up a prompt library

Put the recordings (WAV, Ogg or MP3, in subfolders if you like) in a folder and choose it in
**Preferences > Agents > Speech Recognition > Prompt library**. A prompt's id is its path
there without the extension: `orleans/main-menu.wav` is `orleans/main-menu`.

## Tools

- **`wait_for_prompt`** waits until one of the prompts it's given plays, and says which, where
  it started and ended, and how similar it was. Library prompts that played before it come
  back in `passedOver`, and speech the library doesn't know in `unknownSpeech`, so an
  unexpected "system error" prompt is caught rather than waited past.
- **`identify_prompt`** names the prompts in the last gathered utterance and, given the ones
  expected, decides pass or fail.
- **`list_prompts`** shows the library, and **`save_prompt`** adds a prompt from a call or a
  file. Exploring an IVR you have no recordings of, the agent can save each prompt it gathers
  and use `wait_for_prompt` on later runs.

`wait_for_prompt` shares `gather_speech`'s place in the call. So a prompt with a recorded start
and a spoken end ("your balance is" and an amount) is `wait_for_prompt` for the start, then
`gather_speech` and `assert_prompt` for the amount.

## How matching works

The fingerprint is a Haitsma-Kalker style one fitted to phone speech: 32 bits per 8 ms frame,
from the energy changes across 33 bands between 300 and 3400 Hz, over 128 ms windows.

A prompt matches when few of its bits differ, over the whole prompt and in every 0.3 s block
of it, so "press 1" isn't taken for "press 2" just because most of it agrees. Each block is
free to shift a few milliseconds. Where two prompts match the same audio, the closer one wins,
so keep every prompt the IVR plays in the library.

In testing against prompts sent through G.711, GSM, G.723.1 (harsher than G.729), line noise
and 5% packet loss, every prompt was named correctly, 60 to 400 ms after it finished playing.
Fingerprinting runs alongside voice activity detection while an agent is connected, at a few
milliseconds of CPU per second of call.
