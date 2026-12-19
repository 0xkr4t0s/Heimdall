# 00 — Vision & Scope

## What Heimdall is

Heimdall is a **self-hosted OSINT (open-source intelligence) platform** for one operator. The source is public (PolyForm Noncommercial with No AI Training terms, [ADR-0031](adr/0031-polyform-noncommercial-license.md), [ADR-0047](adr/0047-no-ai-training-terms.md)); every deployment is private to the one operator who runs it. It brings together tools that are normally spread across dozens of browser tabs, scripts and SaaS products: media verification, threat intelligence, people and entity investigations, and geospatial monitoring. It adds what those tools lack on their own:

1. **Fusion.** Each tool queries *several* sources and merges the results into one ranked, de-duplicated answer. The multi-engine reverse video search is the model for this: frames go to Google Lens, Yandex, Bing, TinEye and others, and come back as one merged result set.
2. **One graph.** Every tool writes its findings as entities (people, accounts, domains, images, vessels, …) into a shared, case-scoped entity graph, so a lead found by one tool can be followed up with any other.
3. **Evidence by default.** Everything collected is hashed at capture, logged and archivable, so findings can be re-checked and trusted later.
4. **AI assistance with a human in charge.** An LLM summarises, extracts entities and suggests next steps. The operator approves anything before it enters the case record.

## Users

- **Primary:** the owner, a single analyst operating the platform privately.
- **Builders:** the owner plus AI coding agents. The docs in `docs/` are their shared ground truth.

There is no multi-tenant use and no shared or public instance; the public repository is source, not a service. Designing for a single operator is a deliberate simplification. See [NFR requirements](01-requirements.md#nfr--non-functional).

## Goals

| ID | Goal | Measure of success |
|----|------|--------------------|
| G1 | Cut the time to verify a video or image | One upload gives merged reverse-search results from several engines (3 at M1: Google Lens, Yandex, TinEye), plus metadata and checks, without manual tab-switching. |
| G2 | Make pivots one click | From any entity in the graph, the operator can run every applicable tool (e.g. username → accounts, domain → certificates/DNS/IPs). |
| G3 | Keep a trustworthy record | Every artifact carries a SHA-256 hash, capture time, source URL, and the tool and version that produced it. |
| G4 | Avoid needless spend | Prefer free sources and browser automation over paid APIs. Paid APIs only where nothing free is good enough. See [ADR-0002](adr/0002-browser-automation-for-search-engines.md). |
| G5 | Stay buildable by agents | Modular adapters with one contract. Each new source is an isolated, testable unit. |

## Capability map

| Domain | Headline tools |
|--------|----------------|
| **Media verification** | Multi-engine reverse video/image search · metadata extraction · fact-check lookup · forensic checks (ELA, noise, clone) · chronolocation (sun position) · geolocation helper (OSM/Overpass) · near-duplicate finder · deepfake check (later) |
| **Threat intel / cyber** | Infrastructure pivot (CT logs, passive DNS, WHOIS/RDAP, hosting) · breach lookup · dark web search (Tor) · new-certificate/keyword watches |
| **Investigations** | Username enumeration (Maigret + Sherlock, merged) · email/phone pivots · company and officer lookup (Companies House, GLEIF, OpenCorporates, OpenSanctions) · social profile capture · face comparison (later) |
| **Geospatial** | Flight collector (ADS-B) · ship collector (AIS) · satellite imagery browser with before/after compare (Copernicus) · conflict event layers (GDELT, ACLED) · area-of-interest alerts |
| **Platform** | Cases · jobs · evidence store and capture · audit log · unified entity graph · global search · AI assistant · monitors and alerts · report export |

## Out of scope (for now)

- Multi-user collaboration, roles, sharing, or a hosted SaaS version.
- Offensive tooling: exploitation, credential attacks, active scanning of targets beyond passive lookups.
- Building and hosting a large face-recognition index of scraped images. Face comparison, if built, only compares images the operator supplies (`INV-008`).
- Mobile apps. The web UI only has to stay usable on a laptop.

## Guiding principles

1. **Passive first.** Query third parties and public data. Never touch a target's infrastructure more than a normal visitor would.
2. **Every source behind an adapter.** No tool or engine is called directly from the API or UI. See [04-adapter-spec.md](04-adapter-spec.md).
3. **Degrade gracefully.** One broken engine or source must never break a whole search. Results report what failed and why.
4. **Provenance on everything.** Every value in the graph knows which adapter, run and evidence item it came from.
5. **Simple to run.** One `docker compose up` on one machine.
