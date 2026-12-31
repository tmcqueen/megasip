---
title: Command-line reference
description: Every megasip command-line option.
---

| Option | What it does |
| --- | --- |
| *(none)* | Open a window with no account active, or raise the idle one. |
| `-a`, `--account <name>` | Open a window with that account active, by its short name. If another window already has it, that window comes to the front and makes the call (with `--source`, for that call only). |
| `<number or uri>` | Call a number, or a `sip:`, `tel:` or `callto:` link. |
| `--source <what>` | Send `<what>` instead of the microphone: a `.wav`, `.ogg` or `.mp3` file, `milli` (1004 Hz test tone), `pink` or `white` noise, or `tone:<hz>`. See [Test signals](/guides/test-signals/). |
| `--minimized` | Start in the system tray. |
| `--answer` | Answer the ringing call. |
| `--hangup` | Hang up all calls, in every window. |
| `--quit` | Quit every MegaSIP window. |
| `--cli -a <name>` | No window: commands on stdin, events as JSON lines on stdout. |
| `--mcp` | An MCP server on stdin and stdout for an AI agent. See [Connect an agent](/agents/connect/). |
| `--mcp --session <id>` | The same, joining that window's session. Repeat it, or give ids separated by commas, to join several. |
| `--mcp -a <name>` | An MCP server for one account: the window that has it, or else a phone with no window. |
| `--mcp-allow <prefix>` | With `--mcp`: only call numbers or URIs starting with `<prefix>`. Repeat for more. |
| `--socket unix://<path>` | With `--mcp`: serve MCP on a Unix socket instead of stdin and stdout. See [MCP over a Unix socket](/agents/unix-socket/). |
| `--tls-ca <pem-path>` | Also trust the CA certificates in this file for SIP over TLS. |
| `--tls-ca-only` | Trust only the custom CA certificates, not the built-in ones. |
| `--outbound` | With `-a`: use [SIP Outbound](/guides/sip-outbound/) for that account. |
| `--outbound-proxy <uri>` | With `-a`: an Outbound proxy for that account. Repeat for more than one flow. Implies `--outbound`. |
| `--sip-instance <urn>` | With `-a`: the `+sip.instance` to register, instead of the saved one. |
| `--path` | With `-a`: advertise `Path` support (RFC 3327). |
| `--agents` | Print the instructions for AI agents. |
| `--debug` | Log at debug level to stdout. |
| `-v`, `--version` | Print the version. |
| `--help` | Print the usage. |

## Environment variables

| Variable | Effect |
| --- | --- |
| `MEGASIP_LOG=debug` | SIP traces on stderr. |
| `MEGASIP_AUDIO_LOG=info` | Audio logging above warnings (`info` or `debug`). |
| `MEGASIP_SPEECH_THREADS` | Threads for speech recognition (default at most 4). |
| `MEGASIP_SPEECH_AUDIO_CTX=full` | Use Whisper's full 30-second window instead of one fitted to each prompt. |

## Exit codes

`megasip` exits with code 2 when its arguments can't be used: `--cli` without `-a`, an account
that's active elsewhere, a `--socket` path that exists or can't be made, or an Outbound or
`Path` option without `-a`.
