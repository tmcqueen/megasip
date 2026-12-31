---
title: Testing
description: MegaSIP's unit tests and its end-to-end suite against Asterisk.
---

```sh
cargo test                 # unit tests
tests/interop/run.sh       # end-to-end against a private Asterisk on 127.0.0.1:5070
```

The interop suite starts its own Asterisk (the system service can stay off) and four headless
instances (`megasip --cli`). Each instance feeds its own test tone into the call instead of
using a microphone. The suite checks:

- registration
- calls over Opus, G.722, G.711 and SRTP
- that each side hears the right tone
- hold and resume
- DTMF
- decline, cancel and busy
- blind and attended transfer
- conference
