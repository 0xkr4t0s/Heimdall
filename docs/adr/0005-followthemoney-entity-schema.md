# 0005 — FollowTheMoney as the entity schema

- **Status:** Accepted (2026-10-10, M2.1)
- **Date:** 2026-10-03
- **Related requirements:** GRAPH-001/002/008

## Context
A unified graph needs one vocabulary across all tools. Inventing one is easy at first and costly later: importers, matching and interop all have to be built by hand.

## Decision
Use **FollowTheMoney (FtM)** through the `followthemoney` Python library for entity schemata, property types and statements. Add Heimdall-specific concepts as `Hd*` extension schemata in `graph/schema/heimdall.yml` (domains, IPs, certificates, web results, frames, onion services, AOIs; see [03](../03-data-model.md)).

## Alternatives considered
- **A custom schema:** full control, but no interop and more design work.
- **STIX 2.1:** good for threat intel, a poor fit for people, companies and media verification. Heimdall can *export* STIX for TI entities later if needed.

## Consequences
- Direct interop with OpenSanctions (bulk FtM data), OpenAleph and FtM tooling.
- The statement model matches GRAPH-002 provenance needs.
- Extension schemata must be kept compatible with FtM upgrades. Pin the library version, and test the schema load on upgrade.

## Implementation notes (M2.1, 2026-10-10)
- followthemoney is pinned to `>=4.11,<4.12`. 4.x is the line OpenSanctions publishes, and it has no `domain` property type, so `HdDomain.name` uses FtM's `name` type and the domain rule lives in `graph/normalize.py`.
- FtM 4 depends on `normality` 3, which needs PyICU. PyICU publishes no wheels, so it builds against libicu: CI installs `libicu-dev` and `pkg-config`, and the image builds the virtualenv in a separate stage with a compiler and ships only `libicu72`.
- FtM looks schemata up through `Model.instance()`, so `heimdall.graph.model` replaces that singleton with the extended model. Code imports `model` from there, never `followthemoney.model`.
- `tests/unit/test_graph_model.py` is the upgrade check: it loads the extension, checks each `Hd*` parent and the FtM core names 03 §2.1 relies on.
