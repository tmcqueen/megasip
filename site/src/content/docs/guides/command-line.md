---
title: Command line
description: Open accounts, place and answer calls, and run MegaSIP without a window from the command line.
---

The `megasip` command talks to the windows that are already running, so it works well from
scripts, launchers and links.

```sh
megasip                         # a window with no account active (or the idle one, raised)
megasip -a work                 # a window with the account whose short name is "work";
                                # if another window has it, that window comes to the front
megasip -a work 1002            # ...and call 1002 once it's registered
megasip 1002                    # call from the window with the default account (or sip:…, tel:…)
megasip --answer                # answer the ringing call
megasip --hangup                # hang up all calls, in every window
megasip --quit                  # quit every window
megasip --minimized
```

`-a` takes an account's [short name](/guides/accounts-and-windows/#display-names-and-short-names).
When another window already has that account, the request goes to that window.

## Headless

```sh
megasip --cli -a <account> [--source …]
```

`--cli` runs one account with no window: commands on stdin, events as JSON lines on stdout.
It refuses to start (exit code 2) without `-a`, or if the account is active elsewhere. Its
calls are saved to that account's history. It's handy for scripting, and it's what the
[end-to-end tests](/reference/testing/) use.

For an AI agent rather than a script, use `--mcp` instead. See
[Connect an agent](/agents/connect/).

## Every option

The full list is in the [command-line reference](/reference/command-line/).
