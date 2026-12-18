# 13 — Geolocation workbench (agent in the loop)

Version 0.1 · 2026-12-18 · **Accepted by the owner on 2026-12-18; MG runs before the rest of M3–M6.** Decision record: [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md). Requirements: `GEO-010`…`GEO-021`, `AI-008`, `UI-006` in [01](01-requirements.md). Work packages: milestone **MG** in [09](09-roadmap.md#mg--geolocation-workbench).

Read this before any work on geolocating media, the geolocation agent, geolocation skills, or the map.

## 1. What it is

The operator picks an image, a keyframe or a whole video in a case and opens a **geolocation investigation** on it. A vision-capable model works through it the way a human geolocator does: it reads the picture for clues (script, road markings, bollards, poles, plates, vegetation, terrain, architecture, sun and shadows), turns each clue into a constraint on where the picture can be, calls tools to narrow the space (OCR on a crop, a feature search in OpenStreetMap, a sun-position check, a reverse image search on a crop, street-level imagery near a candidate), and proposes ranked candidate locations on a map.

The operator stays in charge at every step. They see each clue on the picture and each candidate on the map, with the reasoning and the evidence behind it. They accept or reject clues, add their own, steer the agent with a sentence ("left-hand traffic, ignore Europe"), approve tool calls that leave a trace, and confirm or reject candidates. Only a location the operator confirms enters the case graph, as a statement with full provenance and a hashed verification bundle.

The agent's knowledge of *how to read clues* comes from **geolocation skills**: versioned packages of instructions and reference tables, in the Agent Skills `SKILL.md` format (§5). A separate study is cataloguing professional geolocation techniques; its output becomes the first skills without code changes.

## 2. Principles

1. **The model proposes, the operator decides.** Same rule as AI-001. No clue, candidate or location becomes case record without the operator.
2. **Clues become constraints, constraints are combined by code.** The model says *what it sees* and *what that implies* ("yellow centre line → country in {US, CA, …}"). Deterministic code intersects those constraints into a candidate space. This keeps elimination explainable and testable, and stops the model from inventing a confident pin out of nothing.
3. **Every step leaves a trail.** Each observation, constraint, tool call, candidate and operator decision is a row in the investigation's trail with its model, prompt and skill versions, run IDs and evidence hashes (G3).
4. **Tools are adapters.** The agent never reaches the network itself. Each tool call becomes an ordinary job of an ordinary adapter, through `core.egress`, with rate limits and captured evidence (hard rules in `CLAUDE.md`).
5. **Bounded.** Each investigation has a budget (rounds, tool calls, model tokens). Autopilot stops at the budget or when it has nothing left to try, never runs forever.
6. **Private by default.** The case's LLM policy applies to images too. Under `local_only` the images go only to the local vision model. Images sent to any model are re-encoded without metadata (§9).

## 3. Concepts

| Term | Meaning |
|------|---------|
| **Investigation** | One geolocation effort on one subject: an image evidence item, a keyframe, or a video (with its keyframes). Has a status, a mode, a budget and a trail. |
| **Subject** | The media being located. A video investigation has several frames as sub-subjects; clues carry the frame they came from. |
| **Clue** | One observation in the picture: a type (§5.3), a structured value, the region of the image it's in (normalised bbox), the frame, the skill that read it, a confidence, and the constraints it implies. Origin `ai` or `operator`; status `proposed`, `accepted`, `rejected`. |
| **Constraint** | What a clue implies about location, in a closed vocabulary code can combine (§5.4): country in/not in a set, inside/outside a geometry, near an OSM feature, biome, latitude band, driving side, sun azimuth at a time. |
| **Candidate** | A proposed location: a point with an uncertainty radius, or a polygon. Has a rank, a confidence, the clues that support and contradict it, and a status: `proposed`, `confirmed`, `rejected`, `eliminated` (ruled out by a constraint). |
| **Round** | One pass of the agent: read the state, observe, propose constraints, candidates and tool calls. One round is one `ai_geolocate` adapter run (§4). |
| **Tool call** | A request from the agent to run an adapter with given input. Becomes a job. Some run without asking; the rest wait for the operator (§6). |
| **Skill** | A versioned package that teaches the agent to read one family of clues (§5). |
| **Verification bundle** | On confirm: the subject crop, the matching reference (street-level photo, satellite tile, OSM extract), a side-by-side image and the investigation's trail as JSON, each captured and hashed. |

## 4. The loop

```
 operator opens investigation ──► round 1: triage
                                     │  (scene tags, skills to load, first look)
                                     ▼
              ┌─────────────── round n: observe / constrain / hypothesise ◄───────────────┐
              │                      │                                                    │
              │        proposes clues, constraints, candidates, tool calls                │
              │                      ▼                                                    │
              │     constraint solver (code): intersect → candidate space,                │
              │     eliminate candidates outside it, rank the rest                        │
              │                      ▼                                                    │
              │     tool calls: local → jobs; outside → jobs once allowed per investigation│
              │                      ▼                                                    │
              │     operator (any time): accept/reject clue, add clue, feedback,          │
              │     approve/deny tool call, confirm/reject candidate                      │
              │                      ▼                                                    │
              └── step mode: wait for "Next round"   │   autopilot: next round when ──────┘
                                                        tool jobs finish, until budget,
                                                        confirmation, or nothing to try
```

- **One round is one adapter run.** `ai_geolocate` (kind `ai`, queue `ai`) reads the investigation through the run context (`ctx.read_geoint`, the way M2.10 added `ctx.read_case`), calls the model through `ctx.llm` with images (AI-008), and writes its proposals through `ctx.geoint` (the way `ctx.emit_entity` writes the graph). Rounds get SSE progress, retries, timeouts, audit and cancellation from the job runner for free.
- **Round 1 is triage.** The model sees the whole picture (or a contact sheet of keyframes) and returns scene tags (`urban`, `rural road`, `coast`, `interior`, `signage visible`, …), a first coarse guess, and which skills to load. Skill descriptions are always in the prompt; a skill's body and reference tables load only when triage or a later round picks it (progressive disclosure, as in Agent Skills).
- **Later rounds** get the current state: accepted and proposed clues, operator feedback, the solver's current candidate space, tool results since the last round (as text summaries plus any images the tool returned), and the loaded skills. They return a structured reply (schema in `heimdall/geoint/schema.py`): new clues with constraints, revised candidates, tool calls with a reason each, and a `done` flag with why.
- **The solver is code** (`heimdall/geoint/solver.py`). It intersects country sets and geometries from accepted constraints (and, with a lower weight, proposed ones), marks candidates outside as `eliminated` with the constraint that ruled them out, and ranks the rest by a documented score (supporting minus contradicting clue confidence, plus the model's own confidence and the learned prior where there is one). The score breakdown is shown, as for fusion (MV-005).
- **Modes.** *Autopilot* (default; owner decision 2026-12-18: "run on its own to a shortlist then verify"): the next round starts when the round's tool jobs finish, until the budget runs out or the agent says it has a shortlist or nothing left to try. The investigation then waits with a ranked shortlist, and the operator's work is verifying: confirming or rejecting candidates, and correcting clues. Until the operator allows outside tools for the investigation (§6), the agent works with local tools only. *Step*: after each round the investigation waits for the operator, for close steering. The operator can switch modes, pause and resume at any time, and feedback sent during autopilot reaches the next round.
- **Budget** (per investigation, defaults in `HEIMDALL_GEOINT__*`): max rounds (8), max tool calls (30), max model input tokens (e.g. 400k on the hosted model). The budget used shows in the header.

### 4.1 The agent runtime (MG.7a)

The runtime (`heimdall/jobs/agent.py`, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)) is the code that makes an investigation run on its own. It holds no prompt and calls no model: it starts rounds, turns what a round asks for into jobs, hands the results to the next round, and stops when it should.

- **Rounds and tool calls are ordinary jobs.** A round is a job of the agent adapter (`HEIMDALL_GEOINT__AGENT_ADAPTER`, default `ai_geolocate`; recipe `geolocate_round`, input `{investigation_id, round}`). A tool call is a job of the tool's adapter (recipe `geolocate_tool`) with the input the agent gave. Both carry `job.investigation_id`, and get progress, retries, timeouts, evidence, audit and cancellation from the job runner like any job.
- **How a round ends.** The round asks `ctx.geoint.tools(id)` what it may call: the installed adapters that are switched on and in the tool list of §6, each with its input schema and whether it runs without asking, plus what is left of the budget. A tool that isn't installed is never offered. It ends with `ctx.geoint.finish_round(id, tool_calls=[{tool, input, reason}], done=None | "why")`. Nothing starts inside the round: when its job has succeeded, the runtime checks each call (in the tool list, installed and on, input valid for the adapter, the gate of §6, the budget) and starts one job per call. A call that fails a check doesn't run; it gets a `refused` result with the reason, which the next round reads like any other result. The same tool on the same input twice in one round runs once, and a round may ask for at most 20 calls.
- **Results.** When a call's job ends, the runtime writes a `tool_result` step: status (`succeeded`, `failed`, `cancelled`, `refused`), the error or reason, the run's summary, its results (at most 20, each cut to 4,000 characters) and the evidence it captured (at most 30 items: hash, type, size). The next round reads them with `tool_results(state.steps, round=n - 1)` and opens evidence with `ctx.read_evidence`. A failed tool job is a `failed` result, not a failed round.
- **What happens next.** When every call of the round has its result: on autopilot the next round is queued; in step mode, or after "Next round", the investigation waits. It also waits when the round said it was done, when a budget is used up, when calls are held for the outside-tool approval, when the operator paused, and when a round's own job failed. `investigation.agent.wait` says which (`step`, `done`, `budget.rounds`, `budget.tool_calls`, `budget.input_tokens`, `outside_tools`, `paused`, `round_failed`) and a `runtime` step records it in the trail.
- **Budget.** Rounds and input tokens are checked before each round, tool calls before each call. The runtime counts rounds and tool calls itself, as it starts them; a round reports only the tokens it spent (`ctx.geoint.update(used=...)`). With the tool-call budget used up, the remaining calls of the round are refused and the investigation waits after the ones already running. Raising the budget (PATCH) and pressing Resume carries on.
- **Operator controls** (API in 07 §2): *Run* (in the investigation's mode), *Next round* (exactly one more round, then wait), *Pause* (start nothing new; jobs in flight finish and keep their results), *Resume*, *Cancel* (jobs in flight are cancelled within 10 seconds, calls that hadn't started are dropped, the investigation is `open` again), *Allow* and *Withdraw* outside tools (§6). Each is audited and is an `operator` step. Closing the investigation or confirming a candidate stops the agent the same way as Cancel.
- **Safe to repeat.** Every move is one transaction under the investigation's row lock that reads the state fresh. The worker that ends a job of the investigation moves it along, the API does on operator actions, and the `ai` worker sweeps running investigations at start-up and once a minute for anything a crash left behind. Two tool jobs finishing together, a retried round, or a repeated call change nothing: no round is queued twice and no result is written twice.
- **Skills** reach the agent through the run context: `ctx.skills` (`ai` adapters only) gives the catalogue, the selection for a scene, a skill's body and its reference files, read-only (§5.1, Registry).
- **`demo_geolocate`** is a scripted agent with the same contract: it plays rounds from a script (its `script` config, or a built-in two-round one) and calls no model. Tests drive the runtime with it, and with `HEIMDALL_GEOINT__AGENT_ADAPTER=demo_geolocate` the workspace can be driven end to end without a model.

## 5. Skills

### 5.1 Package format

A skill is a directory `<skill-id>/` inside a skill pack, in the Agent Skills layout so material written for Claude skills drops in. Heimdall's repository ships no skills: the operator keeps the pack in a separate private repository and mounts it into the AI worker at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR` (ADR-0029). `backend/heimdall/geoint/skills/` is still read for packages bundled into a build.

```
road-markings/
├── SKILL.md            # YAML frontmatter + instructions (required)
├── skill.toml          # Heimdall metadata (required)
├── references/         # lookup tables and notes, loaded on demand
│   ├── centre-lines.md
│   └── countries.json  # machine-readable mapping, e.g. marking style → ISO 3166-1 alpha-2 set
└── examples/           # optional: images with known locations, used by the eval (§10)
```

Techniques that only hold for game imagery (Street View coverage and camera quirks) are tagged `scene_tags = ["streetview_meta"]`; the agent uses them only when triage says the subject is a Street View capture and otherwise down-weights them.

`SKILL.md` frontmatter: `name` (= skill id, kebab-case), `description` (one or two sentences on *when* to use it; this is what triage sees). The body says how to find the clue in a picture, how to read it, what it implies, common confusions and when not to trust it. It refers to files in `references/` by relative path; the agent asks for them by name.

`skill.toml`:

```toml
id = "road-markings"
version = "1.0.0"                 # semver; any change to SKILL.md or references bumps it
clue_types = ["road_marking"]     # §5.3; what clues this skill emits
scene_tags = ["road"]             # triage tags that make it relevant; empty = always offered
regions = ["*"]                   # ISO 3166-1 alpha-2 codes or "*"; for region-specific skills
tools = ["media_crop", "geo_overpass"]   # tools the skill's instructions may ask for
references = ["references/centre-lines.md", "references/countries.json"]
```

Skills are data, like prompts: they are versioned in their pack's repository, and an old version is never edited in place (a new version replaces it; the registry keeps the last version only, the trail keeps the version used). Every clue records `skill_id@version`. Each skill directory pins its packages by version and content hash (SHA-256 over `SKILL.md`, `skill.toml` and `references/`; `examples/` don't count) in a `skills.lock.json` at its root, so a change without a version bump fails the lint; after a bump, `heimdall geoint skills lint --extra <pack> --update-lock` records it.

