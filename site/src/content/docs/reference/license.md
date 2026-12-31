---
title: License
description: MegaSIP's license, third-party components, and its relationship to MicroSIP.
---

MegaSIP is free software, licensed under the
[GNU General Public License, version 3 or later](https://github.com/tmcqueen/megasip/blob/main/LICENSE)
(GPL-3.0-or-later).

Versions up to and including v0.16.0 were released under GPL-2.0-or-later and remain
available under those terms.

For other licensing terms, email [licensing@megasip.dev](mailto:licensing@megasip.dev).

## Third-party components

Third-party components and their licenses are listed in
[`THIRD_PARTY_LICENSES.md`](https://github.com/tmcqueen/megasip/blob/main/THIRD_PARTY_LICENSES.md).
Speech models and ONNX Runtime aren't shipped with MegaSIP; they're downloaded on request,
under their own licenses. `espeak-ng` is run as a separate program when it's installed, not
linked.

## MicroSIP

MegaSIP is built in Rust and inspired by [MicroSIP](https://www.microsip.org/). It does not
include any source or assets from MicroSIP. We admire and appreciate the work done by the
MicroSIP developers, which inspired this project.
