---
title: Call quality reports
description: What MegaSIP's call quality report contains, during and after a call.
---

`call_quality_report` gives an agent the numbers you'd read off the
[debug window](/guides/debug-window/#call-quality). During a call it returns a spot report;
after the call, the final one. Reports for the last 50 calls are kept until the server exits.

## What's in a report

- **MOS and R-factor.**
- **Loss, jitter,** late and duplicate packets, buffer underruns and SRTP failures.
- **Packet and byte counts** each way.
- **A timeline in 5-second windows,** so a burst of loss shows up even when the call's
  average looks fine.
- **Findings in plain words,** such as "No RTP was received: one-way audio".
- **Levels over the whole call:** average, maximum, and seconds of silence.

During a call it also has the live microphone and speaker levels and the dominant frequency
coming back. So "dial the echo test with `milli` and check I hear 1004 Hz" is something an
agent can check by itself.

## About the MOS

The MOS is a simplified ITU-T G.107 E-model with a nominal network delay (there's no RTCP
round trip yet). It's good for comparing calls, not a certified score.
