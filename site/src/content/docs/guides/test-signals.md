---
title: Test signals and files
description: Send a sound file, a test tone or noise into calls instead of the microphone.
---

`--source` sends something else in place of the microphone, for every call in that window:

```sh
megasip -a work --source greeting.mp3 1002   # .wav, .ogg or .mp3, looped from the top of each call
megasip -a work --source milli               # 1004 Hz test tone at 0 dBm0
megasip -a work --source pink                # pink noise at -20 dBFS (also: white)
megasip -a work --source tone:440            # a sine at any frequency
```

With `-a`, if another window already has that account, that window makes the call with the
source and goes back to what it was sending (usually the microphone) once the call ends. It
won't switch while a call is up, since the source would go out on that call too. Otherwise a
new window opens and keeps the source for all its calls.

While a source is set:

- The window shows **Source: …** next to the account, and the call panel's level meter is
  labelled with it.
- The microphone choice in Preferences is disabled.
- Echo cancellation, noise suppression and microphone gain don't touch the source.

Files are decoded up front, and anything past 10 minutes is cut.

Agents can do the same per call with `dial` and `set_source`; see the
[agent tools](/agents/tools/).
