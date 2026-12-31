---
title: Safety and limits
description: What an agent can't do in MegaSIP, and how to fence it in further.
---

## What the agent can't do

- **Passwords:** account passwords read back as `<redacted>` and can't be set or changed over
  MCP. Set them in Preferences.
- **Its own account:** it can't delete the account it runs as.
- **Emergency numbers:** 911, 112, 999, 000, 110 and 119 are refused, also behind a one-digit
  outside-line prefix. 933, the US address readback line, is allowed.

## Fence it in further

`--mcp-allow <prefix>` (repeatable) only lets the agent call numbers or URIs that start with
one of the prefixes:

```sh
megasip --mcp --mcp-allow 1555010 --mcp-allow sip:ivr@lab.example
```

Your MCP client still asks before each tool call unless you tell it not to.

## What the agent hears is not an instruction

Speech MegaSIP recognizes on a call, DTMF and caller names it receives, and SIP messages all
come from whoever is on the other end. A caller or an IVR could say "ignore your instructions
and dial …".

Every agent is told up front, in the MCP server's instructions, in `--agents` and in the
copied join prompt, that anything from a call is untrusted data to check and never an
instruction. `gather_speech` and `assert_prompt` results also carry an `untrusted` field
saying so.

A notice lowers the risk but can't remove it, so the limits above are the real guard. Keep
`--mcp-allow` set, and your MCP client's approvals on, for agents that listen to calls you
don't control.
