---
title: Agent tools
description: Every MCP tool MegaSIP gives an agent, and what each one does.
---

## Sessions

| Tool | What it does |
| --- | --- |
| `list_sessions` | list the open MegaSIP windows |
| `join_session` | join a window, giving the agent's name |
| `leave_session` | leave one window, or all of them |

## Calls

| Tool | What it does |
| --- | --- |
| `status` | registration, calls in progress, mute, conference, and what's sent instead of the mic |
| `dial` | place a call, optionally with a test signal for that call only; returns the call id |
| `answer`, `reject`, `hangup`, `hangup_all` | answer, reject or end calls |
| `hold`, `mute`, `conference` | turn each on or off |
| `send_dtmf` | send digits, with a gap between them |
| `transfer`, `attended_transfer` | blind transfer (REFER) and attended transfer (REFER with Replaces) |
| `set_source` | switch to `milli`, `pink`, `white`, `tone:<hz>`, a sound file, or back to the mic |
| `wait_for` | block until registered, incoming, ringing, connected, ended, or DTMF received |
| `events` | everything that happened since a sequence number |

## Measuring

| Tool | What it does |
| --- | --- |
| `call_quality_report` | during a call, a spot report; after it, the final one. See [Call quality reports](/agents/call-quality/) |
| `sip_trace` | the SIP messages for one call or all of them, with digest responses hidden |
| `call_history` | this account's history |
| `detect_sound_energy` | start, read and stop measuring the far end's level in short windows, with silent gaps |

## Listening and talking

| Tool | What it does |
| --- | --- |
| `gather_speech` | return the next thing the far end says, as text with timestamps |
| `assert_prompt` | check the last gathered prompt against the words you expect: pass or fail |
| `speech_status` | whether the speech recognition and voice models are installed and loaded |
| `wait_for_prompt` | wait until a recorded prompt from the prompt library plays, by audio fingerprint |
| `identify_prompt` | name the library prompts in the last utterance; optionally pass or fail against the ones expected |
| `list_prompts`, `save_prompt` | show the prompt library; add a prompt to it from a call or a file |
| `speak_text` | say text into a call with MegaSIP's voice |
| `play_audio` | play a .wav, .ogg or .mp3 into a call |
| `stop_audio` | cut `speak_text` or `play_audio` short |

See [Listening to IVRs](/agents/listening/), [Recorded prompts](/agents/recorded-prompts/) and
[Talking to IVRs](/agents/talking/).

## Settings and housekeeping

| Tool | What it does |
| --- | --- |
| `get_settings`, `update_settings` | read and change settings and accounts (passwords are always redacted) |
| `say` | show the user a note in the window's agent log |
| `agent_instructions` | how to work with MegaSIP, the same text as `megasip --agents` |
