---
title: Talking to IVRs
description: Speak text or play recordings into a call for IVRs that take spoken input.
---

For IVRs that take spoken input ("say billing"), `speak_text` says text into a call and
`play_audio` plays a recording into it.

Either one replaces the microphone on that call only, for as long as it plays. Mute is the
user's microphone and doesn't silence the agent, and you hear what the agent sends on your
speaker too. Both tools return when the audio has played, with where it fell on the call's
timeline, and the next `gather_speech` lists it under `sentAudio` beside the DTMF, so a test
can tell whether the IVR talked over the agent. `stop_audio` cuts either one short.

A recording is the repeatable choice: the same file goes out on every run. `speak_text` lets
the agent answer in its own words.

## The voice

The voice is [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) (Apache-2.0) running
locally on [ONNX Runtime](https://onnxruntime.ai) through [ort](https://ort.pyke.io). 28
English voices, US and UK, are offered; pick one and hear it with **Play** in
**Preferences > Agents > Text to Speech**.

Text is made a sentence at a time and sent as each sentence is ready, so speech starts about
a second after the call. A sentence takes about a third of its length to make on two CPU
cores.

Text becomes phonemes with [misaki-rs](https://github.com/MicheleYin/misaki-rs), a Rust port
of Kokoro's own English phonemizer, so heteronyms ("record" the noun and the verb) come out
right. A word it doesn't know, like a brand or a surname, goes to `espeak-ng` when it's
installed (MegaSIP runs the program; it doesn't link it), and is otherwise spelled out letter
by letter. Either way the result lists it in `unknownWords`, so the agent can respell it.

## Downloads

Neither the voice model nor ONNX Runtime ships with MegaSIP. Both download in
**Preferences > Agents > Text to Speech**:

- **The model:** `kokoro-int8`, 115 MiB with its voices, is the default. It comes from the
  kokoro-onnx project's GitHub release and is checked against SHA-1s taken from it.
- **ONNX Runtime 1.32** as Microsoft builds it, taken from the `onnxruntime` wheel Microsoft
  publishes on PyPI. MegaSIP unpacks just the C library and its license into
  `~/.local/share/megasip/runtime`; it never runs Python.

A runtime installed by your distribution (Debian 13's `libonnxruntime1.21`, Fedora's
`onnxruntime`) is used when there's no download, and you can point MegaSIP at any ONNX Runtime
1.21 or newer. MegaSIP never links ONNX Runtime: it loads the library at run time, so it costs
nothing until an agent speaks.
