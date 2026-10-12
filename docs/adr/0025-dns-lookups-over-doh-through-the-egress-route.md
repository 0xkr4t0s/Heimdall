# 0025 — DNS lookups go over DNS-over-HTTPS through the run's HTTP client

- **Status:** Accepted
- **Date:** 2026-10-12
- **Related requirements:** TI-001, NFR-009

## Context
`ti_dns` (TI-001) asks for a domain's records. [11](../11-data-sources.md) planned "dnspython through the egress route", but the routes are HTTP CONNECT proxies (`vpn`) and SOCKS5 (`tor`), and neither carries the UDP (or plain TCP to port 53) that a classic resolver speaks. dnspython's own resolver and its DoH helper (`dns.query.https`) open their own sockets or build their own HTTP client, which the hard rules forbid: every outbound request goes through `ctx.http`, so it uses the run's route, takes a rate-limit token and fails closed when the route is down ([06 §2](../06-security-opsec.md)). Resolving through the worker's system resolver would also send every queried name from the operator's own connection.

## Decision
- `ti_dns` sends each question as an RFC 8484 DoH request: the DNS message in wire format, `POST`ed as `application/dns-message` with ID 0, through `ctx.http`. The resolver is config (`HEIMDALL_ADAPTER__TI_DNS__RESOLVER_URL`, default Cloudflare's `https://cloudflare-dns.com/dns-query`); any RFC 8484 resolver that takes `POST` works.
- dnspython (`dnspython>=2.7`) is used only to build questions and parse answers, in `parse.py`, with no I/O. Its resolver and query functions are never called.
- One query per record type (A, AAAA, CNAME, MX, NS, TXT, SOA, CAA by default). The run's questions and answers are captured as one JSON evidence item: raw wire bytes (base64) and their `dig`-style text, so the answer can be re-parsed and checked later.
- The adapter's default route is `vpn`: the resolver asks the domain's own name servers, which counts as target-related infrastructure.

## Alternatives considered
- **dnspython's resolver over UDP/TCP:** can't use the routes, so queries would leave from the operator's own connection, outside egress, rate limits and fail-closed.
- **DoH's JSON dialect (`application/dns-json`):** not standardised, supported by fewer resolvers, and loses the raw answer we want as evidence.
- **Asking the authoritative servers directly:** needs UDP/TCP 53 to target infrastructure, which the routes can't carry, and puts the route's exit in the target's logs.

## Consequences
- The DoH resolver sees every name `ti_dns` asks for. It sees the route's exit, not the operator; an operator who doesn't want that resolver can point `resolver_url` at another one (or a self-hosted one reachable through the route).
- Answers are the resolver's view (cached, possibly filtered), not the authoritative servers'. The evidence says which resolver answered.
- Later DNS consumers (reverse DNS for TI-002, DNS-change monitors for TI-006) reuse the same approach.
