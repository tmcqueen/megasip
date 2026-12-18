---
title: Logging
description: Log levels, log files, Venator and terminal logging in MegaSIP.
---

SIP and audio are logged separately, so audio-system chatter doesn't bury the SIP trace. Set
logging up under **Preferences > Logging**. Changes apply as soon as you save, without a
restart.

- **Levels:** one for SIP and calls, one for audio. **Debug** on SIP shows every SIP message.
- **Log files:** `~/.local/share/megasip/logs/sip.log` and `audio.log`. Each starts over
  after 20 MB, keeping the previous one as `*.log.old`.
- **[Venator](https://crates.io/crates/venator-app):** sends both logs to the viewer (default
  `127.0.0.1:8362`), where you filter by target: `megasip::engine` for SIP, and `pulseaudio`,
  `cpal` or `megasip::media` for audio. Start Venator first. While it isn't running, MegaSIP
  retries every 5 seconds, which costs up to 100 ms on the logging thread, so leave it off
  when you're not using it.

## On the terminal

```sh
MEGASIP_LOG=debug megasip          # prints the SIP trace
MEGASIP_AUDIO_LOG=info megasip     # audio is limited to warnings unless you set this
megasip --debug                    # debug level to stdout
```

`--debug` shows what the command line found in settings and `megasip.db`, which window it
hands a request to and over which socket, and what that window did with it. Run both the
window and the second command with `--debug` to follow a hand-off from end to end.
