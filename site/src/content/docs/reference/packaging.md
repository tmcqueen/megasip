---
title: Packaging
description: Why MegaSIP ships .deb packages and a tarball rather than a Flatpak or Snap.
---

MegaSIP is packaged as a `.deb` (Debian, Ubuntu) plus a plain `.tgz`, and a zip on Windows.
Fedora `.rpm` and aarch64 (arm64) Linux builds are paused for now; releases before 0.15.1
carry them. It is not packaged as a Flatpak or Snap, for these reasons.

## One account per window depends on process IDs

Each window is its own process. The account locks in `megasip.db` and the IPC sockets
(`megasip-<pid>.sock`) tell windows apart by PID, and spot a crashed window by checking
`/proc/<pid>`. Flatpak starts every launch in its own PID namespace, so two windows could
both be PID 2 and couldn't see each other in `/proc`. Locks would go wrong without any error.
Fixing that means replacing PIDs with instance ids and file locks throughout, for no gain on
a native install.

## A sandbox changes how the desktop features work

Passwords, the tray, notifications, autostart, file dialogs and `sip:`/`tel:` links would
each go through a portal or a sandbox permission instead of the plain freedesktop D-Bus
services MegaSIP uses now. Each of those is behaviour to re-test on both Plasma and GNOME,
and a softphone that misses a ring because of a permission is worse than one that's harder
to install.

## Native packages use the system's Qt

That's what gives MegaSIP the desktop's style and theme, Plasma's when it's installed. A
Flatpak would bring its own Qt runtime, and a Snap would need content snaps; both are large
downloads for a small app.

## The target distributions already ship everything needed

MegaSIP needs Qt 6.5 or newer. Fedora 39+, Debian 13 and Ubuntu 24.10+ have it; Ubuntu 24.04
LTS (Qt 6.4) does not.

If MegaSIP is ever meant for a wider audience, Flatpak is the route to revisit, starting with
the PID change above.

## How releases are built

The Release workflow builds every file when a `v*` tag is pushed and attaches them to that
tag's release. The Linux packages are built on Debian 13; CI installs and starts each one on
Debian 13 and Ubuntu 26.04 before it's attached. Windows builds use the official Qt 6.10
(MSVC), packaged with `windeployqt`, and CI checks the package by running it with Qt off
`PATH` and screenshotting every screen.
