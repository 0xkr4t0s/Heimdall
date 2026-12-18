# 01 — Software Requirements Specification

Version 0.1 · 2026-10-03

Each requirement has an ID, a MoSCoW priority (**M**/**S**/**C**/**W**), a target milestone (see [09-roadmap.md](09-roadmap.md): M0–M2, MG, the waves W1–W3 that build the rest of M3–M6 since 2026-12-18, `any` for cards that can run at any time, M6+ for later), and a status. Statements use "shall" and are written to be testable. Acceptance criteria refine the statement. Where none are given, the statement itself is the test.

Terms: **case**, an investigation container. **Job**, one run of one or more adapters. **Adapter**, a wrapper around one source or tool. **Entity**, a node in the graph. **Evidence item**, an immutable captured artifact. See [03-data-model.md](03-data-model.md).

---

## CORE — Cases, jobs, platform

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| CORE-001 | M | M0 | The system shall let the operator create, rename, archive and delete cases. Each case has a title, description, tags, created/updated timestamps and status (`open`, `archived`). | done (R15, 2026-12-18: ported to Rust as `heimdall-cases`, matching the Python routes) |
| CORE-002 | M | M0 | All entities, evidence, jobs, notes and AI outputs shall belong to exactly one case. Entities may be *linked* across cases (GRAPH-006). | done (entities from M2.2; AI outputs carry the case from M2.7) |
| CORE-003 | M | M0 | The system shall run all adapter work as asynchronous jobs with states `queued`, `running`, `succeeded`, `partial`, `failed`, `cancelled`, plus progress events streamed to the UI. | done |
| CORE-004 | M | M0 | A job made of several adapter runs shall finish as `partial` (not `failed`) when at least one run succeeds and at least one fails. Each failed run records its error class and message. | done |
| CORE-005 | M | M0 | The operator shall be able to cancel a queued or running job. Running adapters shall stop within 10 s of cancellation. | done |
| CORE-006 | M | M0 | The system shall keep an append-only audit log of every operator action and every adapter run (who/what, when, inputs, outputs referenced by ID, tool version). See [05-evidence-spec.md](05-evidence-spec.md). | done |
| CORE-007 | S | M2 | The system shall provide a global search across entities, notes, evidence text (OCR/extracted) and job results, filterable by case. | done (notes, evidence text and job results in M2.9; entities by their live statements in M2.13; R15, 2026-12-18: ported to Rust as `heimdall-cases`) |
| CORE-008 | S | W3 | The system shall support **monitors**: saved queries re-run on a schedule (e.g. new certificates for a domain keyword, an aircraft entering an area). New results raise alerts. | planned |
| CORE-009 | S | W3 | Alerts shall show in the UI and may optionally be pushed to a webhook (e.g. ntfy, Telegram bot). | planned |
| CORE-010 | M | M0 | Case notes: the operator shall be able to write Markdown notes attached to a case or to any entity. | done (notes on entities: M2.2, `GET /api/cases/{id}/notes?entity_id=`; R15, 2026-12-18: ported to Rust as `heimdall-cases`) |
| CORE-011 | S | W1 | Report export: the system shall export a case (selected entities, evidence, notes, graph snapshot) as a self-contained HTML/PDF report plus a ZIP with evidence files and a hash manifest. | planned |
| CORE-012 | M | M0 | Adapters shall be registered through a plugin registry and listed in the UI with health status (last success, last failure, canary result). | done (canary results: M1.12, `scripts/run_canaries.py`) |
| CORE-013 | S | W2 | **Server-side recipes.** Named, server-defined chains of adapter runs with post-steps and the `waiting_for_input` state (07 §3) shall start from one click, and the investigation agent (AI-009) shall be able to use them as plan steps. First recipes: `username_sweep`, `domain_pivot`, `new_video`. | planned |
| CORE-014 | C | W2 | **MCP server.** The API may expose case reads and adapter or recipe runs as MCP tools, behind a token scoped to MCP and off by default. Every call is audited and every run is an ordinary job through the egress route. | planned |
| CORE-015 | S | W3 | **Channel archiving.** A monitor (CORE-008) shall capture new posts of a followed public channel as evidence, preferring access that needs no account, and queue their new media for reverse search and geolocation (the `new_video` recipe). A rerun adds nothing already captured. | planned |

## EVD — Evidence & chain of custody

Details are in [05-evidence-spec.md](05-evidence-spec.md).

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| EVD-001 | M | M0 | Every captured artifact (upload, screenshot, page capture, downloaded media, API response) shall be stored as an immutable evidence item, addressed by its SHA-256 hash computed at capture time. | done |
| EVD-002 | M | M0 | Each evidence item shall record: SHA-256, size, MIME type, capture timestamp (UTC), source URL or upload origin, capturing adapter and version, job ID, and case ID. | done |
| EVD-003 | M | M1 | Web page capture: given a URL, the system shall save a full-page screenshot (PNG), the rendered HTML, a WARC (or MHTML if WARC fails), and the HTTP response headers, as linked evidence items. | done (`capture_page`, M1.10; live canary not yet run) |
| EVD-004 | S | M1 | Web page capture shall optionally submit the URL to the Internet Archive (Save Page Now) and archive.today, and record the resulting archive URLs and times. | in-progress (`capture_page`, M1.10: built and contract-tested; both services still to be checked live) |
| EVD-005 | M | M0 | The system shall verify the integrity of stored evidence on demand and on a weekly schedule by re-hashing files. Mismatches raise a critical alert. | in-progress (alert is a critical log line until CORE-009, W3.1) |
| EVD-006 | C | any | The system shall optionally obtain RFC 3161 trusted timestamps for evidence hashes from a configured TSA. | planned |
| EVD-007 | M | M0 | Evidence items shall never be modified or deleted by adapters. Deletion is operator-only, logged in the audit log, and leaves a tombstone record holding the hash. | done |
| EVD-008 | S | M1 | Derived artifacts (keyframes, crops, thumbnails, OCR text) shall be evidence items that link to their parent through `derived_from` and record the transformation and its parameters. | in-progress (keyframes: M1.2; OCR text and metadata tool output: M1.3; crops: M1.11; result thumbnails (M1.9) are downloads with `source_url`, not derived, ADR-0021) |

## GRAPH — Unified entity graph

Details are in [03-data-model.md](03-data-model.md).

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| GRAPH-001 | M | M2 | All adapters shall emit findings as entities and relationships using the FollowTheMoney (FtM) schema, plus Heimdall extension schemata ([ADR-0005](adr/0005-followthemoney-entity-schema.md)). | in-progress (M2.1: FtM model, `Hd*` schemata, normalisation, entity IDs; M2.2: `ctx.emit_entity`; M2.13: `capture_page` emits `HyperText` + `HdWebResult`, fused reverse-search results are promoted as `HdWebResult`; the media adapters don't emit yet) |
| GRAPH-002 | M | M2 | Every property value shall be stored as a *statement* with provenance: adapter, job, evidence item (if any), observed time, and confidence. | done (M2.2: `graph.statement`, `ctx.emit_entity`, entity API) |
| GRAPH-003 | M | M2 | The system shall detect duplicate entities (same strong identifier, e.g. email, domain, IMO, ICAO hex, LEI, or the same username+platform) and merge them automatically. Weaker matches shall be offered to the operator as merge suggestions. | done (M2.3: `graph/resolution.py`, ADR-0022; same-avatar suggestions arrive with INV-003) |
| GRAPH-004 | M | M2 | The operator shall be able to manually merge and split entities. Merges keep all statements, can be undone, and are logged. | done (M2.3: merge, split, undo, `graph.merge_log`) |
| GRAPH-005 | M | M2 | Graph view: the UI shall show an interactive graph for a case, with expand-neighbours, filter by schema, filter by source, and a time filter. | done (M2.4: Graph tab on Cytoscape, `GET /api/cases/{id}/graph` with `source`/`since`, `.../graph/facets`) |
| GRAPH-006 | S | M2 | The system shall flag when an entity in one case matches an entity in another case, and show the link. | done (M2.5: strong-match rules across cases, computed on read) |
| GRAPH-007 | M | M2 | From any entity, the UI shall list the adapters that accept that entity type as input ("pivots") and run them in one click. | done (M2.4: `[pivot]` in adapter.toml, `GET /api/entities/{id}/pivots`, Run in the entity panel) |
| GRAPH-008 | S | any | The system shall export and import FtM entity streams (JSON lines) for interop with OpenAleph / OpenSanctions tooling. | planned |

## MV — Media verification

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| MV-001 | M | M1 | **Multi-engine reverse video search.** Given a video file or URL, the system shall extract keyframes, let the operator pick or crop frames, submit each chosen frame to every enabled reverse-image engine, and present one merged result set. | in-progress (M1.11: video workspace, frame pick and crop, every chosen frame on every engine in one job, live per-engine results; M1.9: the merged, ranked result set) |
| MV-002 | M | M1 | Keyframe extraction shall combine scene-change detection with a fixed-interval fallback (default every 2 s, configurable). It shall drop near-duplicate frames by perceptual hash (default Hamming distance ≤ 6), and record each frame's timestamp in the source. | done |
| MV-003 | M | M1 | Supported engines at M1: Google Lens, Yandex Images, TinEye (web UI). Should-have: Baidu, Sogou. Engines are adapters and can be switched on or off independently. (Bing Visual Search was dropped on 2026-10-04 by owner decision: its web UI no longer finds pages containing an image, only a caption and a keyword search; see 11.) | in-progress (Yandex and Google Lens done; TinEye parked, see 09 M1.8) |
| MV-004 | M | M1 | **Result fusion.** Results shall be normalised and grouped by canonical page URL and by perceptual hash of the result image. Each group shall show: engines that found it, frames that matched, earliest known date (e.g. TinEye first-seen, page publish date when parseable), page title, domain, and thumbnail. | done (M1.9: `heimdall.fusion.fuse`, `GET /api/fusion/{job_id}`; thumbnails fetched by `media_thumbs` and served by `GET /api/thumbs`, ADR-0021) |
| MV-005 | M | M1 | Fused results shall be ranked by a documented score (default: `2·engines_count + frames_count + exact_match_bonus`, tunable in config). The UI shall show the score breakdown. | done (M1.9: weights in `HEIMDALL_FUSION__*`, exact-match bonus 2 by default; ranking and ties in 04 §5.5; golden set `tests/unit/fusion_golden.json`) |
| MV-006 | M | M1 | Reverse image search shall also accept a single image (upload, URL, or paste) through the same pipeline. | in-progress (M1.11: an image from the case, an upload, a paste or a link goes through the same search; M1.9: merged results) |
| MV-007 | M | M1 | Metadata extraction: for images and videos, the system shall extract and display all metadata (ExifTool for images, ffprobe and ExifTool for video), highlighting GPS, device, software, and created/modified timestamps. | done |
| MV-008 | M | M1 | Video download: given a URL from a supported platform, the system shall download the best available video using yt-dlp and store it as evidence with the platform metadata (uploader, upload date, title, description). | done |
| MV-009 | S | M1 | Each result group shall offer "capture page" (EVD-003) and "add to graph" actions. | done (M1.11/M1.9: "Capture page" on each fused group and each engine's result, shown once `capture_page` (M1.10) is installed; M2.13: "Add to graph" on each fused group, "In graph" once its pages are entities) |
| MV-010 | S | W1 | Fact-check lookup: the system shall search claim text and image context against the Google Fact Check Tools API (claim search) and show matching published fact checks. | planned |
| MV-011 | S | W1 | Forensic checks for images: Error Level Analysis, noise analysis, clone detection, JPEG quantisation and ghost analysis, shown as overlay images. The result is advisory only. | planned |
| MV-012 | S | M6 | Chronolocation helper: given a location (lat/lon), a date range, and a measured shadow direction or object-to-shadow ratio, the system shall compute candidate times from the sun's position (e.g. a SunCalc-equivalent algorithm) and plot the sun's azimuth on a map. | dropped (moved to GEO-016, milestone MG, 2026-12-18) |
| MV-013 | S | M6 | Geolocation helper: the system shall turn operator-described features (e.g. "church + river + railway within 500 m") into OpenStreetMap Overpass queries over a chosen area, and show candidate locations on the map with Street View / Mapillary links. | dropped (moved to GEO-015, milestone MG, 2026-12-18) |
| MV-014 | S | M2 | Near-duplicate finder: the system shall flag images and frames in a case that are near-duplicates (perceptual hash) of other evidence across all cases. | done |
| MV-015 | C | M6+ | Deepfake / synthetic-media detection using an open-source model, presented as a probability with model name and version. Advisory only. | planned |
| MV-016 | S | M1 | OCR: the system shall extract text from keyframes and images (Tesseract or similar; multilingual including Cyrillic and Arabic) and make it searchable. | done (extraction in M1.3; searchable since M2.9) |
| MV-017 | S | W1 | **Content Credentials.** For images and video, the system shall read C2PA Content Credentials (manifest, signer, claimed actions, validation status), save them as derived evidence and show them beside the metadata. A missing manifest is shown as proving nothing. | planned |
| MV-018 | S | W1 | **Verified-time timeline.** For each media item in a case, the system shall gather every time claim (EXIF times, platform upload date, first seen from fusion, capture time, sun window, imagery dates), each with its evidence and a trust level, and show them on one timeline sorted by best estimate. | planned |
| MV-019 | C | W1 | **Incident view.** Several images and videos of one event may be grouped (an FtM `Event`) and shown with each confirmed geolocation and verified time on one map and one timeline. Video time alignment is out of scope. | planned |

## TI — Threat intel / cyber

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| TI-001 | M | M4/W2 | **Infrastructure pivot.** Given a domain, the system shall gather: DNS records, RDAP/WHOIS, certificate-transparency entries (crt.sh), subdomains from CT, passive-DNS history (configured providers), resolved IPs, and IP enrichment (ASN, geolocation, hosting provider). The results are merged into the graph. | in-progress (DNS records with resolved IPs: `ti_dns`; RDAP: `ti_rdap`; CT entries and subdomains from crt.sh as `HdDomain`/`HdCertificate`/`HdUsesCertificate`: `ti_crtsh`. Open: passive DNS, IP enrichment) |
| TI-002 | M | W2 | Given an IP address, the system shall gather reverse DNS, ASN/owner, passive-DNS domains (if a provider is configured), and optional Shodan/Censys host data (only if an API key is configured). | planned |
| TI-003 | M | W2 | Given an email address, the system shall query configured breach sources (Have I Been Pwned if a key is configured) and list breaches as entities linked to the email. | planned |
| TI-004 | S | W2 | Dark web search: the system shall query Ahmia (and other configured onion search engines) over Tor and return results with onion URLs. It shall optionally capture pages through the Tor browser profile (EVD-003). | planned |
| TI-005 | S | W2 | urlscan.io lookup for domains/URLs (public search API), merged into the graph. | planned |
| TI-006 | S | W3 | Monitors: new CT certificates matching a keyword or domain pattern, and DNS changes for watched domains (CORE-008). | planned |
| TI-007 | C | M4 | Reuse SpiderFoot modules where convenient, by vendoring them behind the adapter contract, without depending on the upstream release cadence ([ADR-0008](adr/0008-external-osint-tools-behind-adapters.md)). | planned |

## INV — Investigations

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| INV-001 | M | M3 | **Username enumeration.** Given a username, the system shall run Maigret (primary) and Sherlock (secondary), merge their hits by platform, and create `UserAccount` entities with profile URL, plus extracted fields (name, location, links, avatar) where Maigret parses them. | done (M3: `inv_username`; links become `HdWebResult`s joined by `HdProfileLink`; the avatar URL is in the result until INV-003 captures it) |
| INV-002 | M | M3 | Username enumeration shall support Maigret's recursive mode (follow newly discovered usernames/IDs) with a configurable depth (default 1, max 3). | done (M3: `inv_username` runs the hops itself, capped at `max_identifiers` searches per run) |
| INV-003 | S | W2 | Avatars found by username enumeration shall be captured as evidence and perceptually hashed, so that accounts sharing an avatar are linked. | planned |
| INV-004 | S | W2 | Email pivot: check which services an email is registered on using open-source tools (e.g. holehe), plus Gravatar lookup. | planned |
| INV-005 | M | W2 | **Company lookup.** Given a company name or number, the system shall query UK Companies House and GLEIF, plus OpenCorporates if a key is configured. It merges companies, officers, addresses and ownership into the graph as FtM `Company`, `Person`, `Directorship` and `Ownership` entities. | planned |
| INV-006 | M | W2 | Sanctions and PEP screening: the system shall match people and companies against a locally loaded OpenSanctions dataset (bulk FtM download, refreshed on a schedule) and show matches with scores. | planned |
| INV-007 | S | W2 | Social profile capture: given a profile URL, the system shall capture it through the browser worker (EVD-003) and extract visible profile fields into the graph, using the per-platform extractors that are available. | planned |
| INV-008 | C | M6+ | Face comparison (1:1): given two or more operator-supplied face images, the system shall compute face embeddings locally (e.g. InsightFace) and report similarity. There is no index of scraped faces and no 1:N search against the web. | planned |
| INV-009 | S | W2 | Phone pivot: parse and normalise phone numbers (libphonenumber), and show country, carrier type and format variants for searching. | planned |
| INV-010 | S | W2 | **First-uploader finder.** From fused reverse-search results and platform metadata, the system shall rank copies of a picture or video by earliest verified date and link the earliest posting account (`UserAccount`) to the media, with its evidence. | planned |

## GEO — Geospatial

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| GEO-001 | M | W3 | **Flight collector.** The system shall continuously collect ADS-B positions for operator-defined areas of interest (AOIs) and watched aircraft (ICAO hex, registration, callsign) from adsb.lol (primary), with airplanes.live and adsb.fi as fallbacks, within each source's rate limit. Positions are stored as a time series. | planned |
| GEO-002 | M | W3 | **Ship collector.** The system shall keep a persistent aisstream.io WebSocket subscription for AOIs and watched vessels (MMSI, up to 200), store positions and static vessel data, and reconnect automatically with backoff. | planned |
| GEO-003 | M | MG/W3 | Unified map: the UI shall show aircraft and vessel tracks, conflict events, entities with coordinates, and evidence with GPS on one map with a time slider (MapLibre GL). | partial (MG.4, 2026-12-18: the map with a local basemap and cached imagery. MG.8a, 2026-12-18: the case Map tab shows confirmed geolocations and the GPS position files carry in their metadata; tracks, events and the time slider come with W3.5) |
| GEO-004 | M | W1 | Satellite imagery: for an AOI and date range, the system shall search the Copernicus Data Space STAC catalogue for Sentinel-2 (optical) and Sentinel-1 (radar) scenes, filter by cloud cover, and render chosen scenes through Sentinel Hub (Copernicus quota). | planned |
| GEO-005 | S | W1 | Before/after compare: a swipe/split view of two satellite scenes of the same AOI. Saved comparisons are stored as evidence. | planned |
| GEO-006 | S | W3 | Conflict events: GDELT events (and ACLED, if the operator's account allows API access) for an AOI and date range, shown as a map layer and listable as entities. | planned |
| GEO-007 | S | W3 | AOI alerts: alert when a watched aircraft or vessel enters or leaves an AOI, when AIS goes dark for longer than a threshold, or when an untracked aircraft loiters in an AOI. | planned |
| GEO-008 | S | W3 | Historical flight lookups through OpenSky (registered account; 30-day track window) when the system's own collected data has no coverage. | planned |
| GEO-009 | C | M6+ | Commercial high-resolution imagery ordering (e.g. SkyFi), as a manual, operator-confirmed action only. | planned |
| GEO-010 | M | MG | **Geolocation investigation.** For an image, keyframe or video in a case, the operator shall be able to open a geolocation investigation that keeps clues (marked on the picture), candidate locations (on a map), and a trail of every step, tool call and decision ([13](13-geolocation.md), [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md)). | done (MG.2, 2026-12-18: schema and API. MG.8a, 2026-12-18: the Geolocate workspace) |
| GEO-011 | M | MG | **Agent in the loop.** A vision-capable model shall propose clues (type, value, image region, skill, confidence), the constraints they imply, candidate locations and tool calls, in rounds. By default (autopilot) it runs on its own within a per-investigation budget (rounds, tool calls, tokens) until it has a ranked shortlist for the operator to verify; step mode waits for the operator after each round. The operator can accept, reject or add clues and send feedback to the next round at any time. | partial (MG.7a: the agent runtime in `heimdall/jobs/agent.py` runs rounds as jobs of the agent adapter, autopilot and step modes, the three budgets, pause, resume and cancel, driven by the scripted `demo_geolocate`; the vision agent `ai_geolocate` with its prompts is MG.7b) |
| GEO-012 | M | MG | **Candidates and confirmation.** Constraints shall be combined by deterministic code that eliminates candidates (recording which constraint did) and ranks the rest with a shown score breakdown. The operator confirms or rejects candidates; a confirmed location enters the graph as an `HdGeolocation` with a hashed verification bundle (subject crop, reference image, side-by-side, trail). | in-progress (MG.2: confirm and reject, `HdGeolocation` in the graph; MG.6, 2026-12-18: the solver, with eliminations that name their constraint and a score breakdown; the verification bundle comes with MG.8b; R12, 2026-12-18: the solver ported to Rust as `heimdall-solver`, matching the Python output) |
| GEO-013 | M | MG | **Geolocation skills.** How to read each family of clues shall live in versioned skill packages (Agent Skills `SKILL.md` layout plus `skill.toml` and reference tables), selected by triage and loaded on demand; every clue records the skill and version it came from; skills are linted. | partial (MG.3: registry, triage selection, progressive loading, lint and version lock in `heimdall.geoint.registry`, `heimdall geoint skills lint`; the seed skills live in the operator's private skill pack, mounted at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`. Recording `skill@version` on clues lands with MG.7b) |
| GEO-014 | M | MG | Agent tool calls shall be jobs of adapters through the egress route. Tools that send case media to a third party need the operator's approval once per investigation, which the operator can withdraw; the auto-run set is configurable. | partial (MG.7a: tool calls are jobs linked to the investigation, only installed tools in the tool list are offered, `HEIMDALL_GEOINT__AUTO_TOOLS` sets the auto-run set, outside tools wait for one approval per investigation that can be withdrawn; exercised by the scripted agent until `ai_geolocate` lands in MG.7b) |
| GEO-015 | S | MG | OSM feature search: operator-described or agent-proposed features (e.g. "church + river + railway within 500 m") become Overpass queries over the candidate space, with hits on the map; place names are geocoded (Nominatim). Replaces MV-013. | partial (MG.5a, 2026-12-18: `geo_overpass` and `geo_nominatim` adapters, runnable through the jobs API; hits on the map come with MG.8b) |
| GEO-016 | S | MG | Sun position: from a location and time window, or a measured shadow bearing, compute sun azimuth and elevation and candidate times or places; drawn on the map; usable by the agent. Replaces MV-012. | partial (MG.5b `geo_suncalc` computes it and returns the map GeoJSON; drawing it in the workspace and offering it to the agent come with MG.8b and MG.7b) |
| GEO-017 | S | MG | Street-level imagery near a candidate (Mapillary, key-gated) for side-by-side comparison, captured as evidence. | planned |
| GEO-018 | S | M6+ | A local learned location prior (GeoCLIP-family model) shown as a heatmap and used by the solver with a low weight. | planned (deferred out of MG on 2026-12-18, [ADR-0032](adr/0032-overhaul-plan-leads-challenge-deferred-prior.md): the agent's own first guesses serve as the prior; returns when the geolocation eval shows they are too weak) |
| GEO-019 | S | MG | Video geolocation: one investigation over a video's keyframes, with clues per frame and audio clues from the transcript. | planned |
| GEO-020 | S | MG | Visual matching of the subject against street-level or satellite references with a local feature matcher, as a supporting clue; for the top candidates the agent fetches reference views at several headings and keeps the best match. Should since 2026-12-18 (ADR-0032); the geolocation eval decides any promotion to must. | planned |
| GEO-021 | S | MG | Geolocation eval: images with known locations; share within 1/25/200/750/2,500 km, country accuracy, rounds, tokens, cost per solved image and an optional judged reasoning-chain score, as a gate for prompt, skill and model changes. The harness is in this repository; the real corpus lives outside it, in the operator's private skills repository, and only a small openly licensed smoke corpus is committed. | planned |
| GEO-022 | S | MG | Street view browsing: the agent and the operator view street-level panoramas at a chosen position, heading and pitch (and walk along a road near a candidate) in the warm browser sessions, from Google Maps Street View and other web viewers; each view is captured as evidence with source, panorama id and capture date. (MG.5d: `geo_streetview` with Google Maps Street View; other viewers are added as sections of its selector file.) | done (fixture-tested; live check by the operator pending) |
| GEO-023 | M | MG | **Open-web leads.** Once outside tools are allowed for an investigation, the agent shall search the open web for readable text (names, phrases, shop signs) through a `web_search` adapter and run reverse image search on the subject or its crops; place names found in fused result pages and web results are geocoded and added as candidates marked as leads, with the page as evidence. | partial (`web_search` adapter: MG.5e; the agent's use of it and the leads: MG.7c) |
| GEO-024 | S | MG | **Challenge pass.** Before the shortlist is shown, a separate model call shall get the top candidate and the accepted clues and list what contradicts it; its reply is a trail step, adjusts the score, can demote the candidate, and is kept for the verification bundle. It uses the case's provider and counts against the budget. | planned |
| GEO-025 | S | W1 | **Chronolocation run.** For a confirmed location, the system shall estimate a time window from the sun window of shadows, historical weather, the earliest copy from fused reverse search and dated imagery, each bound citing its evidence, and store it as a `time_range` finding with the geolocation. | planned |
| GEO-026 | S | W1 | **Event mode.** The operator shall be able to open a geolocation investigation on a text description or post with no picture; the agent extracts place and time hints, searches the web, geocodes, and uses the same solver, trail and shortlist, with every candidate citing its source pages. | planned |
| GEO-027 | S | W1 | **Overhead similarity.** For an area and a year, the system shall find places that look like a picked patch from above, and places that changed between years, from public satellite embeddings read by range request (no account, no training), shown as a heat layer with top matches and the required attribution. | planned |
| GEO-028 | S | MG | **Terrain and skyline.** For a viewpoint (point, heading, field of view) the system shall render the skyline from elevation tiles as an image and a profile, and optionally score a traced skyline against candidate viewpoints, to test `viewpoint` constraints. | done (MG.12b, 2026-12-18: `geo_terrain`) |

## AI — LLM assistance

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| AI-001 | M | M2 | Entity extraction: the system shall extract FtM entities and relationships from text (notes, captured pages, OCR, transcripts) using an LLM. Extracted items are *proposals* that the operator accepts, edits or rejects before they enter the graph. | done |
| AI-002 | M | M2 | Every AI-generated statement or summary shall cite the evidence item(s) and passages it came from. The UI shall mark AI-generated content visibly, and store the model ID and prompt version. | done (extraction in M2.7; summaries and suggestions cite the statements and notes they rest on in M2.10, [ADR-0026](adr/0026-case-summaries-and-suggestions-read-the-case-through-the-run-context.md)) |
| AI-003 | S | M2 | Case summary: the system shall generate a summary of a case's current findings, with citations, on demand. | done (M2.10, `ai_summary`) |
| AI-004 | S | M2 | Pivot suggestions: given the graph, the system shall suggest next investigative steps as adapter runs the operator can launch with one click. | done (M2.10, `ai_suggest`) |
| AI-005 | S | M2 | Speech-to-text: the system shall transcribe audio and video evidence locally (Whisper-family model) with timestamps, so transcripts are searchable and usable for extraction. | done (transcription with timestamps in M2.8, `media_transcribe`; searchable since M2.9) |
| AI-006 | M | M2 | LLM provider abstraction: the default is the Anthropic Claude API, with an option for a local model (Ollama), selectable per case for sensitive material ([ADR-0010](adr/0010-llm-provider-abstraction.md)). | done (R10, 2026-12-18: ported to Rust as `heimdall-ai`) |
| AI-007 | S | M2 | AI evaluation set: a fixed set of documents with expected entities, used to measure extraction precision and recall when prompts or models change (see [08-test-plan.md](08-test-plan.md)). | done (corpus, scoring and gate in M2.11, `heimdall ai-eval`; the first baseline is stored by the first run against the real model) |
| AI-008 | M | MG | Vision input: the LLM provider layer shall accept images (Claude image blocks; a configured Ollama vision model under `local_only`), re-encoded from pixels so no metadata is sent, under the case's LLM policy. | done (MG.1: `heimdall.ai.images`, image parts on `RenderedPrompt`, Claude image blocks, `HEIMDALL_AI__OLLAMA_VISION_MODEL`, `ctx.llm.structured(prompt, schema, images)`) |
| AI-009 | S | W2 | **Investigation agent.** For a goal the operator states (e.g. who runs an account), an agent shall propose a plan of adapter runs and recipes that the operator approves once, run it within a budget on the geolocation runtime's rounds and tool jobs, and return findings as graph proposals citing evidence. Nothing runs before the plan is approved. | planned |
| AI-010 | S | W2 | **Translation.** OCR text, transcripts, captured page text and extracted fields shall be translatable into the operator's language through the case's LLM policy, saved as derived text evidence beside the original so search finds both. | planned |
| AI-011 | S | MG | **Spend ledger and caps.** The system shall record input, output and image tokens per run for every AI adapter where `ctx.llm` calls a provider, enforce caps per case and per day (refusing before the provider is called once a cap would be crossed, across worker restarts), and show used against cap; the investigation budget reads the same ledger. | done (MG.13: `heimdall.ai.ledger`, `core.ai_usage`, caps in tokens or US dollars with a price table, entered in Settings or `HEIMDALL_AI__CAP_*`; used against cap in Settings and on the case's Summary card. The agent runtime counts an investigation's tokens from the ledger rows of its round and tool jobs; R10, 2026-12-18: the ledger, caps and their routes ported to Rust as `heimdall-ai`) |

## UI — User interface

| ID | Pri | MS | Requirement | Status |
|----|-----|----|-------------|--------|
| UI-001 | M | M0 | Single-page web app with: case list, case workspace (tabs: Overview, Graph, Map, Evidence, Jobs, Notes), adapter health page, settings. | done |
| UI-002 | M | M0 | A job panel showing live progress per adapter run, partial results as they arrive, and errors with retry. | done |
| UI-003 | M | M1 | **Human handoff for browser challenges.** When a browser adapter hits a CAPTCHA or login wall, the UI shall show a live view of that browser session (noVNC or a CDP screencast) so the operator can solve it, after which the job resumes. | done |
| UI-004 | S | any | A keyboard-driven command palette (search entities, run adapters, jump to case). | planned |
| UI-005 | S | M0 | Dark and light themes. Usable at a laptop width of 1280 px or more. | done |
| UI-006 | M | MG | Geolocate workspace: media pane with clue boxes, map pane with candidates and the candidate space, trail pane with rounds, tool-call approvals and feedback; mode switch and budget ([13 §11](13-geolocation.md#11-ui-the-geolocate-workspace-ui-006)). | partial (MG.8a, 2026-12-18: the three-pane workspace worked by hand, with mode and budget shown read-only; running the agent, tool-call approval and the verification bundle come with MG.8b) |

## NFR — Non-functional

| ID | Pri | Requirement | Status |
|----|-----|-------------|--------|
| NFR-001 | M | **Deployment:** the whole system runs with `docker compose up` on one machine (Linux or macOS host, ≥16 GB RAM recommended). | done |
| NFR-002 | M | **Single operator:** one local user account with password + TOTP. No multi-tenancy. All services bind to localhost or a private overlay network (e.g. Tailscale) only. | done |
| NFR-003 | M | **Isolation of failures:** a crash or hang in one adapter run shall not affect other runs. Each run has a timeout (default 120 s for API adapters, 300 s for browser adapters). | done |
| NFR-004 | M | **Performance:** a reverse image search of one image across the M1 engines (3 since Bing was dropped) shall return first results in ≤ 30 s and finish in ≤ 3 min under normal conditions. Keyframe extraction for a 5-minute 1080p video shall finish in ≤ 60 s. | in-progress (keyframes: 16 s for 5 min 1080p in the image, 2026-10-04; reverse search timing not measured yet: needs a live run over the engines' route) |
| NFR-005 | M | **Rate-limit compliance:** every adapter shall enforce its source's documented rate limit centrally (token bucket). It shall never exceed it, even when several jobs run in parallel. | done |
| NFR-006 | M | **Observability:** structured JSON logs with job/run IDs; a health endpoint per service; per-adapter success and latency metrics. | done |
| NFR-007 | M | **Backups:** a documented backup of the database and evidence store, whose restore is verified by re-hashing evidence ([10-runbook.md](10-runbook.md)). | done |
| NFR-008 | M | **Secrets:** API keys and credentials live only in environment/secret files that are excluded from git, except the Anthropic key, which can also be entered in Settings: write-only, encrypted at rest under a master key from the environment ([ADR-0028](adr/0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)). They are never logged and never sent to the LLM. | done |
| NFR-009 | M | **Egress control:** all outbound traffic from adapters goes through a configurable egress route (direct, VPN, SOCKS proxy, Tor), chosen per adapter ([06-security-opsec.md](06-security-opsec.md)). | done |
| NFR-010 | S | **Storage growth:** a position time-series retention policy (default: raw points 90 days, downsampled data kept indefinitely), configurable. | planned |
| NFR-011 | M | **Maintainability:** each adapter is self-contained (code, config, selectors, fixtures, tests) in its own directory. Adding an adapter requires no change to core code beyond registration. | done |
| NFR-012 | M | **Reproducibility:** every adapter run records the adapter version, the underlying tool version (e.g. maigret 0.6.6), and the config hash. | done |
