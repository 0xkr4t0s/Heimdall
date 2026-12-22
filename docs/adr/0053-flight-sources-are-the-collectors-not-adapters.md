# 0053 — Flight sources belong to the collector; positions are kept raw and as samples

- **Status:** Accepted (card W3.3)
- **Date:** 2026-12-22
- **Related requirements:** GEO-001, GEO-008, NFR-005, NFR-010

## Context
The collector asks for aircraft positions around the clock, not as part of a job. The adapter contract (04) is built around a job's run: an input, evidence, results, retries by the queue. Its §7 sketched collector adapters with a `stream()` method, in Python, before there was one.

The three ADS-B services (adsb.lol, airplanes.live, adsb.fi) run the same software and answer in the same format. They differ in their address, a few paths, their limits and whether they want a key: airplanes.live answers nobody without the key of a paid plan.

Positions pile up: one aircraft seen every 30 seconds is 2,880 rows a day. NFR-010 asks for raw positions for a while and thinner ones for good.

## Decision
- **The ADS-B services are a table inside `heimdall-collector`** (`source.rs`): a name, a base URL, how it spells each question, its rate limit. They are not adapter crates, as the imagery sources in `heimdall-maps` aren't (ADR-0030). The hard rules for outside sources hold: requests leave through `heimdall-egress` on the collector's route and fail closed when it is down, every request takes a token from the source's bucket in Redis first, and errors have the adapters' types. The API never asks a service itself; it reads what the collector stored.
- **Sources are tried in order for each question.** One that fails rests, longer each time; one out of tokens is passed over. So adsb.lol's daily quota is spread over the day and the others fill in. adsb.fi comes second because it is free; airplanes.live is last and passed over until its key is set.
- **OpenSky history is an adapter**, `geo_opensky`: it is asked once, for a job, and its answer is evidence. Its waypoints don't go into the collector's series, which holds only positions as received.
- **Two tables.** Every position that says something new goes into `geo.aircraft_position`. The first of each aircraft in each interval (`sample_s`, 300) goes into `geo.aircraft_sample` too, in the same transaction. The first table is dropped by age (`retention_days`, 90), the second is kept.
- **They are TimescaleDB hypertables where the extension is there**, with chunks of a day and of 30 days, compressed two days after they end. On a plain Postgres they are ordinary tables and the same functions delete rows. The collector runs as the runtime role, so migration 0018 gives it functions that drop, compress and measure, and nothing more.

## Alternatives considered
- **An adapter crate per service with a `stream()` in the SDK.** Three crates that differ in five lines, and a second kind of run context that only the collector would use. Ships (W3.4) hold one connection to one service, so they wouldn't share it either.
- **A TimescaleDB continuous aggregate for the samples.** It would average positions, or need `first()`, which only TimescaleDB has, and the tests on a plain Postgres would run something else. Its refresh policy and the retention policy also have to be kept apart, or dropped positions vanish from it. A row written once can't.
- **TimescaleDB's own retention and compression policies.** They run as the owner, from settings stored in the database. The settings are the operator's environment, which the collector reads at every start.

## Consequences
- A new ADS-B service with this format is an entry in one file. One with another format needs a parser beside `adsb.rs`.
- Storage a day, measured on TimescaleDB 2.30 with positions every 30 seconds: 180 bytes a row, 35 once compressed, and at most 165 a sample (10-runbook §3).
- Changing `sample_s` applies from then on; samples made before keep their interval.
- Monitors (W3.7) read the series and need nothing from the collector.