**Registry** (`heimdall/geoint/registry.py`, closed lists in `heimdall/geoint/vocab.py`). It loads the operator's skill pack (and any bundled skills) once per process; a package that fails the lint is skipped and logged, and a bundled skill wins an id clash. With no pack mounted the catalogue is empty and the agent works from the triage prompt alone. Triage gets `render_catalogue()` (one line per skill: `id@version` and description). `select(scene_tags, requested=…, countries=…)` returns what triage asked for, every skill tagged `any` (or untagged), and every skill whose scene tags match, dropping region-specific skills once the candidate countries leave their regions; skills tagged `streetview_meta` come back marked down-weighted unless the scene is a Street View capture. `render_skill(id)` gives a picked skill's body for a round prompt, and `read_reference(id, name)` one of its declared reference files, never anything outside the skill. Adapters don't import the registry; `ai` adapters reach it through the run context as `ctx.skills` (MG.7a): `catalogue()`, `catalogue_text()`, `select(scene_tags, requested=…, countries=…)`, `render(id)` and `reference(id, name)`, read-only, loaded once per worker process. Other adapter kinds get `NotConfigured`.

**Lint** (`heimdall geoint skills lint [--extra DIR] [--update-lock]`, run by the skill pack's own CI). Errors: directory name not kebab-case; frontmatter not exactly `name` (= directory) and `description` (40–1024 characters); `skill.toml` keys not exactly the seven above, `id` not the directory, version not semver; a clue type, scene tag or tool outside the closed lists; a region that isn't an assigned ISO 3166-1 alpha-2 code (or XK); a missing body section (*Find it, Read it, What it implies, Confusions, When not to trust it, Sources*), except for an orchestrator, which emits only `other`; a tool or `references/…` path named in the body but not declared; a declared reference missing, outside `references/` or over 512 KB; a JSON table whose `clue` isn't one of the skill's clue types, without an ISO `checked` date or `sources`, or with a value listed twice or mapped to anything but one non-empty, duplicate-free ISO set (`country_in` or `country_not_in`); text shaped like a key or secret; a skill changed without a version bump or missing from its directory's lock. Warning: a file in `references/` that `skill.toml` doesn't declare.

### 5.2 Where skills come from

- **The operator's private skill pack**: the seed skills and the study they come from (MG.3b) live in the operator's private skills repository, not in Heimdall's. They pass this lint, and the pack's CI runs it against Heimdall's `main`.
- **Operator-written skills** go in the same pack and need no Heimdall release.

### 5.3 Clue types (closed list, extensible by PR)

`script`, `language`, `text` (readable signage, shopfronts, place names), `house_number_address`, `phone_domain_currency` (phone formats, web domains, prices), `driving_side`, `road_marking`, `road_surface`, `bollard`, `utility_pole`, `street_sign`, `traffic_light`, `licence_plate`, `vehicle`, `architecture`, `roof`, `fence_wall`, `vegetation`, `crop_agriculture`, `soil_terrain`, `coastline_water`, `mountain_skyline`, `landmark`, `brand_business`, `infrastructure` (rail, power lines, towers), `sun_shadow`, `weather_season`, `change_over_time` (construction, storefronts, banners; feeds `time_range`), `clothing_people`, `camera_media` (lens, watermark, platform overlay, metadata), `audio` (from the transcript: language, accent, place names), `other`.

### 5.4 Constraint vocabulary

What a clue may imply. The solver understands exactly these:

| Kind | Value | Example |
|------|-------|---------|
| `country_in` | ISO alpha-2 set | Cyrillic + specific letters → {RU, BY, KZ, …} |
| `country_not_in` | ISO alpha-2 set | right-hand traffic → not {GB, JP, AU, …} |
| `within` | GeoJSON geometry | a readable town name, geocoded |
| `not_within` | GeoJSON geometry | operator: "not the Gulf states" |
| `lat_band` | `[min, max]` degrees | sun elevation at noon, vegetation |
| `biome` | WWF ecoregion biome code(s) | temperate broadleaf forest |
| `near_feature` | OSM tag filter + distance + optional co-occurrence | "church within 200 m of a river and a rail line" → an Overpass query (GEO-015) |
| `sun` | azimuth/elevation + time window | shadow bearing → sun azimuth → candidate places at a time, or times at a place (GEO-016) |
| `driving_side` | `left` / `right` | shorthand for a `country_in` set kept in a reference table |
| `time_range` | earliest / latest datetime | a banner for a dated event, a building under construction, imagery history; narrows `sun` and imagery searches |
| `viewpoint` | point + heading ± tolerance, optional field of view | a skyline or terrain match, a camera heading derived from the sun |

Country sets and biomes resolve to geometries from bundled open datasets (Natural Earth admin-0, an ecoregions layer), so the solver runs offline.

## 6. Tools the agent can call

Every tool is an adapter (existing or new). Tool calls become jobs with the investigation as parent; their outputs are case evidence.

| Tool | Adapter | New? | Runs without asking | Notes |
|------|---------|------|---------------------|-------|
| Crop / zoom a region | `media_crop` | exists | yes | Crops are derived evidence; the agent then sees the crop at full resolution. |
| OCR a region | `media_ocr` | exists | yes | On the crop. |
| Metadata | `media_metadata` | exists | yes | Already run at ingest; EXIF GPS becomes an operator-visible clue, never silently trusted. |
| Keyframes | `media_keyframes` | exists | yes | Video subjects. |
| Transcript | `media_transcribe` | exists | yes | Language and spoken place names as `audio` clues. |
| OSM feature search | `geo_overpass` | **new** (GEO-015) | yes, within the area limit | Overpass QL built from a `near_feature` constraint over the current candidate space; capped area and result count. |
| Geocode a place name | `geo_nominatim` | **new** (GEO-015) | yes | 1 req/s. Used for readable text. |
| Sun position | `geo_suncalc` | **new** (GEO-016) | yes | Local computation, no network. Absorbs MV-012. |
| Learned location prior | `geo_prior` | **new** (GEO-018) | yes | Local model (GeoCLIP-family) → top-k locations as a heatmap. No network. |
| Street-level imagery near a point | `geo_streetlevel` | **new** (GEO-017) | yes | Mapillary (key-gated) by point; sends coordinates, no case media; images captured as evidence for side-by-side comparison. |
| Browse street view at a position | `geo_streetview` | **new** (GEO-022) | yes | A browser adapter on the warm, leased profiles (`ctx.browser`). The agent gives a position, heading, pitch and zoom (or a "walk": steps along the road with a heading sweep near a candidate); the adapter builds the viewer URL itself and screenshots the view, so navigation is deterministic and rounds and image tokens stay bounded. Sources by selector file: Google Maps Street View first, then Yandex Panoramas, Apple Look Around where reachable on the web, Baidu, Kakao and Naver road views, Mapy.cz, KartaView. Each view is evidence with source, panorama id, capture date, position and heading; older capture dates feed `change_over_time`. Challenges and login walls go to the operator through the live view (UI-003), and in verification the operator can take over the same session. Sends coordinates, no case media. |
| Reverse image search on a crop | `revimg_*` | exists | **ask** | Sends the crop to third parties; uses browser profiles. |
| Satellite / basemap tile at a point | `geo_tiles` | **new** (MG.4) | yes | Through the tile service (§8); captured when used in a comparison. |
| Terrain and skyline | `geo_terrain` | **new** (could) | yes | DEM-based contours and a rendered skyline from a viewpoint, to test `viewpoint` constraints. |
| Overhead imagery history | `geo_satellite_history` | **new** (later, with M5) | yes | Dated overhead imagery at a point (Sentinel-2 via M5's `geo_cdse`; other archives as sources allow), for `time_range` and `change_over_time`. `geo_tiles` serves only the current basemap. |
| Web search for a term | `web_search` | **new** (later) | **ask** | Searches a readable name or phrase through the search-engine browser adapters; sends the term to a third party. |
| Visual match against references | `geo_match` | **new** (GEO-020, could) | yes | Local feature matching between the subject and street-level or satellite references. |

The "runs without asking" set is a config list (`HEIMDALL_GEOINT__AUTO_TOOLS`); anything sending case media to a third party is outside it by default. **Outside tools are approved once per investigation** (owner decision 2026-12-18): the first time the agent asks for one, the investigation waits for the operator to allow outside tools for this investigation, listing which tools and what they send. Once allowed, the agent calls them freely for the rest of that investigation, each call still a job with its evidence and the noisy badge. The approval is an `operator` step in the trail and is recorded on the investigation (`agent.outside_tools_allowed_at`); the operator can withdraw it at any time, and a new investigation asks again. Until it is given, only local tools run. The case's noisy-actions switch applies as it does elsewhere: with it off, outside tools aren't offered at all.

How the runtime applies it (MG.7a). A tool is *outside* when it isn't matched by `HEIMDALL_GEOINT__AUTO_TOOLS` (a JSON list of adapter names; a trailing `*` matches a prefix; the default is the "yes" rows above), or when the adapter itself calls that input noisy (04 §3). The investigation's decision is `agent.outside_tools`:

| State | Offered to the agent | A call to an outside tool |
|-------|----------------------|---------------------------|
| `ask` (start, and after Withdraw) | yes, marked as needing approval | is held; the round's local calls run, then the investigation waits (`outside_tools`) with the held calls listed: tool, input and the agent's reason |
| `allowed` (operator pressed Allow) | yes | runs; held calls start at once |
| `declined` (operator pressed Resume or Next round instead of Allow) | no | held calls are refused, and the agent carries on with local tools; Allow is still there later |
| any, with the case's noisy actions off | no | refused |

Withdraw cancels outside tool jobs still in flight and returns to `ask`, so the next outside request waits again. Allow and Withdraw are `operator` steps (`outside_tools.allow`, `outside_tools.withdraw`) and audit entries.

## 7. Data model

New schema `geoint` (migration `0010`, renumbered if another PR takes it first). Full columns in [03 §4](03-data-model.md#geoint-geolocation-workbench).

```
investigation(id, case_id, subject_sha256, subject_kind ['image'|'frame'|'video'], title, status
              ['open'|'running'|'waiting'|'confirmed'|'closed'], mode ['step'|'autopilot'],
              budget jsonb, used jsonb, skills jsonb, agent jsonb, created_at, updated_at)
clue(id, investigation_id, frame_sha256 null, type, value jsonb, bbox real[4] null, origin ['ai'|'operator'],
     status ['proposed'|'accepted'|'rejected'], confidence, constraints jsonb, skill null, run_id null,
     evidence_sha256 null, ai_meta jsonb null, created_at, decided_at null)
candidate(id, investigation_id, geom geometry(Geometry,4326), radius_m null, label, rank, score, score_parts jsonb,
          status ['proposed'|'confirmed'|'rejected'|'eliminated'], eliminated_by null, supports uuid[],
          contradicts uuid[], origin, run_id null, ai_meta jsonb null, created_at, decided_at null)
step(id bigserial, investigation_id, seq, kind ['triage'|'round'|'tool_call'|'tool_result'|'operator'|'solver'|
     'runtime'], payload jsonb, run_id null, job_id null, ts)
```

Migration `0012` (MG.7a) adds `investigation.agent` (the runtime's state, §4.1), the `runtime` step kind, and `jobs.job.investigation_id` (set on the round and tool jobs the runtime starts; null on every other job).

Why tables and not graph statements: clues and candidates are workflow state with geometry, elimination and many throwaway proposals; the graph holds findings. The confirmed result *is* a finding, so it goes to the graph:

- **On confirm** the API (as the operator, origin `operator`) writes an `HdGeolocation` entity (`subject` → the media entity, `latitude`, `longitude`, `accuracyM`, `method` = "agent-assisted", or "manual" when no AI clue or candidate was involved, `investigation`, `confirmedAt`) citing the verification bundle (the subject itself until MG.8 builds bundles). The media entity is the case's entity whose `contentHash` is the subject's SHA-256, created as the operator's `Image`/`Video` when there is none. The coordinates live on the `HdGeolocation`, linked from the media entity (`geolocations`); FtM's media schemata have no coordinates of their own. A point candidate gives its point and radius; an area gives its centroid and the distance to its farthest point. Its strong identifier is (subject, investigation). It shows on the case Map tab (GEO-003) and in the graph.
- **Implementation (MG.2):** `heimdall/geoint/` holds the models, the vocabulary (`types.py`: clue types, constraint kinds and their value shapes, GeoJSON checks) and the service. The API routes are in 07 §2. `ai` adapters read an investigation with `ctx.read_geoint(id)` and write with `ctx.geoint` (`add_clues`, `add_candidates`, `score_candidates`, `add_step`, `update`), each call streaming a `geoint` run event (04 §3).
- **Implementation (MG.7a):** `heimdall/jobs/agent.py` is the runtime (it needs the job service, so it lives with the jobs), `heimdall/geoint/agent.py` its rules that need no database, and `heimdall/geoint/types.py` the shapes (`AgentState`, `ToolRequest`, `ToolBox`, `ToolResult`). `ctx.geoint` gains `tools` and `finish_round`, and `ai` adapters get `ctx.skills`.

## 8. Map

The workbench needs a map before M5's collectors exist, so the shared map layer moves forward into MG.4 and M5 builds on it.

- **MapLibre GL** in `frontend/src/features/map/`, styled from the theme tokens at runtime like the graph.
- **The UI makes no third-party requests** (12 §10). Tiles come from the API:
  - **Vector basemap**: a local Protomaps `.pmtiles` extract on the blob volume (`heimdall map fetch-basemap` downloads it once through the egress route), served by the API with range requests. Works offline.
  - **Imagery** (optional): a configured XYZ imagery source fetched by the **tile service** in the worker through `core.egress`, cached on disk, and served by the API from the cache. The API itself still never calls out ([ADR-0030](adr/0030-agent-in-the-loop-geolocation.md) explains the split). Sentinel-2 imagery from M5 plugs in as another source.
- Layers in the workbench: candidates (ranked, coloured by status), the solver's candidate space (shaded; eliminated area dimmed), the prior heatmap, Overpass hits, the sun-azimuth line, street-level image points.

### 8.1 How MG.4 built it

- **Map directory** `Settings.map_dir` (`HEIMDALL_MAP__DIR`, default `/evidence/map`, not evidence): `basemap.pmtiles`, `basemap.json` (source URL, build, area, zooms, tile count, SHA-256, when), `assets/fonts/<stack>/<range>.pbf`, `assets/sprites/<flavor>[@2x].json|png`, and the imagery cache `tiles/<source>/<z>/<x>/<y>` (with `<y>.absent` for a 404).
- **`heimdall map fetch-basemap [--bbox w,s,e,n]`** (`heimdall/maps/basemap.py`, `extract.py`): picks the newest build from the Protomaps build list (or `--url`), reads its header and root directory, fetches only the leaf directories that hold wanted tiles, then the tile data in merged ranges (gaps ≤ 64 KiB, requests ≤ 8 MiB), and writes a new PMTiles v3 archive with the source's tile bytes unchanged: the whole world to `world_zoom` (6) and the bbox to `max_zoom` (15). Over `max_tiles` (400,000) it refuses before downloading anything. Then it fetches label glyphs for `fontstacks` and sprites for `sprites` from the Protomaps assets repository. All through `map.route` (default `vpn`), failing closed when the route is down; internal URLs are refused. The new files replace the old ones only when complete.
- **API** (`/api/map/*`, 07 §2): `config`, the archive with range requests, glyphs, sprites, and imagery tiles. All need the session.
- **Tile service** (`heimdall/maps/tiles.py`): `TileService.get(source, z, x, y)` serves from the cache or fetches the tile through the source's route, after a token from the source's Redis bucket (`tiles:<name>`), and caches it. Only PNG, JPEG and WebP up to `max_bytes` are kept; 404 is remembered as "no tile". A cached tile is fetched again after `refresh_days`. The default worker runs it as the arq task `fetch_tile`; on a cache miss the API enqueues that task with the tile as job ID (concurrent misses share one fetch) and waits up to `map.tile_wait_s` (20 s).
- **`ctx.map_tile`** gives adapters the same service, and **`geo_tiles`** captures a `span`×`span` mosaic around a point as PNG evidence whose `transform` lists each tile's URL and fetch time, the zoom, the extent and the point's pixel position. It emits nothing to the graph.
- **Frontend** (`frontend/src/features/map/`): `MapView` (MapLibre GL 6 with the `pmtiles` protocol; the worker script is bundled and served same-origin, so the CSP needs no `blob:`), `buildStyle` (Protomaps' light or dark layers with surfaces and labels from the theme tokens; imagery between the basemap's fills and its labels; labels dropped when no fonts were fetched; an `overlay` GeoJSON source for points and areas that MG.8 fills), and a **Map** page in the sidebar with a layer switch. Without a basemap or imagery the page says how to fetch it.

## 9. Security and OPSEC

- Images sent to a model are re-encoded from pixels (no EXIF, XMP, ICC, thumbnails), downscaled to the model's limit, and only the subject or its crops are sent. The original evidence never changes.
- The case's `llm_policy` governs images exactly as text: `hosted` (Claude), `local_only` (the Ollama vision model in `HEIMDALL_AI__OLLAMA_VISION_MODEL`), `disabled` (the workbench still works by hand: clues, Overpass, sun, map, confirm).
- Tool calls that send case media off the machine are gated (§6) and carry the noisy badge.
- Skill files and reference tables are checked by the secret guard like prompts; no keys in skills.
- Imagery tile requests show the tile host which area is being looked at. They leave through each source's egress route (default `vpn`) from the worker, never from the browser or the API, and the cache means an area is fetched once. The basemap extract's range requests show the build host the `--bbox`, once.

## 10. Evaluation (GEO-021)

`backend/tests/geoint_eval/`: images with known coordinates that the owner may use (own photos or openly licensed), each with expected country and coordinates. `heimdall geoint-eval` runs the full loop on autopilot with a fixed budget, tool calls stubbed from recorded fixtures, and reports the share within 1 km, 25 km, 200 km, 750 km and 2,500 km, country accuracy, rounds and tokens used. A skill or prompt change must not lower the baseline, as with AI-007. Each skill's `examples/` feed the same set.

## 11. UI: the Geolocate workspace (UI-006)

Route `/cases/:id/geolocate/:investigationId`, opened from an image or keyframe ("Geolocate"), from the Evidence tab, or from a video's keyframe strip. Three resizable panes (console density by default):

1. **Media** (left): the subject with clue boxes drawn on it (colour by status, AI badge on proposals). Draw a box to add a clue or ask the agent about that region. Video: keyframe strip; clues filter by frame.
2. **Map** (centre): §8 layers. Click a candidate to see its supporting and contradicting clues; Confirm, Reject. Draw an area to add a `within`/`not_within` constraint.
3. **Trail** (right): the investigation's steps, newest at the bottom: rounds with the skills used and the model's short reasoning, clues to accept or reject, the one-time "Allow outside tools for this investigation" prompt (and Withdraw), tool results with their evidence, solver updates ("eliminated 41 of 52 candidates: country_not_in from clue C7"). A feedback box sends a sentence to the next round. Header: mode switch (Autopilot, the default / Step), Next round, Pause, budget used, the case's AI policy.

Confirming opens a dialog that builds the verification bundle (picks the reference image, writes the side-by-side) and saves it as evidence.

## 12. Open questions for the owner

1. ~~**Order.**~~ Decided 2026-12-18: MG goes first.
2. ~~**Autopilot gating.**~~ Decided 2026-12-18: one approval per investigation covers its outside tool calls (§6).
3. **Street-level source.** Mapillary needs a free account and key (unverified limits). Add KartaView as a fallback, or Mapillary alone first?
4. **Learned prior.** Running a GeoCLIP-family model locally adds a ~1 GB model to the AI worker image. Worth it at MG, or later?
