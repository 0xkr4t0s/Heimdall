# 0063 — Ships come from Open Waters, over one connection

- **Status:** Accepted (card W3.4)
- **Date:** 2026-12-22
- **Related requirements:** GEO-002, NFR-005, NFR-009, NFR-010

## Context
GEO-002 named aisstream.io. It shuts down on 31 December 2026 and gives out no new keys ([notice](https://aisstream.io), read 2026-12-22), so a collector built on it would work for nine days.

[Open Waters AIS](https://openwaters.io/ais/) relays the same kind of data: ship positions of the Norwegian and Finnish authorities, of AISHub (about a minute behind) and of volunteers' receivers. It answers without an account, within limits, and its server, aiscast, is open source. It is a beta without a promise of uptime. It has two streams: `/v0/stream`, which imitates aisstream's, and its own, `/v1/stream`.

A connection for this is not an HTTP request, and nothing in `heimdall-egress` opened one.

## Decision
- **Ships come from an aiscast server, Open Waters unless told otherwise.** `HEIMDALL_COLLECTOR__AIS_URL` is a setting, so the operator can name another server or run one beside an own receiver. Empty turns ship tracking off.
- **We speak `/v1/stream`.** It works without a token, says on connecting what it allows, names the receiver and the credit of each message, and repeats to a new subscription the last message of each ship heard in the last half hour, so the map is full at once. Messages it rebuilt from memory after a restart have no `id`, and their positions are not stored. `/v0/stream` needs an account's token and leaves the source out.
- **One connection, one subscription** for all active areas and watched vessels, replaced on the same connection when they change. Nothing watched, no connection.
- **We ask for no more than the server allows**, oldest areas and watches first, and say in `GET /api/geo/collector` what was left out. One box too many has the server refuse all of them, and an empty subscription means every ship in the world, so neither is ever sent.
- **The connection counts as dead after 90 seconds of silence**; the server pings every 30. It is opened again after 5 seconds, doubled up to 5 minutes, with jitter, and an hour after a refused token.
- **WebSockets are opened by `heimdall-egress`** (`connect_websocket`): the opening request goes through the same HTTP client as every other, so the route's proxy, its name resolution and failing closed are the same. `clippy.toml` disallows the WebSocket library's own connectors.
- **Storage is the aircraft's** ([ADR-0053](0053-flight-sources-are-the-collectors-not-adapters.md)): every position kept in `geo.vessel_position` for the retention period, one per interval in `geo.vessel_sample` for good. A ship under way is stored every 30 seconds at most, one that stays within 100 metres every ten minutes. The source stays on each row, and the credits it asks for are in `geo.ais_credit`.

## Alternatives considered
- **aisstream.io until it closes.** No new keys, and nine days.
- **An AISHub account.** Only for those who feed it from a receiver of their own.
- **The Norwegian and Finnish authorities' streams directly.** Open, but two protocols for two coasts, which Open Waters already relays.
- **A paid service** (Datalastic, VesselFinder, MarineTraffic). Kept in mind if coverage turns out too thin.
- **One table of vessels and aircraft together.** Their columns have little in common beyond place and time, and W3.5 builds on the aircraft's answers as they are.

## Consequences
- Coverage is what the network hears: good on the coasts tried on 2026-12-22 (Bergen, Helsinki, Rotterdam, Singapore: 3,100 ships in 150 seconds), little far out at sea. A quarter of those positions came through aisstream.io, which will be gone.
- Without a token the areas may cover 100 square degrees together, with 10 watched vessels. A free token raises that to 400 and 50.
- If Open Waters closes too, another aiscast server is a change of one setting. A service with another protocol needs a reader beside `ais.rs`.
- Q5d and W3.7 read `geo.vessel_position` and `geo.vessel_sample`; both have an index by time.
