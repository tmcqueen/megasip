---
title: Files and folders
description: Where MegaSIP keeps settings, passwords, history, logs and models.
---

| What | Where |
| --- | --- |
| Settings and accounts (no passwords) | `~/.config/megasip/settings.json`, owner-only |
| SIP passwords | Your wallet (KWallet or any Secret Service wallet), as "MegaSIP: &lt;account&gt;" |
| Call history and which window has which account | `~/.local/share/megasip/megasip.db` (SQLite) |
| Contacts | `~/.local/share/megasip/` |
| Log files | `~/.local/share/megasip/logs/sip.log` and `audio.log` |
| Speech models | `~/.local/share/megasip/models` (`%LOCALAPPDATA%\megasip\models` on Windows) |
| Downloaded ONNX Runtime | `~/.local/share/megasip/runtime` |
| Account icons | `~/.local/share/megasip/icons/`, with hidden `.desktop` files in `~/.local/share/applications/` |

## Passwords

Passwords that older versions left in `settings.json` are moved into the wallet the next time
MegaSIP starts. If the wallet can't be reached, **Save** fails and shows the error; nothing is
ever written in plain text.

## Crashed windows

A window that crashes leaves its account free for the next one: MegaSIP checks whether the
process that held it is still running.
