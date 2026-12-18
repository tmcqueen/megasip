---
title: Preferences
description: Where MegaSIP's settings live and what each Preferences page covers.
---

Preferences open in their own window: the gear in the status bar, **Preferences…** in the
tray menu, or **Ctrl+,**. Changes apply when you press **Save**, so accounts re-register once
and not on every keystroke.

## Pages

- **Accounts:** your accounts and the selected one's details. Server, username, password and
  display name are up front. Domain, login, proxy, transport, SRTP, public address, timers,
  voicemail number, dialing prefix and hide caller ID are under **Advanced**.
- **Audio:** devices, ringtone, voice processing and codec order.
- **Calls:** auto answer, call waiting, DTMF method and auto hang-up.
- **Availability:** do not disturb, call forwarding and deny incoming.
- **General**, **Network** and **Logging**.
- **Agents**, a heading with three pages under it:
  - **Sessions:** what happens when an agent joins: muting the microphone, join and leave
    sounds, and the transcript's font size.
  - **Speech Recognition:** the engine (Whisper or Parakeet) and its model (download, cancel,
    resume, delete), ONNX Runtime for Parakeet, the prompt library folder, and whether to
    pre-load the model when an agent connects. See [Listening to IVRs](/agents/listening/).
  - **Text to Speech:** the voice (with a **Play** button to hear it), speed, the Kokoro model
    and ONNX Runtime, and whether to pre-load the voice. See
    [Talking to IVRs](/agents/talking/).
- **About:** the version, a link to the project, and **Check for updates**.

The version also shows in the title of the main window and of Preferences.

## Update check

A few seconds after a window starts, MegaSIP asks GitHub
(`api.github.com/repos/tmcqueen/megasip/releases/latest`) whether a newer release is out, and
if so shows a banner with a **Download** button that opens the release page. It never
downloads or installs anything. Offline, or when GitHub doesn't answer, it says nothing;
**About > Check for updates** shows why.

Turn the start-up check off under **About** ("Check for a new version when MegaSIP starts").
The request sends only MegaSIP's version as its user agent, honours `HTTPS_PROXY`, and
trusts the system's certificate store.

## Where settings are kept

See [Files and folders](/reference/files/).
