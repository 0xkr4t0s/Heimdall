# 0005 — FollowTheMoney as the entity schema

- **Status:** Proposed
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
