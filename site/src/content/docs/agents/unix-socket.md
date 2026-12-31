---
title: MCP over a Unix socket
description: Connect a test harness to MegaSIP's MCP server over a Unix socket instead of stdio.
---

An agent that starts MegaSIP itself, such as a test harness, can skip the stdio bridge and
connect to a socket instead:

```sh
megasip --mcp --socket unix://$XDG_RUNTIME_DIR/megasip-$RANDOM.sock
megasip --mcp -a office --socket unix:///tmp/megasip-test-42.sock
```

`--socket unix://<path>` works with every `--mcp` form. The agent picks the path and MegaSIP
makes the socket there, readable and writable by you only, then speaks the same
newline-delimited JSON-RPC as on stdin and stdout. `unix:///abs/path` is absolute and
`unix://rel/path` is relative to the working directory.

MegaSIP exits with code 2, before doing anything else, if:

- the path already exists (it never deletes a file it didn't make),
- its folder is missing, or
- the socket can't be made; for example, the path is too long (Linux allows about 107 bytes).

## Lifetime

One agent per socket: once the agent connects, MegaSIP stops listening, so a second client is
refused. When the agent disconnects, MegaSIP closes the socket and deletes the file. It
deletes it as well when it exits for any other reason, Ctrl+C and SIGTERM included.

A crash or `kill -9` runs no code, so then the file stays behind. It won't get in the way of
the next run if the agent picks a new path each time, but use `$XDG_RUNTIME_DIR` (cleared at
logout) rather than `/tmp` so leftovers don't pile up.

With `--socket`, stdout is free, so `--debug` works too.

## Windows

Not supported yet. Windows 10 1803 and later do have Unix sockets, but Rust's standard
library and tokio don't offer them there, so it needs a separate implementation. The URL form
leaves room for `tcp://host:port` later.
