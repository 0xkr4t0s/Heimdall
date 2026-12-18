# 0030 — Agent-in-the-loop geolocation: rounds as runs, clues as constraints, skills as data

- **Status:** Accepted (owner, 2026-12-18); amended by [ADR-0032](0032-overhaul-plan-leads-challenge-deferred-prior.md)
- **Date:** 2026-12-18
- **Related requirements:** GEO-010…GEO-021, AI-008, UI-006 (supersede MV-012, MV-013)

## Context
The owner wants geolocation of images and video in a case to be a headline capability, with an AI agent doing the legwork the way an expert geolocator does, and the operator in charge. Heimdall today has the parts around it (media ingest, keyframes, OCR, metadata, transcripts, crop, reverse search, an LLM layer with per-case policy, a graph with provenance) but no vision input to the model, no map, and only two small helpers planned for M6 (Overpass feature search, MV-013; sun position, MV-012). A separate study is turning expert geolocation techniques into agent skills, so the design has to take those skills in as they arrive. Full design: [13-geolocation.md](../13-geolocation.md).

## Decision
- **An investigation is its own workflow, in a new `geoint` schema** (investigation, clue, candidate, step; migration `0010`). Only an operator-confirmed location enters the graph, as an `HdGeolocation` entity with a verification bundle as evidence.
- **One agent round is one `ai_geolocate` adapter run.** The round reads the investigation through `ctx.read_geoint`, calls the model through `ctx.llm` with images, and writes proposals through `ctx.geoint`. A round asks for tool calls; each becomes a child job of an existing or new adapter. Autopilot, the default (owner, 2026-12-18), starts the next round when the round's jobs finish, within a per-investigation budget, until it has a shortlist for the operator to verify; step mode waits for the operator between rounds.
- **The model proposes clues with constraints from a closed vocabulary; code combines them.** A solver (`heimdall/geoint/solver.py`) intersects country sets, geometries, latitude bands, biomes, OSM feature hits and sun constraints, eliminates candidates with the reason recorded, and ranks the rest with a shown score breakdown.
- **Skills are versioned data packages in the Agent Skills layout** (`SKILL.md` + `skill.toml` + `references/`) in a skill pack the operator mounts (ADR-0029). Descriptions are always in the prompt; bodies and reference tables load when triage or a round picks them. Each clue records `skill@version`. An extra skills directory can be mounted without a release.
- **Vision input is added to the provider layer** (AI-008): `RenderedPrompt` gets image parts; Claude takes them as image blocks; Ollama uses a configured vision model; images are re-encoded from pixels so no metadata leaves. The case's LLM policy applies unchanged.
- **Tool calls are gated by a config list.** Local and passive tools run without asking; tools that send case media to a third party (reverse search, street-level lookups by image) need the operator's approval once per investigation (owner, 2026-12-18), after which the agent may call them freely for that investigation; each call is still a job with evidence.
- **The map moves forward from M5.** MapLibre with a local Protomaps basemap served by the API, and an optional imagery source fetched by a **tile service in the worker** through `core.egress`, cached on disk, served by the API from that cache. The UI still makes no third-party request and the API still never calls out.
- **MV-012 and MV-013 move into this milestone** as GEO-016 and GEO-015, built as agent tools that the operator can also run by hand.

## Alternatives considered
- **One long-running agent job per investigation:** simpler to write, but a job that waits hours for the operator holds a worker slot, loses retries and per-step progress, and puts all tool calls inside one run instead of as auditable jobs.
- **Clues and candidates as graph statements (`origin='ai'` proposals, as M2.7):** reuses review UI, but candidates need geometry and an `eliminated` state, an investigation produces many throwaway proposals that would crowd the graph, and the graph is for findings.
- **Let the model pick the final location directly (end-to-end "where is this"):** fast and sometimes right, but the answer can't be explained or checked, and errors are confident. Kept as one input (the model's own candidates and the learned prior) to the solver, not as the decision.
- **Skills as Python plugins:** more powerful, but the study's output is prose and tables, and code skills would need review and tests for every addition. Deterministic checks that need code live in the solver or in adapters instead.
- **Tiles straight from a public tile server in the browser:** breaks 12 §10 (no third-party requests from the UI) and leaks case areas of interest to the tile host.
- **A hosted geolocation API (commercial "where was this taken" services):** sends case media to a vendor, costs money per call, and can't be audited.

## Consequences
- New code areas: `heimdall/geoint/` (schema, solver, skills registry, read/write services), adapters `ai_geolocate`, `geo_overpass`, `geo_nominatim`, `geo_suncalc`, `geo_tiles`, `geo_streetlevel`, `geo_prior`, later `geo_match`; frontend `features/map/` and `features/geolocate/`.
- `RunContext` gains `read_geoint` and `geoint`, the way it gained `read_case` (ADR-0026). The adapter import contract is unchanged: `ai_geolocate` doesn't import `heimdall.geoint` services.
- The AI worker image grows bundled open datasets (Natural Earth admin-0, an ecoregions layer) and, if GEO-018 is taken, a local location model.
- M5 reuses the map, the tile service and the `geo` schema; GEO-003's case Map tab shows confirmed geolocations and evidence GPS from MG.8a.
- A geolocation eval (GEO-021) joins the AI eval as a gate for prompt, skill and model changes.
- Parallel PRs: this ADR and migration `0010` are renumbered by whichever PR merges later (project rule).
