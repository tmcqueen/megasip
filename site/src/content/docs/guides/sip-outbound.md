---
title: SIP Outbound and Path
description: Keeping a registration reachable through edge proxies with RFC 5626 and RFC 3327.
---

[SIP Outbound](https://www.rfc-editor.org/rfc/rfc5626) keeps a connection open to one or more
edge proxies so calls can reach a phone behind NAT or a firewall. Turn it on per account under
**Accounts > Advanced**, with `"outbound": true` in `settings.json`, or with `--outbound` and
`-a`. It also advertises `Path` support ([RFC 3327](https://www.rfc-editor.org/rfc/rfc3327)),
which `--path` or `"path": true` turns on by itself.

| Setting | Meaning |
| --- | --- |
| `outbound` | Use SIP Outbound. |
| `outboundProxies` | One registration flow per proxy. Used only with `outbound`; empty means the account's outbound proxy. |
| `instanceId` | The `+sip.instance` URN. Generated once and saved. |
| `path` | Advertise `Path` support. |

## UDP is not conformant

Use TCP or TLS. Over UDP, MegaSIP keeps the NAT binding open with CRLF, but RFC 5626
requires STUN keep-alives there and forbids CRLF. So over UDP:

- a dead flow is only noticed when a `REGISTER` times out, so failover is slow;
- a change of public address is not noticed from keep-alives;
- an edge proxy that expects STUN may expire the flow.

## Servers without Outbound

A server that doesn't answer with `Require: outbound` is treated as an ordinary registrar:
the NAT Contact rewrite applies, and only the first flow keeps a registration. The others
stand by and take over if it fails.

## Reconnecting

Against an Outbound server a lost flow is retried after a random wait that doubles with each
failure, up to 30 minutes (RFC 5626 §4.5). After a long network outage, reconnecting can
therefore take up to 30 minutes; restarting MegaSIP skips the wait. Without Outbound the delays are 5 to 30 seconds.
