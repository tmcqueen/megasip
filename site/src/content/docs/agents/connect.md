---
title: Connect an agent
description: Add MegaSIP to Claude Code or another MCP client and join a MegaSIP window.
---

## Add MegaSIP to your MCP client

For Claude Code:

```sh
claude mcp add megasip -- megasip --mcp
```

Any MCP client that starts a server over stdin and stdout works the same way: the command is
`megasip --mcp`.

## Join a window

`megasip --mcp` opens no window of its own. It gives the agent three tools to find one:

- `list_sessions` lists the open windows.
- `join_session` joins one, with the agent's name.
- `leave_session` leaves one, or all of them.

The phone tools then act on the joined window. With no window open, `--mcp` keeps running and
`list_sessions` says so, so you can open MegaSIP later and the agent just lists again.

The quickest way in: click the grey robot button in the window you want, press **Copy prompt**,
and paste it into your agent.

```sh
megasip --mcp                           # list the open windows, then join one
megasip --mcp --session k7f2qm          # join that window straight away
megasip --mcp --session k7f2qm,p3hx9a   # join two windows at once
```

## Several windows at once

An agent can join several sessions, for example to call from one window to another. It calls
`join_session` for each, then passes `session_id` to every phone tool to say which window it
means. With one session joined, `session_id` can be left out; with two or more it's
required, so nothing lands on the wrong phone.

## Without a window

```sh
megasip --mcp -a <account> [--source …]
```

This skips sessions and drives one account: the window that has it, if there is one, or else
the account itself with no window. When the client disconnects, a headless `--mcp -a` hangs
up, un-registers and exits. A window the agent was in just carries on.

## Instructions for the agent

`megasip --agents` prints the instructions an agent should follow, and the
`agent_instructions` tool returns the same text.

## Logs

Stdout is the MCP channel, so `--debug` can't be used with `--mcp` unless it's over a
[Unix socket](/agents/unix-socket/). Set `MEGASIP_LOG=debug` for logs on stderr instead.
