---
title: Build from source
description: Build and install MegaSIP from source on Linux or Windows.
---

## Linux

On Debian 13, Ubuntu 26.04 or newer:

```sh
sudo apt install cargo build-essential pkg-config clang cmake libclang-dev \
    qt6-base-dev qt6-declarative-dev libasound2-dev qt6-svg-plugins \
    qml6-module-qtquick-controls qml6-module-qtquick-layouts qml6-module-qtquick-dialogs \
    qml6-module-qtquick-effects qml6-module-qtqml-models qml6-module-qt-labs-platform
# Optional, on Plasma: its style and its notifications (with Answer / Decline)
sudo apt install qml6-module-org-kde-qqc2desktopstyle qml6-module-org-kde-notifications
sudo apt install lld   # optional: faster linking

git clone https://github.com/tmcqueen/megasip.git
cd megasip
./install.sh          # builds, then installs into ~/.local (no sudo)
megasip
```

`install.sh` also installs the desktop entry, icon and notification config, and registers
MegaSIP for `sip:` and `tel:` links where no other app handles them.

The interface bundles the [Breeze](https://invent.kde.org/frameworks/breeze-icons) icons it
uses (LGPL-3.0-or-later). They're the icon theme where the desktop has none, as on Windows,
and fill in names the desktop's theme lacks.

## Windows

Install:

- Rust
- Qt 6.10 for MSVC, with Qt SVG
- CMake
- LLVM, for libclang (set `LIBCLANG_PATH` to LLVM's `bin` folder)

Put Qt's `bin` folder on `PATH`, then:

```powershell
cargo build --release -p megasip-qt
windeployqt target\release\megasip.exe
```

`windeployqt` gathers the Qt DLLs next to `megasip.exe`.

Building the app on Linux for Windows isn't practical: `cxx-qt` runs the target Qt's
`qmake`, and a Windows Qt only has `qmake.exe`. The core library alone does cross-compile:

```sh
cargo build -p megasip-core --target x86_64-pc-windows-gnu   # needs gcc-mingw-w64-x86-64
```

## Tests

See [Testing](/reference/testing/) for the unit tests and the end-to-end suite against
Asterisk.
