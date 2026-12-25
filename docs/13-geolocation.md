# 13 — Geolocation workbench (agent in the loop)

Version 0.1 · 2026-12-18 · **Accepted by the owner on 2026-12-18; MG runs before the rest of M3–M6.** Decision records: [ADR-0030](adr/0030-agent-in-the-loop-geolocation.md), amended by [ADR-0032](adr/0032-overhaul-plan-leads-challenge-deferred-prior.md) (open-web leads, challenge pass, deferred prior, matching as a should, eval corpus outside the repo). Requirements: `GEO-010`…`GEO-028` (GEO-018 deferred), `AI-008`, `AI-011`, `UI-006` in [01](01-requirements.md). Work packages: milestone **MG** in [09](09-roadmap.md#mg--geolocation-workbench).

Read this before any work on geolocating media, the geolocation agent, geolocation skills, or the map.

## 1. What it is

The operator picks an image, a keyframe or a whole video in a case and opens a **geolocation investigation** on it. A vision-capable model works through it the way a human geolocator does: it reads the picture for clues (script, road markings, bollards, poles, plates, vegetation, terrain, architecture, sun and shadows), turns each clue into a constraint on where the picture can be, calls tools to narrow the space (OCR on a crop, a feature search in OpenStreetMap, a sun-position check, street view near a candidate), follows open-web leads once allowed (a reverse image search on a crop, a web search for a readable name, places named on the pages found), proposes ranked candidate locations on a map, and tries to refute its best answer before showing the shortlist.

The operator stays in charge at every step. They see each clue on the picture and each candidate on the map, with the reasoning and the evidence behind it. They accept or reject clues, add their own, steer the agent with a sentence ("left-hand traffic, ignore Europe"), allow once per investigation the tools that send case media to a third party, and confirm or reject candidates. By default the agent runs on its own to a ranked shortlist, and the operator's work is verifying it. Only a location the operator confirms enters the case graph, as a statement with full provenance and a hashed verification bundle.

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
| **Investigation** | One effort on one subject: an image evidence item, a keyframe, or a video (with its keyframes), or, for a case investigation, a goal or a text (§4.8). Has a status, a mode, a budget and a trail. |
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
              │     leads: places named on reverse-search and web pages → candidates      │
              │                      ▼                                                    │
              │     operator (any time): accept/reject clue, add clue, feedback,          │
              │     allow/withdraw outside tools, confirm/reject candidate                │
              │                      ▼                                                    │
              └── step mode: wait for "Next round"   │   autopilot: next round when ──────┘
                                                        tool jobs finish, until budget,
                                                        confirmation, or nothing to try
                                     │
                                     ▼  shortlist ready
                         challenge pass: one model call lists what contradicts
                         the top candidate → score adjusted → shortlist shown
```

- **One round is one adapter run.** `ai_geolocate` (kind `ai`, queue `ai`) reads the investigation through the run context (`ctx.read_geoint`, the way M2.10 added `ctx.read_case`), calls the model through `ctx.llm` with images (AI-008), and writes its proposals through `ctx.geoint` (the way `ctx.emit_entity` writes the graph). Rounds get SSE progress, retries, timeouts, audit and cancellation from the job runner for free.
- **Round 1 is triage.** The model sees the whole picture (or a contact sheet of keyframes) and returns scene tags (`urban`, `rural road`, `coast`, `interior`, `signage visible`, …), a first coarse guess, and which skills to load. Skill descriptions are always in the prompt; a skill's body and reference tables load only when triage or a later round picks it (progressive disclosure, as in Agent Skills).
- **Later rounds** get the current state: accepted and proposed clues, operator feedback, the solver's current candidate space, tool results since the last round (as text summaries plus any images the tool returned), and the loaded skills. They return a structured reply (schema in the adapter crate, `src/reply.rs`; §4.3): new clues with constraints, revised candidates, tool calls with a reason each, and a `done` flag with why.
- **The solver is code** (`heimdall-solver`, §4.1). It intersects country sets and geometries from accepted constraints (and, with a lower weight, proposed ones), marks candidates outside as `eliminated` with the constraint that ruled them out, and ranks the rest by a documented score (supporting minus contradicting clue weight, plus the model's own confidence; the learned prior has a slot at weight 0 while GEO-018 is deferred, and triage's own first guesses, entered as low-confidence candidates, stand in for it). The score breakdown is shown, as for fusion (MV-005).
- **Modes.** *Autopilot* (default; owner decision 2026-12-18: "run on its own to a shortlist then verify"): the next round starts when the round's tool jobs finish, until the budget runs out or the agent says it has a shortlist or nothing left to try. The investigation then waits with a ranked shortlist, and the operator's work is verifying: confirming or rejecting candidates, and correcting clues. Until the operator allows outside tools for the investigation (§6), the agent works with local tools only. *Step*: after each round the investigation waits for the operator, for close steering. The operator can switch modes, pause and resume at any time, and feedback sent during autopilot reaches the next round.
- **Open-web leads** (GEO-023, MG.7c, §4.4). Once outside tools are allowed, the agent runs reverse image search on the subject or its crops and `web_search` on readable text. Place names on fused result pages and in web results are geocoded through `geo_nominatim` and added as candidates marked as leads, with the page as evidence. Studies of strong geolocation systems find that these open-web leads, not image matching, carry most of the accuracy gain, so they are a must in MG and visual matching (GEO-020) is a should built after the agent works.
- **Challenge pass** (GEO-024, MG.7c, §4.5). Before the shortlist is shown, one extra model call (`geolocate_challenge.v1`) gets the top candidate, the clues and the pictures and must list what contradicts it. Its reply is a trail step, adjusts the score (and can demote the candidate, in which case the one that takes its place is questioned too), and is kept for the verification bundle. It uses the case's provider and counts against the budget; a second hosted provider is not used for now. Leads and the challenge pass each have an off switch so the eval can measure them.
- **Budget** (per investigation, defaults in `HEIMDALL_GEOINT__*`): max rounds (8), max tool calls (30), max model input tokens (e.g. 400k on the hosted model). The budget used shows in the header. Spend caps per case and per day across all AI work (AI-011, MG.13) sit above it, so a long autopilot run cannot overspend.

### 4.1 The solver (GEO-012, MG.6)

`heimdall_solver`'s `solve` is a pure function of clues, candidates and facts: no database, no network, no clock. The same input gives the same output, byte for byte. `heimdall-geoint` runs it (`resolve`) inside the transaction of every change that can alter the outcome: clues added, a clue accepted, rejected or corrected, candidates added, a candidate rejected, and a `tool_result` or `runtime` step that carries solver input. It writes each candidate's `rank`, `score`, `score_parts`, `eliminated_by` and `status`, and adds a `solver` step when the outcome differs from the last one.

**How a constraint counts.**

| Role | When | Effect |
|------|------|--------|
| `enforced` | The clue is accepted, or proposed with confidence ≥ 0.7 | Shapes the candidate space and eliminates candidates |
| `soft` | The clue is proposed with confidence < 0.7 | Never eliminates; a candidate that breaks it loses the clue's weight from its score |
| `set_aside` | A proposed constraint that conflicts with what stands before it | None, and the conflict is reported |
| `unresolved` | `near_feature` with no finished feature search; `sun` with no time window | None until the tool output or a `time_range` arrives |
| `invalid` | The stored constraint does not parse | None |

Constraints of rejected clues are ignored. A clue's weight is 1 when accepted and 0.5 × its confidence when proposed, so a proposed clue always weighs less than an accepted one.

**Order and conflicts.** Enforced constraints are applied accepted first, then by confidence (highest first), then by clue id and position. One that would leave nowhere is a conflict, reported as a pair `{a, b, what, pairwise}`: `b` is the constraint that could not be applied and `a` the one it clashes with (the first earlier constraint it excludes on its own, `pairwise: true`; otherwise the one at which the combination ran out, `pairwise: false`). A proposed `b` is set aside and the space stays as it was. An accepted `b` empties the space (`space.empty`), which the operator resolves by rejecting or correcting one of the two clues. `time_range` constraints conflict the same way (`what: "time"`).

**What each kind means for a candidate.** A candidate's footprint is its point with `radius_m` (a geodesic circle) or its area. A constraint eliminates only a candidate that breaks it for certain, so the tests lean towards keeping:

| Kind | A candidate breaks it when |
|------|----------------------------|
| `country_in` | No country in the set lies within 5 km of the footprint |
| `country_not_in` | Every country within 5 km of the footprint is in the set (open sea breaks nothing) |
| `driving_side` | As `country_in` (left) or `country_not_in` (right) over the left-driving list |
| `within` | The footprint does not touch the geometry |
| `not_within` | The footprint lies wholly inside the geometry |
| `lat_band` | The footprint lies wholly outside the band |
| `biome` | None of the biomes lies within 25 km of the footprint |
| `near_feature` | The footprint lies wholly inside the searched area and no hit is within the constraint's distance of it. A search that reached its result cap rules nothing out |
| `sun` | At no moment of the time window does the sun stand at the azimuth (± tolerance, and at the elevation when one is given, otherwise above the horizon) as seen from the candidate |
| `time_range` | Never: it narrows the window of `sun` constraints, and is reported as `time` |
| `viewpoint` | The footprint is more than 1 km from the viewpoint's point. Heading and field of view are for the tools that test a view (`geo_terrain`, `geo_match`) |

A `sun` constraint's window is its own `time_from`/`time_to` cut to the enforced `time_range`s. Sun positions come from `heimdall-imaging` (local arithmetic, good to about 0.05°, no refraction), sampled every 5 minutes (15 over more than two days, a year at most). The tolerances and weights are `solver.Options`; the defaults are the values above.

**Countries and biomes.** `geoint/data/` holds the layers (source and build in [11](11-data-sources.md#geolocation-solver-layers-bundled)). A country unit is a polygon with one or more ISO codes, and units may overlap: a place counts for every code of every unit it lies in, so a territory filed under another country answers to both codes (French Guiana is `GF` and `FR`) and so does an area where more than one country's signs or plates are plausible. Each layer comes at two levels. Candidates are tested against the full one, one constraint at a time. The space is drawn from a generalised one, and an empty result is checked against the full one before it is called a conflict. Longitudes are −180…180; shapes that cross the antimeridian are split there, and a circle that holds a pole becomes a cap. The solver refuses to run on layer files whose hashes differ from `layers.json`.

**Elimination.** A candidate is eliminated by the first enforced constraint, in the order above, that it breaks. `eliminated_by` is `<clue id>#<position>:<kind>`, for example `01JF…#0:country_in`: one constraint of one clue. When that clue is rejected or corrected, the next pass brings the candidate back. Candidates the operator confirmed or rejected are the operator's: the solver never eliminates or restores them, they keep the score they had, and they leave the ranking.

**Score.** `score` is the sum of `score_parts`:

| Part | Value |
|------|-------|
| `support` | + the weights of the clues in the candidate's `supports` |
| `contradict` | − the weights of the clues in its `contradicts` |
| `soft_constraints` | − the weights of the clues that have a soft constraint the candidate breaks (once per clue, and not again when the clue is already in `contradicts`) |
| `confidence` | + the proposer's own confidence |
| `prior` | + 0 × the learned prior's value: the slot GEO-018 fills |
| `challenge` | − what the candidate's newest challenge pass found (§4.5), at most 1; there only when it took something off |

Candidates still in play are ranked by score, then confidence, then id, so a tie always falls the same way. There is one exception, for first place. A challenge can only take points off, so a candidate that was questioned would lose to one that wasn't. When the best score belongs to a candidate that was never challenged, and a challenged one scored more than it before its challenge, first place stays with the best of the challenged. The scores shown don't change.

**The candidate space** is what is left of the world after the enforced country, area, latitude, biome, feature and viewpoint constraints (`sun` and `time_range` test candidates only). `GET /api/geoint/investigations/{id}/space` returns it as a GeoJSON MultiPolygon, generalised to at most 20,000 vertices, with the pass summary. The summary alone is the payload of the `solver` step and `solver` in the investigation state:

```
{digest, text, constraints: [{ref, clue_id, index, kind, role, weight, note}], conflicts: [{a, b, what, pairwise}],
 space: {constrained, empty, bbox, area_km2, country_count, countries}, time: {earliest, latest, empty} | null,
 candidates, ranked: [{id, rank, score}], eliminated: [{id, by, clue_id, kind}], newly_eliminated, restored}
```

`ref` is `<clue id>#<position>`. `bbox` is west, south, east, north and takes the short way round, so west > east means it crosses the antimeridian. `countries` lists the ISO codes the space still touches when there are at most 100 (`country_count` always says how many). `text` is the trail's line, for example `eliminated 9 of 12 candidates: 3 by near_feature from clue 01JF…; 1 by country_in from clue 01JG…; 1 conflict between constraints`.

**Input from tools.** A tool hands the solver facts by putting a `solver` object in its `tool_result` step's payload (`types.SolverFacts`), which the service validates and then re-solves on:

```
{"solver": {"near_feature": [{"value": <the near_feature value searched>, "searched": <GeoJSON Polygon or MultiPolygon>,
                              "points": [[lon, lat], …], "truncated": false}]}}
```

Hits belong to every `near_feature` constraint with the same value, and several searches for one value add up (their areas and their hits). Nothing is known outside `searched`.

A challenge pass (§4.5) does the same from its `runtime` step:

```
{"solver": {"challenges": [{"candidate_id": "01JF…", "contradictions": [{"clue_ids": ["01JF…"], "weight": 0.3}]}]}}
```

The newest challenge of a candidate counts, and the weights of its contradictions add up to the score's `challenge` part. A contradiction that rests on clues stops counting once the operator rejected all of them, and while every one of them that stands already speaks against the candidate in `contradict` or `soft_constraints`. A challenge never eliminates.

### 4.2 The agent runtime (MG.7a)

The runtime (`heimdall-agent`, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)) is the code that makes an investigation run on its own. It holds no prompt and calls no model: it starts rounds, turns what a round asks for into jobs, hands the results to the next round, and stops when it should.

- **Rounds and tool calls are ordinary jobs.** A round is a job of the agent adapter (`HEIMDALL_GEOINT__AGENT_ADAPTER`, default `ai_geolocate`; recipe `geolocate_round`, input `{investigation_id, round}`). A tool call is a job of the tool's adapter (recipe `geolocate_tool`) with the input the agent gave. Both carry `job.investigation_id`, and get progress, retries, timeouts, evidence, audit and cancellation from the job runner like any job.
- **How a round ends.** The round asks `ctx.geoint.tools(id)` what it may call: the installed adapters that are switched on and in the tool list of §6, each with its input schema and whether it runs without asking, plus what is left of the budget. A tool that isn't installed is never offered. It ends with `ctx.geoint.finish_round(id, tool_calls=[{tool, input, reason}], done=None | "why")`. Nothing starts inside the round: when its job has succeeded, the runtime checks each call (in the tool list, installed and on, input valid for the adapter, the gate of §6, the budget) and starts one job per call. A call that fails a check doesn't run; it gets a `refused` result with the reason, which the next round reads like any other result. The same tool on the same input twice in one round runs once, and a round may ask for at most 20 calls.
- **Results.** When a call's job ends, the runtime writes a `tool_result` step: status (`succeeded`, `failed`, `cancelled`, `refused`), the error or reason, the run's summary, its results (at most 20, each cut to 4,000 characters) and the evidence it captured (at most 30 items: hash, type, size). The next round reads them with `tool_results(state.steps, round=n - 1)` and opens evidence with `ctx.read_evidence`. A failed tool job is a `failed` result, not a failed round.
- **What happens next.** When every call of the round has its result: on autopilot the next round is queued; in step mode, or after "Next round", the investigation waits. It also waits when the round said it was done, when a budget is used up, when calls are held for the outside-tool approval, when the operator paused, and when a round's own job failed. `investigation.agent.wait` says which (`step`, `done`, `budget.rounds`, `budget.tool_calls`, `budget.input_tokens`, `outside_tools`, `private_values` (§6), `paused`, `round_failed`; for a session also `budget.minutes`, §4.6; `budget.usd` for either) and a `runtime` step records it in the trail.
- **Budget.** Rounds and input tokens are checked before each round, tool calls before each call. The runtime counts rounds and tool calls itself, as it starts them; tokens come from the AI spend ledger (AI-011): every `ctx.llm` call of the investigation's round and tool jobs is a ledger row with the provider's own counts, and the runtime adds what the ledger has gained each time it looks, so an agent need not report them (and a round whose calls are in the ledger has its own token report ignored, so nothing counts twice). A round that calls no model, like the scripted `demo_geolocate`, can still report tokens with `ctx.geoint.update(used=...)`. A spend cap per case or per day (AI-011) fails the round's run before anything is sent, and the investigation waits as after any failed round. With the tool-call budget used up, the remaining calls of the round are refused and the investigation waits after the ones already running. Raising the budget (PATCH) and pressing Resume carries on. An amount in dollars set for the investigation (`PATCH .../session`, or by the rule that started it, CORE-016) is checked before each round too; the investigation then waits with `budget.usd`.
- **Operator controls** (API in 07 §2): *Run* (in the investigation's mode), *Next round* (exactly one more round, then wait), *Pause* (start nothing new; jobs in flight finish and keep their results), *Resume*, *Cancel* (jobs in flight are cancelled within 10 seconds, calls that hadn't started are dropped, the investigation is `open` again), *Allow* and *Withdraw* outside tools (§6). Each is audited and is an `operator` step. Closing the investigation or confirming a candidate stops the agent the same way as Cancel.
- **Safe to repeat.** Every move is one transaction under the investigation's row lock that reads the state fresh. The worker that ends a job of the investigation moves it along, the API does on operator actions, and the `ai` worker sweeps running investigations at start-up and once a minute for anything a crash left behind. Two tool jobs finishing together, a retried round, or a repeated call change nothing: no round is queued twice and no result is written twice.
- **Skills** reach the agent through the run context: `ctx.skills` (`ai` adapters only) gives the catalogue, the selection for a scene, a skill's body and its reference files, read-only (§5.1, Registry).
- **`demo_geolocate`** is a scripted agent with the same contract: it plays rounds from a script (its `script` config, or a built-in two-round one) and calls no model. Tests drive the runtime with it, and with `HEIMDALL_GEOINT__AGENT_ADAPTER=demo_geolocate` the workspace can be driven end to end without a model.

### 4.3 The agent (`ai_geolocate`, MG.7b, MG.7c, U1c)

`adapters/heimdall-adapter-ai-geolocate` runs one round per run: read the investigation, make one model call, check the answer, write what holds, end the round. The round that ends the investigation makes a second call, the challenge, and up to two more when the lead changes (§4.5).

- **Which round is triage.** The first round that finds no `triage` or `round` step in the trail runs `geolocate_triage.v2` (v1 knew no videos); every other one runs `geolocate_round.v5` (v1 is the prompt before web leads, v2 the one before the call limit and `fits` below, v3 the one before `elsewhere`, v4 the one before videos). Triage sees the picture, the skill catalogue and the tools, and returns scene tags, skills to load, first guesses (candidates with a confidence of at most 0.3) and tool calls. It proposes no clues, because no skill is loaded yet and every clue should say which one it was read with.
- **What a later round sees.** The clues (`C1`, …) and candidates (`K1`, …) with their status, the solver's candidate space and conflicts, the operator's notes, earlier rounds' assessments, the last round's tool results in full and older ones as one line each, the bodies of the loaded skills, and the pictures: the subject and the newest pictures of the last round's calls, at most six. Pictures go by label (`subject`, `P-1a2b3c4d`), never by hash.
- **Skills.** `ctx.skills.select` gets the scene tags, the skills asked for so far and the countries the solver still allows; at most eight load. A skill's reference file loads in the round after one asks for it. A clue records `id@version` of the loaded skill it names; one that names a skill that isn't loaded is kept without it.
- **What is dropped.** The answer is held against the closed lists and the state before anything is written: unknown clue types, constraint kinds, scene tags, skills and tools; country codes that aren't assigned; malformed constraints; coordinates off the globe; clues and places already listed or rejected by the operator; references to clues that don't exist; tool calls that aren't on offer, name an unknown picture or have already succeeded with the same input. A bad constraint costs the clue only that constraint. Every drop is in the step's `dropped` list with the reason, and in the log as `geolocate.dropped`.
- **Coordinates in pictures.** The model gives boxes and crops in pixels as shown: the size the case's model takes (up to 2,576 px on Claude 4.7 and later). Clue boxes are stored as fractions of the subject, also when the clue was read in a crop of it (the crop is then the clue's `evidence_sha256`); crop requests are scaled to the picture's own pixels.
- **Tools.** Only what `ctx.geoint.tools` offers is described, each with its input schema and `[needs approval]` where the gate of §6 applies; with no rounds or calls left, none. A finished `geo_overpass` search for a `near_feature` constraint is handed to the solver before the model is asked (a `tool_result` step with the hits, from the whole answer in evidence, marked truncated when it is), so the round sees its effect. The same goes for `geo_overture`, whose evidence also says which area was searched and whether the answer is complete.
- **How many calls.** A round may ask for 8 (`max_tool_calls` of the adapter), or for what is left of the budget when that is less. The tool list opens with the number, since calls past it are dropped, and the prompt says to put the one that decides most first.
- **What supports a place.** A place names its clues under three keys. `supports` is for clues that single it out; `fits` for those that agree with it and with many other places, such as a kind of forest or a building style; `contradicts` for what speaks against it. Only `supports` and `contradicts` reach the solver. What `fits` is named at the end of the candidate's reasoning, so nothing is lost, but any number of general clues adds up to nothing for one spot. They can still support a candidate as wide as what they say, such as a region. Each clue also says how common it is when it is read, before it is weighed for a place: `elsewhere` is `nowhere`, `few` or `many`, kept in the clue's `value`. A clue with `many` counts as `fits` for every candidate narrower than 50 km, also when the model puts it under `supports` and in every later round; the round's `dropped` says so. It can still contradict a place. Clues without the answer (the operator's, a lead's, those from before) count as before.
- **When it ends.** `done` is set when the model says so and asks for nothing, or when a later round found nothing new and asked for nothing. A round whose step is already written (a retry after a crash) ends as recorded, without asking for the round again; a challenge it still owes is made up.
- **The model's reasoning.** Triage, rounds and the challenge ask for a summary of it, which costs nothing extra, and keep it as `thinking` in their step (up to 8,000 characters) beside the assessment. Claude gives one from version 5 on. Other models give none, and the step then has no `thinking`. The full reasoning is never returned by the API.
- **Limits.** The case's AI policy decides the model (AI-006); one that can't see pictures fails the round as `NotConfigured`. A model with a small context gets less text and fewer pictures. A video begins with a round without a model (§4.9).

The limits and the off switches are in the adapter's config (`HEIMDALL_ADAPTER__AI_GEOLOCATE__*`).

### 4.4 Open-web leads (GEO-023, MG.7c)

- **Searching.** `web_search` and the `revimg_*` engines are outside tools, so they run only after the investigation's one approval (§6). The model asks for them like any tool. When they are allowed, every reverse image engine on offer also gets the whole subject once without the model asking, so a lead isn't missed because the model didn't think of it.
- **Pages.** The hits of all finished searches are put together by canonical URL (each engine is a job of its own, so `heimdall-fusion`, which groups one job's hits, can't do it). The round's prompt lists each new page once, under a label (`W-1a2b3c4d`): title, site, URL, which searches found it at which rank, what they say about it, and the start of its text when `web_search` read it. Pages more engines agree on come first, then exact copies of the picture, then the best rank.
- **A lead** is `{page, place, country, quote, confidence, reasoning}`. It holds only when the quoted words are on the page: in its captured text, or else in the title or snippet of the captured results page. A made-up quote or page drops the lead. The model gives no coordinates.
- **Looking up.** Each lead becomes a `geo_nominatim` call of the round (at most 5 leads a round; they count against the tool-call budget). The next round starts by settling them, before the model is asked: a place found becomes a candidate with the radius of the place's bounding box, supported by a clue of type `other` whose `value` holds `page`, `place` and `quote` and whose `evidence_sha256` is the captured page. Leads with the same lookup share one candidate. A name that fits several places apart from each other gives up to three candidates that share its confidence. A lead's confidence counts at most 0.4.
- **What marks it.** The candidate's `ai_meta` has `lead` (the page's URL), `lead_title` and `lead_evidence` (the capture's SHA-256) beside the model's provenance. The round's step lists its leads, and a `runtime` step says what became of them: `{event: "leads", round, clue_ids, candidate_ids, leads: [{id, place, page, title, outcome, candidate_ids}]}`. A lead whose clue the operator rejected isn't followed again.
- **Off switch.** `HEIMDALL_ADAPTER__AI_GEOLOCATE__LEADS=false`: web searches aren't offered to the model, none starts by itself and no lead is followed.

### 4.5 The challenge pass (GEO-024, MG.7c)

- **When.** In the round that makes the shortlist final (it says it is done, or it is the budget's last), after the round's own step. The proposed candidate with the best score is challenged, once per state: the same candidate on the same clues isn't asked about again. When that costs it the lead, the one that now scores best is challenged as well, until the leader is one that was already questioned, with at most three challenges a round. Each is a model call of its own and counts against the budget. With no candidate or no input tokens left there is no challenge. An investigation that stops another way (paused, cancelled, a failed round) isn't challenged until a round ends it.
- **The call.** `geolocate_challenge.v1` gets the candidate and why it was proposed, the investigation as a round sees it, the tool calls as one line each, the subject and the newest pictures tools fetched, and is told to assume the place is wrong. It returns an assessment and contradictions, each with the clues and picture it rests on and how serious it is.
- **What it does to the score.** The seriousness is one of three words and code turns it into a weight: `weak` 0.1, `strong` 0.3, `decisive` 0.8, at most 1 together. A contradiction that names no clue and no picture is weak whatever it says. The solver takes the sum off as `challenge` (§4.1), so the candidate can lose first place. The one that takes its place is challenged in turn. If that can't be done (the call fails, the tokens are used up, or three were questioned), a candidate that nobody questioned still doesn't pass one that led before its challenge (§4.1).
- **What is kept.** A `runtime` step `{event: "challenge", round, candidate_id, basis, assessment, thinking, contradictions: [{text, clue_ids, evidence_sha256, severity}], penalty, dropped, ai, solver}` for the trail and the verification bundle. When the call fails the step has `error` instead, and the round still ends with its shortlist.
- **Off switch.** `HEIMDALL_ADAPTER__AI_GEOLOCATE__CHALLENGE=false`.

### 4.6 A continuous session (AI-012, U1b)

Everything above describes rounds. For hosted models there is a second shape beside them, one stored conversation per investigation in which the model calls tools and looks closer as it goes ([ADR-0048](adr/0048-one-continuous-investigator.md), [ADR-0049](adr/0049-a-session-is-stored-message-by-message-and-sleeps-between-jobs.md)). The runtime of §4.2, the tool list and gate of §6, the solver, the trail and the operator's confirmation are shared. `heimdall geoint-eval` compares the two, and rounds stay the default until the session scores better. `ai_geolocate` is the first agent on it (§4.7).

- **Using it.** An `ai` adapter that the runtime starts for a round calls `ctx.session(investigation_id, agent)` instead of asking the model itself and ending the round. `agent` (`SessionAgent` in the SDK) says what is the adapter's own: the prompt, pictures and tools the conversation opens with, the answers of those tools, whether a conclusion is good enough, and what the model should hear of the operator's decisions. `ctx.llm()?.converses()` says whether the case's model can do it; `local_only` cases keep rounds.
- **The loop.** The run answers calls it can answer at once. When the model asks for tools that are jobs, they become the round's tool calls (at most 20 jobs a turn, the same call once) and the run ends. The session sleeps until they have all ended, including the wait for the outside-tool approval, and the next round's run gives the model every result together. So "round" in the trail and the agent's state is the piece of the conversation between two sleeps, and *Next round* and step mode go by that piece.
- **Looking.** `evidence_list` names the case's evidence. `evidence_view` shows a picture or a part of one, enlarged up to four times. Both are immediate, cost no job and leave nothing behind. Pictures are named `P-1a2b3c4d`, parts `P-1a2b3c4d[left,top,right,bottom]` in the picture's own pixels; a tool that gets a picture's name gets its hash. A job's result shows its first 4 pictures and names the rest.
- **The operator.** A note (`feedback`) reaches the running session with the next results, and carries on a finished one after *Resume*. *Pause* lets the model finish its turn; *Cancel* stops it at once. Both leave the conversation as it was, and *Run* or *Resume* carries it on.
- **Budget.** Dollars and minutes for the whole investigation (`HEIMDALL_GEOINT__SESSION_MAX_USD`, 5, and `HEIMDALL_GEOINT__SESSION_MAX_MINUTES`, 60; per investigation with `PATCH .../session`) take the place of rounds, tool calls and tokens. The model is told what is left with each set of results and asked to conclude from 80% on. The waits are `budget.usd` and `budget.minutes`. The model needs a price in Settings, or no session opens.
- **The trail.** Each turn is a `round` step (`{round, reasoning or note, thinking, tool_calls: [{tool, input, reason}], ai}`; `thinking` is the summary of the model's reasoning beside its words, and stands as `note` in a turn without any), tool calls and results are the runtime's as ever, and `runtime` steps say when a conversation was opened and ended (`session_opened`, `session_ended` with its `reason`).
- **Text from outside** (AI-013, U2a). What a tool brought from outside reaches the model as quotes that a separate call without tools picked, marked as quoted, withheld or left out; the text of captured files is read the same way, up to 5 a result. Screenshots of pages aren't shown. A `runtime` step `outside_read` (`tool`, `texts`, `quoted`, `withheld`, `ai`) says how each reading went ([06 §10](06-security-opsec.md)).
- **For tests.** `heimdall_agent::testing::ScriptedAgent` with `heimdall_ai::testing::FakeProvider::conversing` runs whole sessions without a network.

### 4.7 Geolocation as a session (AI-012, GEO-011, U1c)

With `HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE=session` a new investigation runs as a session instead of in rounds. The default is `rounds`: in the comparison below they came closer (§10, [10 §10](10-runbook.md)). An investigation ends in the shape it began in, whatever the setting says later, and a model that can't hold a conversation (`local_only`) always has rounds.

- **The opening** (`geolocate_session.v2`): the subject, the investigation so far with the operator's clues, places and notes, and the list of skills. There is no triage: the model picks skills itself.
- **Its own tools**, answered inside the run: `read_skill` and `read_reference`; `add_clues` and `add_places`, which answer with the number each clue got, what was left out and why, and the solver's new ranking; `add_lead`, for a place that a quoted page names; `investigation_state`, for what the operator decided and what the solver made of a search. The rules are those of a round (§4.3): the same closed lists, the same checks, `supports`, `fits` and `elsewhere`. A clue read in a part of a picture gets its box from the part's name.
- **Everything else** is the tool list of §6 and the looking tools of §4.6. A turn starts at most 20 jobs, and the prompt says so.
- **Leads.** The model looks the place up with `geo_nominatim` first, then gives `add_lead` the same name and the quoted words. Code finds the page that has them and adds the candidate and its clue as in §4.4. With `LEADS=false` neither `web_search` nor `add_lead` is offered. The reverse image engines don't start by themselves in a session.
- **Before a conclusion counts.** One without any candidate goes back once. Then the best candidate is challenged as in §4.5, in a fresh call that doesn't see the conversation. When it finds something that isn't weak, the model hears it and answers with more work or a new conclusion. If another candidate leads by then, that one is challenged before the new conclusion counts, within the same limit of three. The session's dollars and minutes are checked before each turn, not between two challenges, so these calls can go a little over them; the caps per case and day hold for each call.
- **Text from outside** (AI-013). The opening, the answers of these tools and the challenge hold only the operator's words, the model's own from this conversation, and numbers. A lead is told by the place's name, never the page's title or words. The runtime's quotes are the only way a page's text gets in.
- **In the workspace** the agent bar shows dollars and minutes in place of rounds, tool calls and tokens, *Raise the budget* sets them, and *End conversation* makes the next run open a new one from what is on record.

**The comparison (2026-12-22).** `heimdall geoint-eval` ran both shapes on six hard, unpublished photos with Claude Opus 5.6, outside tools off, at most 30 tool calls in rounds and $1.50 in a session. Both placed the same four within 200 km and missed the same two, with the wrong country.

| | Rounds | Session |
| --- | --- | --- |
| Nearer, of the four placed | 4 | 0 |
| Within 25 km, of six | 3 | 2 |
| Mean cost a photo | $1.32 | $1.15 |

The scores include what the challenge pass did (§4.5). At the time it tested only the first-ranked place, so a runner-up that nobody tested could end up first. In one session it moved a place 0.3 km off to second, and 3 km was scored. The traces suggest the same in other runs, of rounds too, but the step wasn't captured there. Since 2026-12-23 whoever takes the lead is tested too (§4.5) and every run is kept whole (§10); neither shape was measured again.

Six photos from few places are a small test, and one session ended at its budget, so this doesn't say that sessions can't win. The first cost to cut before trying again is `quote_outside.v1` (06 §10): on two photos it read long `geo_overture` lists again, for a third or more of the session's cost.

### 4.8 Case investigations (AI-009, GEO-026, U1d)

An investigation can start from what the operator wants to know, or from a post, in place of a picture ([ADR-0064](adr/0064-a-case-investigation-runs-within-one-approved-plan.md)). It is a session (§4.6) of the agent `ai_investigate` (`HEIMDALL_GEOINT__CASE_AGENT_ADAPTER`) on the same runtime, budget, trail and controls. It needs a hosted model. It is started from the case's Investigations screen, which the question box and `?goal=` or `?sha=` (an item with text) in the address fill in, and watched and steered on a screen of its own (V11, [12 §8](12-ui-design.md#8-screen-inventory)). What it waits for is in Waiting for you. Its findings are decided on there or in the Proposals tab.

That screen reads the investigation's own trail, so it says only what the trail and the ledger hold. A proposal belongs to it when one of its runs made it. A finding stands under what the agent said last before it. A plan step is as far as its tool's calls are, and two steps with one tool can't be told apart. What left the machine counts every started call of a tool whose plan step says it `leaves`, and of any tool no plan tells about. A place found here has no picture to compare, so it is confirmed there, with the words that name it, and not on the check screen (§11.3); that ends the investigation. A change of plan is a note, since only the agent proposes one.

- **The plan.** The agent first looks at what the case has, which needs no approval, and then calls `propose_plan`: a summary, and up to 12 steps with a tool, what it is for, and what it will be asked about. The investigation waits (`plan`). For each step the runtime adds whether the input leaves the machine, whether it leaves a trace outside, and which targets are private in the case. The operator approves, leaves steps out, or sends the plan back with a note.
- **Within the plan.** Only the tools it names run, tools on this machine included; any other call is refused with a word to propose a new plan. The approval stands in for the outside-tool approval (§6) for the steps that showed a trace, and releases the private targets they showed. Anything else that is private is held as in §6. The case's noisy-actions switch applies: with it off, `web_search` and the other outside tools aren't on offer.
- **Its tools as jobs** are those of §6 and `inv_*`, `ti_*` (the dark web search over Tor among them), `capture_page`, `fact_google`, `geo_gdelt`, `media_c2pa` and `media_ingest`, as far as they are installed and on. Of these only `fact_google` counts as an outside tool, besides calls an adapter itself calls noisy.
- **Its tools inside the run**, next to the looking tools:

| Tool | What it does |
|------|--------------|
| `evidence_read` | Reads an item's text with a question in mind, 40,000 characters a part; the answer is quotes, through the reader. JSON and XML files are read too |
| `case_search` | Entities on record by a part of their name or an exact value, with what is known of each; also through the reader. Proposals are among them once accepted |
| `propose_findings` | Entities and relationships for the graph, see below |
| `add_clues` | Hints on place and time, each with its quote and constraints of §5.4 that need no picture |
| `add_places` | A result of an earlier `geo_nominatim` call as a candidate, with the text that names it |
| `investigation_state` | The plan, clues, places as the solver ranks them, and what the operator decided |

- **Findings.** Each property and link of an entity names an item of evidence and quotes the words in it. Code looks the words up in the item (space and invisible characters aside), checks that the value is in them, and writes statements with origin `ai` and status `proposed` through the graph service. `ai_meta` holds the model, the prompt, the quote and, for an item with text, its place. Names, addresses, accounts, e-mail and web addresses have to be in the quote; for a phone number its last digits, for a date the year. A country, a language, a topic and a description are the model's reading of the quote, for the operator to compare. An entity is named by a label (`E-1a2b3c4d5e`) that is a hash, because ids can hold names. The same finding again states nothing new.
- **Places.** The model never gives coordinates. A candidate's point and radius are the geocoder's (the box it answered with), and its first clue is the text that names it. Confirming one of a `text` locates that text; one of a `goal` locates the evidence that names it, and needs some. There is no verification bundle, because there is no picture to compare.
- **What the model is told.** The opening holds the goal, the operator's notes and labels, and the tools' answers hold labels, numbers and the model's own words. What evidence or the graph says comes as quotes (§4.6, [06 §10](06-security-opsec.md)).

### 4.9 A video (GEO-019, MG.9)

The agent works from the video's frames, and from its sound: a model that hears gets the sound itself, any other a transcript (AI-018, [ADR-0075](adr/0075-tools-follow-what-the-chosen-ai-takes-in.md)). All of it is read back from the trail's tool results in every round; nothing new is stored.

- **The opening round** asks no model. It writes a `runtime` step (`event: "overview"`) and two calls that run on this machine: `media_watch` for a sheet of 24 frames over the whole video, and `media_transcribe` for the speech. For a model that hears the second call is `media_watch` with `clip`, which saves the sound, and nothing is transcribed. It uses up one round of the budget. Without `media_watch` the round fails as `NotConfigured`; when the sheet can't be made the next round fails with the reason, and Resume asks again. Without speech, or when it can't be written down, the investigation goes on with the pictures, and the prompt says why there is no transcript.
- **What a round sees**: the sheet, then the newest pictures, then frames opened before, those with clues first, at most `max_video_images` (10) in all. The transcript goes with every round, with times and the detected language, up to `transcript_chars` (30,000). To read a frame the model opens it with `media_watch` (`frames: 1`); crops, OCR and image searches take an opened frame. A call that gives them the video itself is dropped.
- **A model that hears** gets the saved sound with every round and with the challenge, as 16 kHz mono WAV without the file's metadata: at most a second less than its connection takes and `max_listen_s` (300 s; 0 switches listening off), the newest stretches that fit whole. The prompt says so when the video is longer. It asks for further stretches with `clip`. `media_transcribe` stays on offer for exact words. When the operator changes to a model that can't hear, the next round goes on without the recordings and can ask for the transcript.
- **One recording is written down at most `max_transcripts` (3) times**, the opening run, other languages and translations included; failed runs don't count. Later calls on it are dropped, and the prompt says how many are used. In the first real run 6 of 30 calls went to the same unclear speech, and none were left to check the best guess.
- **Where a clue was** is set by code. Read on a frame, or on a crop of one, it gets `frame_sha256`, a box on that frame, and the frame's moment as `value.at_s`. Read in the speech it has type `audio` and quotes the words: they are looked up in the transcript, over cue borders too, which gives `at_s` and the transcript as its evidence. Words that aren't there, as whole words, drop the clue, unless the model heard them: then `time` has to lie in a recording it was given, the recording is the evidence, and `value.heard_by` says that no transcript confirms the words. Sounds that aren't speech keep their `time` and the recording the same way. A clue seen only on a sheet has a time the model read off it, and no box.
- **Outside searches**: once allowed, each reverse image search sees one frame by itself, the one most clues were read on.
- **Rounds only.** A video is never worked as one conversation (§4.7), whatever `SHAPE` says.
- **Confirming** compares one frame with the reference: `subject_frame_sha256`, which must be cut from the subject (§7.1). The screen offers only frames that are still evidence; without one, the bundle has no crop.
- Left out: stitching frames, working out a route, and lining up several videos.

## 5. Skills

### 5.1 Package format

A skill is a directory `<skill-id>/` inside a skill pack, in the Agent Skills layout so material written for Claude skills drops in. Heimdall's repository ships no skills: the operator keeps the pack in a separate private repository and mounts it into the AI worker at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR` (ADR-0029).

```
road-markings/
├── SKILL.md            # YAML frontmatter + instructions (required)
├── skill.toml          # Heimdall metadata (required)
├── references/         # lookup tables and notes, loaded on demand
│   ├── centre-lines.md
│   └── countries.json  # machine-readable mapping, e.g. marking style → ISO 3166-1 alpha-2 set
└── examples/           # optional; eval photos live in the private eval corpus, not here (§10)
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

**Registry** (`heimdall-geoint`, closed lists in `heimdall-geoint-types`). It loads the operator's skill pack once per process; a package that fails the lint is skipped and logged. With no pack mounted the catalogue is empty and the agent works from the triage prompt alone. Triage gets `render_catalogue()` (one line per skill: `id@version` and description). `select(scene_tags, requested=…, countries=…)` returns what triage asked for, every skill tagged `any` (or untagged), and every skill whose scene tags match, dropping region-specific skills once the candidate countries leave their regions; skills tagged `streetview_meta` come back marked down-weighted unless the scene is a Street View capture. `render_skill(id)` gives a picked skill's body for a round prompt, and `read_reference(id, name)` one of its declared reference files, never anything outside the skill. Adapters don't import the registry; `ai` adapters reach it through the run context as `ctx.skills` (MG.7a): `catalogue()`, `catalogue_text()`, `select(scene_tags, requested=…, countries=…)`, `render(id)` and `reference(id, name)`, read-only, loaded once per worker process. Other adapter kinds get `NotConfigured`.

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
| `near_feature` | OSM tag filter + distance + optional co-occurrence | "church within 200 m of a river and a rail line" → an Overpass query (GEO-015). Each co-occurring feature must lie within its own distance of the main feature; the main feature's distance is the radius around a hit where the picture may be |
| `sun` | azimuth/elevation + time window | shadow bearing → sun azimuth → candidate places at a time, or times at a place (GEO-016) |
| `driving_side` | `left` / `right` | shorthand for a `country_in` set kept in a reference table |
| `time_range` | earliest / latest datetime | a banner for a dated event, a building under construction, imagery history; narrows `sun` and imagery searches |
| `viewpoint` | point + heading ± tolerance, optional field of view | a skyline or terrain match, a camera heading derived from the sun |

Country sets and biomes resolve to geometries from bundled open datasets (Natural Earth admin-0, RESOLVE Ecoregions 2017), so the solver runs offline. `biome` codes are the 14 biome numbers of that layer. What each kind means for a candidate is in §4.1.

## 6. Tools the agent can call

Every tool is an adapter (existing or new). Tool calls become jobs with the investigation as parent; their outputs are case evidence.

| Tool | Adapter | Card | Runs without asking | Notes |
|------|---------|------|---------------------|-------|
| Crop / zoom a region | `media_crop` | exists | yes | Crops are derived evidence; the agent then sees the crop at full resolution. |
| OCR a region | `media_ocr` | exists | yes | On the crop. |
| Metadata | `media_metadata` | exists | yes | Already run at ingest; EXIF GPS becomes an operator-visible clue, never silently trusted. |
| Keyframes | `media_keyframes` | exists | yes | Not offered to the photo and video agent on a video, which opens frames with `media_watch` (§4.9). |
| Watch a video | `media_watch` | exists (X.4) | yes | Video subjects: a sheet of a stretch, one frame at full size, or the sound for a model that hears (§4.9). |
| Transcript | `media_transcribe` | exists | yes | Language and spoken place names as `audio` clues. When a language needs a speech model that isn't there, or the detection was unsure, the prompt says so and the trail asks the operator (AI-019). |
| Satellite / basemap tile at a point | `geo_tiles` | exists (MG.4) | yes | Through the tile service (§8); captured when used in a comparison. |
| OSM feature search | `geo_overpass` | MG.5a (GEO-015) | yes, within the area limit | Overpass QL built from a `near_feature` constraint over a box or a polygon (its outer ring); areas over `max_area_km2` (2,500) are refused before any request, hits are cut at `max_results` (500). Query and answer are evidence; hits are run results (point, tags, radius), not graph writes. |
| Feature search over a country | `geo_overture` | exists (U3, GEO-029, §6.8) | yes | The same constraint over a whole country or any box or polygon, from Overture's monthly public files read by range request; at most `max_read_mb` (12,000) per run. Fewer tags than Overpass, and up to a month old. |
| Geocode a place name | `geo_nominatim` | MG.5a (GEO-015) | yes | Forward (a name, optionally limited to countries or a box) and reverse (a point to its address). 1 req/s, a User-Agent naming the application, identical requests cached for a day. Used for readable text and for leads (place names on pages found). |
| Sun position | `geo_suncalc` | MG.5b (GEO-016) | yes | Local computation, no network. Absorbs MV-012. |
| Street-level imagery near a point | `geo_streetlevel` | exists (MG.5c, GEO-017, §6.4) | yes | Mapillary (key-gated) by point; sends coordinates, no case media; images captured as evidence for side-by-side comparison. |
| Browse street view at a position | `geo_streetview` | exists (MG.5d, GEO-022, §6.2) | yes | A browser adapter on the warm, leased profiles (`ctx.browser`). The agent gives a position, heading, pitch and zoom (or a "walk": steps along the road with a heading sweep near a candidate); the adapter builds the viewer URL itself and screenshots the view, so navigation is deterministic and rounds and image tokens stay bounded. Google Maps Street View first; other web viewers (Yandex Panoramas, Apple Look Around where reachable on the web, Baidu, Kakao and Naver road views, Mapy.cz, KartaView) are later additions by selector file. Each view is evidence with source, panorama id, capture date, requested and actual position and heading; older capture dates feed `change_over_time`. Challenges and login walls go to the operator through the live view (UI-003), and in verification the operator can take over the same session. Sends coordinates, no case media. It is in the closed tool list in `geoint/vocab.py`. |
| Web search for a term | `web_search` | exists (MG.5e, GEO-023) | **once allowed** | A browser adapter on the warm profiles: search terms in (a name, a phrase, the text of a sign; optional region), ranked results out (title, address, snippet), with the results page captured as evidence (screenshot and HTML). One engine: DuckDuckGo's HTML results page ([11](11-data-sources.md)). With `read` set (up to 5), it also opens the first result pages and keeps the text each one shows as text evidence, so it is searchable and can go to entity extraction; a page it can't read (error status, challenge, download, no text) is reported and skipped. Pages read are written to the graph as a web result with the text as proof; results that were only listed are not. Sends the terms to a third party, so every run is noisy and it is an outside tool. Result links, redirects and anything a read page loads are refused when they point into the platform's own network ([06 §8](06-security-opsec.md)). |
| Reverse image search on a crop | `revimg_*` | exists | **once allowed** | Sends the crop to third parties; uses browser profiles. Its fused result pages feed leads (§4). |
| Terrain and skyline | `geo_terrain` | exists (MG.12b, GEO-028, §6.3) | yes | Skyline rendered from elevation tiles at a viewpoint (image and profile), optionally scored against a traced skyline, to test `viewpoint` constraints. Tiles only through `ctx.map_tile` (§6.3). |
| Weather on past days | `geo_weather` | W1.3 (GEO-025, §6.7) | yes | Open-Meteo's archive by place and dates: what the weather was each day, and which hours fit the sky, precipitation and ground a picture shows. Sends the place rounded to a hundredth of a degree and the dates, no case media. |
| Look-alike places and change from above | `geo_embed` | exists (W1.11, GEO-027, §6.6); run by hand, not yet in the agent's tool list | — | Places in an area that look like a picked patch, or that changed between two years, from public satellite embeddings. Sends no case media; the source sees which parts of its files are read. |
| Visual match against references | `geo_match` | MG.12a (GEO-020, should) | yes | Local feature matching between the subject or a crop and a reference view: OpenCV SIFT with a ratio test and RANSAC first, room for ALIKED + LightGlue through ONNX Runtime (SuperPoint's weights are excluded for their license). Output: inlier count, score and a side-by-side image as evidence. The agent's reference sweep fetches views at several headings around its top candidates through `geo_streetview` and `geo_streetlevel`. |
| Overhead imagery history | `geo_satellite_history` | exists (W1.9, GEO-005, §6.9) | yes | Dated overhead imagery at a point (Sentinel-2 through the source of `geo_cdse`), off until its account is set, for `time_range` and `change_over_time`. `geo_tiles` serves only the current basemap. |
| Learned location prior | `geo_prior` | **deferred** (GEO-018, MG.10) | — | A local GeoCLIP-family model. Deferred on 2026-12-18 (ADR-0032): it adds about 1 GB to the image and ranked below frontier models in a published test. Several skills in the private pack name it; MG.7a offers the agent only installed tools, and MG.14 cleans the pack. |

Only tools whose adapter is installed are described to the model; a tool call for anything else is dropped and logged in the trail (§4.3). The tool names come from the closed list in `heimdall.geoint.vocab`. A case investigation has a longer one, and runs only what its plan names (§4.8).

The "runs without asking" set is a config list (`HEIMDALL_GEOINT__AUTO_TOOLS`); anything sending case media to a third party is outside it by default. **Outside tools are approved once per investigation** (owner decision 2026-12-18): the first time the agent asks for one, the investigation waits for the operator to allow outside tools for this investigation, listing which tools and what they send. Once allowed, the agent calls them freely for the rest of that investigation, each call still a job with its evidence and the noisy badge. The approval is an `operator` step in the trail and is recorded on the investigation (`agent.outside_tools_allowed_at`); the operator can withdraw it at any time, and a new investigation asks again. Until it is given, only local tools run. The case's noisy-actions switch applies as it does elsewhere: with it off, outside tools aren't offered at all.

How the runtime applies it (MG.7a). A tool is *outside* when it isn't matched by `HEIMDALL_GEOINT__AUTO_TOOLS` (a JSON list of adapter names; a trailing `*` matches a prefix; the default is the "yes" rows of the table above), or when the adapter itself calls that input noisy (04 §3). The investigation's decision is `agent.outside_tools`:

| State | Offered to the agent | A call to an outside tool |
|-------|----------------------|---------------------------|
| `ask` (start, and after Withdraw) | yes, marked as needing approval | is held; the round's local calls run, then the investigation waits (`outside_tools`) with the held calls listed: tool, input and the agent's reason |
| `allowed` (operator pressed Allow) | yes | runs; held calls start at once |
| `declined` (operator pressed Resume or Next round instead of Allow) | no | held calls are refused, and the agent carries on with local tools; Allow is still there later |
| any, with the case's noisy actions off | no | refused |

Withdraw cancels outside tool jobs still in flight and returns to `ask`, so the next outside request waits again. Allow and Withdraw are `operator` steps (`outside_tools.allow`, `outside_tools.withdraw`) and audit entries.

**Calls that would send something of the case** (AI-013, U2a, [06 §10](06-security-opsec.md)). Beside the approval, the runtime compares the input of every call that leaves the machine with what is private in the case, also of tools that run without asking, such as `geo_nominatim`. A call with a match is held, the round's other calls run, and the investigation waits (`private_values`) with each held call and what it would send listed. When a call needs the approval too, that is asked for first.

- **Send it** (`POST .../held/release`) starts the call. The same details may then go to the same tool again.
- **Resume** or **Next round** goes on without the held calls: they get a `refused` result that names the kind of detail, not the detail. Outside tools stay as they are.
- What the operator wrote to this investigation, in a note or a clue, isn't held. So a name the agent is to look up is best given to it in a note.

### 6.1 How MG.5b built `geo_suncalc`

A local `tool` adapter (`geo_suncalc`): the NOAA solar calculator's algorithm (after Meeus), about 0.01° from NREL's SPA in elevation and 0.06° in azimuth, with standard atmospheric refraction. It opens no network connection and reads no file. Times must carry a timezone or offset and come back in UTC with the local apparent solar time beside them. A shadow bearing is the true-north bearing from an object's foot to its shadow's tip (the sun's azimuth plus 180°); a shadow ratio is shadow length over object height on level ground (elevation = atan(1/ratio)). Modes:

- **`position`**: azimuth, elevation, solar time, shadow bearing and ratio at a place and time; a `sun` constraint for that instant (none when the sun is down).
- **`times`**: at a place, scans `time_from`…`time_to` (at most `max_days`, 366) minute by minute for when the sun matched a shadow bearing or sun azimuth (± `azimuth_tolerance_deg`, 5°) and/or a shadow ratio (± `ratio_tolerance`, 10%) or sun elevation (± `elevation_tolerance_deg`, 2°). Each contiguous run of matching minutes is a window with its best-fitting minute; the best `max_windows` (50) are kept, each as a `sun` constraint with that window's `time_from`/`time_to`.
- **`latitudes`**: at a known instant, the latitudes where the sun stood at the measured elevation, as `lat_band` constraints: along one meridian when the longitude is given, otherwise the band covered by the circle of equal elevation around the subsolar point. With `local_noon` the instant is local apparent noon on the date given, and the bands are the two latitudes at the right zenith distance north and south of the sun.

The result carries a GeoJSON FeatureCollection for the map, each feature tagged with a `layer`: `sun_observer` (the place), `sun_azimuth` (a `line_km`, 5 km, great-circle line towards the sun, one per instant or window), `sun_latitude_band` (a meridian segment), `sun_circle` with `sun_circle_inner`/`sun_circle_outer` (the circle of equal elevation and its tolerance, split at the antimeridian) and `subsolar_point`. Nothing is captured or emitted to the graph.

### 6.2 Street view (`geo_streetview`)

Built in MG.5d ([04 §5.4a](04-adapter-spec.md)). A job like any other, so the operator can run it from the case as well as the agent.

**Input: numbers and one closed choice, nothing else.** `source` (`google`; a closed list that grows with the selector file), `lat`, `lon`, `heading` (0 to 360, default 0), `pitch` (-90 to 90, default 0), `zoom` (1 to 8; 1 is a 90° wide view, 2 about 53°, 8 about 14°). For a walk: `steps` (0 to 20, default 0), `step_m` (5 to 100, default 15), `bearing` (default: the heading) and `sweep`, the number of headings at each stop spread evenly around the circle starting at `heading` (1 to 8, default 1). No field takes text or an evidence hash, so no case media and no words from the case can reach the viewer; the only non-number the adapter ever puts in an address is a panorama id the viewer itself returned, and only if it is a plain token.

**A view.** The adapter opens the viewer address for the camera, waits until the viewer names a panorama, reads the capture date, hides everything on the page but the picture, and takes a screenshot once the picture has stopped changing. The result (`StreetView`) carries `found`, `stop`, the `requested` camera and `zoom`, the `actual` camera (the panorama's own position, and the heading and pitch the viewer reports), `fov`, `offset_m` (requested position to panorama), `pano_id`, `capture_date` (`YYYY-MM`), `contributed` (true for a visitor's photo sphere, whose position and date are the uploader's, not surveyed), the viewer `url` and `evidence_sha256`. The screenshot is one evidence item whose `transform` holds the same record (05 §1). Where the viewer has no panorama near the position, the result has `found: false` and there is no evidence.

**A walk.** Stop 0 is the requested position. Each step asks for the point `step_m` further along the current direction, measured from the last panorama's own position; the viewer snaps that to the nearest panorama, and the direction for the next step becomes the direction actually travelled (so the walk follows a bending road), unless that would be a turn of more than 100°, which is a snap onto a side road and is ignored. A step that lands on a panorama already visited, or on none, is tried once more at twice the distance; if that fails too the walk ends ("the road ended"). At each new stop every heading of the sweep is looked at on that same panorama.

**Bounds.** A walk never takes more steps than asked nor more than `max_steps` (12), and a run never loads more than `max_loads` (40) viewer pages, counting views, sweeps and retried steps (`HEIMDALL_ADAPTER__GEO_STREETVIEW__MAX_STEPS` / `__MAX_LOADS`). Each page takes one rate-limit token (11: one per 4 s). So a call costs the agent at most 40 images, and usually asks for far fewer: a single look, a 4-heading sweep at a candidate, or a short walk with one heading.

**For the agent (MG.7b).** Compare views against the subject; `capture_date` and a second look at the same place feed `change_over_time`; `offset_m` says how far the nearest coverage is from the candidate, and `found: false` is itself information (no coverage there).

### 6.3 Terrain and skyline (`geo_terrain`, GEO-028)

For testing a `mountain_skyline` clue against real terrain. It sends no case media anywhere: the elevation source sees only which tiles are asked for.

- **Input.** `viewpoints` (1 to 8): each a point, an optional `heading` (degrees clockwise from north; without one the full circle is rendered) and an optional label. Shared by all of them: `fov` (horizontal field of view, default 60°), `eye_height_m` (above the ground, default 2), `max_distance_km` (default 60, at most 200), `floor_at_sea_level` (default on: the source's sea-floor depths count as sea) and `source` (default: the adapter's configured elevation source, `terrain`). Optionally a `trace`: the skyline as the picture shows it, as `[x, y]` points each 0..1 from the picture's top-left corner, with the picture's `aspect` (width / height), a `heading_tolerance` (default ±10°) and a `fov_tolerance` (default 0; 0.2 tries fields of view ±20%).
- **How the skyline is computed** (`skyline.rs`, pure). A ray leaves the viewpoint along each azimuth (one per image column, at most 2,048; 0.05° apart when the view is narrow enough). Along it the terrain height is read from the elevation tiles (bilinear) every 20 m at first, then every 0.4% of the distance. Each sample's elevation angle above the observer's horizontal is taken on a sphere with standard refraction (effective radius R / (1 − 0.13)), so far terrain sinks and can go under the horizon. The largest angle on the ray is the skyline there. The observer stands on the model's ground at the point plus the eye height.
- **Tiles.** Only through `ctx.map_tile`, from an imagery source whose `encoding` is `terrarium` or `mapbox` (11, `HEIMDALL_MAP__IMAGERY`): the tile service's cache, egress route and rate limit. Such a source isn't offered to the map as a layer and is never the default imagery source. A view uses the deepest zoom (at most `max_zoom`, 14) at which it needs no more than `max_tiles` (64) tiles, so the model's ground resolution falls as `max_distance_km` grows: under 10 m per pixel for a 5 km view and about 100 m for a full circle of 60 km at mid latitudes. A tile the source doesn't have counts as sea level. JPEG tiles are refused (lossy tiles give wrong heights).
- **Output.** One `Skyline` result per viewpoint, and one PNG evidence item each: the view with equal angles per pixel both ways, terrain shaded by distance (farther is lighter), ridge lines where the distance jumps, an azimuth scale underneath, and the trace in red when there is one. The evidence `transform` (`op: terrain_skyline`) lists every tile with its URL and fetch time, the zoom, the viewpoint and the view's angular extent, so a pixel maps back to a direction. The result carries the `profile` (about 360 rows of azimuth, elevation angle, distance and height of the skyline point), the ground and eye heights, the highest point of the skyline, and the image's extent.
- **Scoring a trace.** The trace's points become angles from the optical axis (a level pinhole camera up to 120° of field of view, a panorama with azimuth linear in x above that). It is slid along each viewpoint's skyline in steps of the skyline's own spacing, within the heading tolerance, or all the way round when the heading is unknown. At each position the trace may sit higher or lower as a whole, because the camera's pitch is unknown; what counts is the root-mean-square distance that remains, in degrees (`rmse_deg`). Each viewpoint's `match` gives its best position: `rank` (1 = smallest `rmse_deg`), `heading` (the camera heading that fits), `vertical_offset_deg` (roughly the pitch), `fov`, and `score` = 1 − rmse / the trace's own relief, clipped to 0..1. A flat trace fits everywhere and scores 0. The best viewpoint and its fitted heading are what a `viewpoint` constraint is made from.
- **Limits.** The model is bare earth: no buildings or trees, so it suits mountain and hill skylines, not city ones. Roll isn't fitted. Close relief (the first few hundred metres) is only as good as the model's resolution at the chosen range.

### 6.4 Street-level photos (`geo_streetlevel`, GEO-017)

Photos other people took near a point, from Mapillary. Where `geo_streetview` looks at one viewer's panorama from a chosen direction, this lists what exists around a place, with dates, and keeps the nearest photos. It is off until `HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN` is set ([10 §2](10-runbook.md)).

- **Input: numbers only.** `latitude` (±85), `longitude`, `radius_m` (1 to 1,000, default 50), `max_results` (1 to 100, default 20), `capture` (0 to 20, default 4), and optionally `heading` with `heading_tolerance` (default ±45°) to keep only photos looking that way. A 360° photo looks every way and always counts; a photo without a known direction is left out once a heading is given.
- **Output.** One `StreetLevelImage` per photo, nearest first: `id`, `lat`/`lon`, `distance_m`, `compass_angle`, `captured_at` (UTC), `is_pano`, `camera_type`, the original's `width`/`height`, `sequence` (the drive it belongs to), `creator`, the photo's `url`. Mapillary corrects many positions and directions by matching neighbouring photos; `position_from` and `compass_from` say `computed` or `original`. An unknown direction or date is null.
- **Evidence.** The search answer (JSON), and the first `capture` listed photos: 2,048 px wide, or the original size for a 360° photo, whose pixels are spread over the full circle. The photo's `transform` (`op: street_level_image`) holds the same record, the point asked for, the search answer's hash and where the picture came from. A photo that can't be fetched is still listed, with `capture_error`; when the quota runs out, so are the photos after it.
- **Nearest means nearest.** Mapillary cuts a full answer short in no stated order. A search that comes back full, or is refused as too big, is repeated over half the radius (at most five times) until one is complete. The run's summary says beyond which distance the list may have gaps.
- **For the agent.** No photos near a place is weak evidence: coverage is patchy. Several `captured_at` dates at one spot feed `change_over_time`.

### 6.5 Satellite scenes (`geo_cdse`, GEO-004)

Dated pictures of a place from above, from the Copernicus Data Space Ecosystem: Sentinel-2 (optical, every few days, 10 m a pixel) and Sentinel-1 (radar, through cloud and at night). At 10 m a field, a runway, a large building or a burn scar shows; a car or a house doesn't. It is run as a job; the agent gets it through `geo_satellite_history` (§6.9), which builds on it. Nothing goes to the graph.

- **Search** (`mode: search`, the default; no account needed). An area as `bbox` or `polygon` (GeoJSON), `date_from` and `date_to` (both days included, UTC), `satellite` (`sentinel-2`, the default, `sentinel-1` or `both`), `max_cloud` (default 30%, optical only) and `max_results` (default 50, at most 200, per satellite). Each scene is one `SentinelScene` result, newest first: its `id`, `acquired_at`, `cloud_cover` of the whole scene (not of the area), `coverage` (the share of the area it covers), footprint, orbit, and for radar the mode and polarisations. The catalogue's answers are evidence.
- **Render** (`mode: render`; needs the account of [10 §2](10-runbook.md#2-first-time-setup)). A `scene_id` from a search and the area, optionally `style` and `resolution_m`. Without a resolution it takes the scene's own, or as coarse a one as keeps the longest side within `max_px` (2,048). Anything that can be refused is refused before Sentinel Hub is asked, because a picture costs quota.

  | Style | For | Shows |
  |-------|-----|-------|
  | `true_color` | Sentinel-2 (default) | What the eye would see |
  | `false_color` | Sentinel-2 | Near infrared as red: living plants bright red |
  | `swir` | Sentinel-2 | Fires and burnt ground, through thin smoke (20 m) |
  | `radar` | Sentinel-1 with two polarisations (default) | Buildings and ships bright, open water dark |
  | `radar_gray` | Sentinel-1 (default with one) | One polarisation in grey |

- **Evidence.** A render captures the scene's catalogue entry and the PNG. The PNG's `transform` (`op: sentinel_render`) holds the whole request with its script, the scene and its entry's hash, the `bbox`, the `corners`, the ground resolution and the processing units it cost, so the picture can be made again and laid on a map. The `SentinelRender` result repeats `corners` in the order MapLibre's image source takes them. Pixels without data are transparent; `data_share` says how much has data.
- **Which scene is drawn.** Sentinel Hub picks data by time, not by name, so a render asks for the minutes the scene was taken in, which hold no other pass. Neighbouring tiles of the same pass fill the rest of the area.
- **As a tile source.** Every result has a `tile_url`: that scene as a tile address for `HEIMDALL_MAP__IMAGERY` (§8), with `<INSTANCE_ID>` and `<LAYER>` to be replaced by the operator's own Sentinel Hub configuration ([10 §2](10-runbook.md#2-first-time-setup)). The tile service then fetches, limits and caches it like any imagery source, and `geo_tiles` can capture it. The instance id is part of each tile's address and so of the evidence of a captured tile.

### 6.6 Look-alike places and change from above (`geo_embed`, GEO-027)

For "where else in this region is there a site like this one?" and "what was built or cleared here between these years?". The AlphaEarth Foundations dataset describes every 10 m of land by 64 numbers per year; places that look and behave alike have numbers that point the same way. It is run as a job; nothing goes to the graph. How it reads the files, and why, is in [ADR-0037](adr/0037-overhead-search-reads-public-embeddings-by-range.md).

- **Input.** The area as `west`, `south`, `east`, `north` (at most 10,000 km², not across the antimeridian; a long thin strip is refused sooner, because its search grid may hold at most 20 million cells) and a `year` (2017 on). `mode: similar` (the default) takes the middle of the patch, `patch_latitude` and `patch_longitude`, which may lie outside the area. `mode: change` takes `compare_year`. Both take `size_m` (default 100): the side of the square that is compared, about the size of the thing looked for. `resolution_m` (10, 20, 40, …) is the step of the search; left out, it is as fine as the area allows. `max_results` is 20 by default and at most 100.
- **Score.** For `similar`, the cosine between the mean of the patch and the mean of the square around each step: 1 looks the same, 0 is unrelated. For `change`, 1 minus the cosine between the two years: 0 looks the same. What counts as high depends on the landscape (in farmland half the area can score 0.6 against a field), so every result gives the area's median and the place's percentile.
- **Places.** A place is its best step and everything joined to it that scores at least half way from the median, with its `area_km2`; so a large site is one place. The place the patch lies in isn't listed.
- **Output.** One `OverheadLayer` result (the scale, median, share of the area with data, attribution, and `corners` in the order MapLibre's image source takes them), one `OverheadMatch` per place, best first, and one PNG evidence item: the heat layer. Its `transform` (`op: overhead_embedding`) names every file read with its version and a hash of the bytes used, so the search can be repeated and checked. The job page lays the layer on the map with the places beside it.
- **Limits.** 10 m a pixel and a whole year in one description: good for solar farms, quarries, airfields, large buildings, clearings and kinds of farmland, not for vehicles, single houses or a date. A match is a lead to compare on imagery, not a finding.

### 6.7 Past weather and when it was taken (`geo_weather`, `geo_chronolocate`, GEO-025)

Two adapters in one crate, `heimdall-adapter-geo-weather`, on one source (11, Open-Meteo's archive).

**What a picture shows** (`seen`) is said in four words, each optional: `sky` (`clear`, `partly_cloudy`, `overcast`), `precipitation` (`none`, `rain`, `snow`), `ground` (`dry`, `wet`, `snow`) and `sun_out` (true when something casts a shadow). A `weather_season` clue gives them under the same keys in its `value`; other keys are for people to read.

**Which hours fit.** The archive is a model on a grid of 9 to 25 km, so an hour is ruled out only when it clearly disagrees, the hour before or after may match in its place, and an hour without data is kept and counted. "Clouds" are low and middle clouds, because high ones can pass for a clear sky.

| Seen | An hour fits when |
|------|-------------------|
| `clear` | clouds cover at most 40% |
| `partly_cloudy` | the whole sky is at least 10% covered, high clouds included, and clouds cover at most 95% |
| `overcast` | the whole sky is at least 70% covered, high clouds included |
| `sun_out` | clouds cover at most 90% |
| `none` falling | at most 0.5 mm fell (models drizzle) |
| `rain`, `snow` | at least 0.1 mm of rain, or 0.1 cm of snow, fell |
| `dry` ground | at most 1 mm fell in the hour and the three before, and no more than 10 cm of snow lies (the model overstates it) |
| `wet` ground | at least 0.2 mm fell from six hours before to one after, or at least 1 cm of snow lies |
| `snow` on the ground | at least 1 cm of snow lies, or at least 0.1 cm fell in the day before |

**`geo_weather`** takes a place, `date_from` and `date_to` (at most 366 days) and optionally `seen`. The result (`WeatherHistory`) has the weather by day (UTC), and with `seen` the days and windows that fit; the archive's answer is evidence. Lists are cut (14 days, 20 windows) and the totals say so. Nothing goes to the graph.

**`geo_chronolocate`** answers "when was this taken" for a confirmed location. The operator starts it with **Work out when it was taken** on the confirmed candidate, or through the route in 07 §2; the agent isn't offered it, because it writes to the graph. The route gathers the input:

- the media's time claims from the timeline ([03 §7](03-data-model.md#7-time-claims)): when Heimdall saved it, the upload, the earliest copies reverse search found, the dates of accepted clues. The file's own date and the dates of street and satellite pictures are compared with the outcome and set no limit; what a dated picture shows does, as a `change_over_time` clue with a `time_range`;
- the `sun` constraints and the weather of accepted clues, or the weather in the request. What the agent only proposed has no say (AI-001).

It then narrows the time left, one thing after the other: the claims from the most trusted to the least, the shadows, the weather. What would leave no time at all is `set_aside`, not used and named; the others are `narrowed` or `fits`. Shadows imply `sun_out`. Shadows and weather are checked back from the latest possible time over at most 1,096 days (`max_days`); when the claims allow an earlier time than that, the start stays open and the result says what was `searched`.

The result (`Chronolocation`) has the `time_range` from the first to the last possible moment, the windows left inside it (often a few minutes on each of several days), every claim, shadow and the weather with its effect and evidence, and `trust`, the least among what narrowed the time. The whole working is captured as a JSON report derived from the media, whose `transform` lists the evidence it rests on. The finding is `timeRange` on the location's `HdGeolocation` (03 §2), citing that report, with confidence 0.95, 0.8 or 0.5 for high, medium or low trust. A second run, after another clue was accepted, adds its own.

### 6.8 Feature search over a country (`geo_overture`, GEO-029)

Finds features of one kind near others over a whole country ("rail bridges over 100 m that cross a river in Germany"), so a `near_feature` constraint can narrow the map before there is a region to look at. How it reads the data, and why: [ADR-0051](adr/0051-country-wide-search-reads-overture-files-by-range.md).

- **Input.** `constraint` (a `near_feature` constraint in OpenStreetMap tags, as `geo_overpass` takes it), one of `country` (ISO 3166-1 alpha-2, land and territorial waters), `bbox` or `polygon`, and optionally `min_length_m` (of the feature searched for) and `max_results` (default 100, at most 500).
- **Tags.** Roads and railways (with `bridge`, `tunnel` and kinds of service), water, land use, infrastructure such as power towers and piers, buildings by kind, and common points of interest. A tag Overture doesn't carry is refused with what can be asked for instead. `railway=rail` leaves out abandoned, disused and unfinished lines; a line Overture files as `unknown` may still be only planned.
- **Output.** One `OvertureHit` per place, those nearest to the other features first, then the longest: a point on the feature, `radius_m` (the constraint's distance), name, kind, `length_m`, the features beside it with their distances, how many other matches lie at the same place (`also`: a second track), and the object on openstreetmap.org. A bridge mapped in several parts is measured end to end.
- **Evidence.** One GeoJSON file with every hit, also those beyond `max_results` (up to 10,000 points, after which the answer counts as incomplete), the area searched, the release, and each file read with its bytes. This file is what the solver reads.
- **On the map.** The workbench draws the listed hits in the same layer as `geo_overpass`'s, with name, kind and length.
- **Complete or not.** The summary says when the list isn't full. The solver then uses the hits to support candidates and rules nothing out. Points of interest are never complete, nor is a search with `min_length_m`: Overture's lines can be cut or missing.
- **Cost.** Luxembourg takes 82 MB, Germany 2.5 GB, the United States 10.3 GB for the example above. A search over `HEIMDALL_ADAPTER__GEO_OVERTURE__MAX_READ_MB` stops with the amount it needs: take a smaller area or a rarer feature. Up to `CACHE_MB` (2,048) stays on the evidence volume for the next search; `RELEASE` pins a data release instead of the newest.

### 6.9 Satellite pictures over time, and before and after (GEO-005)

**`geo_satellite_history`** draws one place at several dates. It has the source, limits and account of `geo_cdse` (§6.5) and reads that adapter's variables, so the account is set once.

- **Input.** The place: `latitude`, `longitude` and `size_m` (the side of a square, default 5,000), or a `bbox`. The dates: `date_from` and `date_to` (left out: today) with `pictures` (default 4, at most 6) and `max_cloud` (default 30%, of the whole scene), or `scene_ids` a search returned. Optionally a `style` of §6.5.
- **Which scenes.** The range is split into as many equal parts as pictures. Each part gives its clearest Sentinel-2 scene that covers the whole place, or the one that covers most of it. A part without one is named in the summary. Cloud is counted over the whole scene, about 110 km across, so a clear scene can still have a cloud over the place.
- **Output.** One `SentinelRender` per picture, oldest first, with the evidence of §6.5. All have the same frame, so any two can be laid over each other.
- **Cost.** A picture of 500 × 500 px is about 1 processing unit. When Sentinel Hub fails after the first picture, the run keeps what it has and says where it stopped.

**`geo_compare`** saves two of these pictures as one. It takes `before_sha256` and `after_sha256`, in either order, and reads the date, scene and area from what was recorded when they were captured. Both must show the same area at different times. The result, `SatelliteComparison`, is a PNG with the pictures side by side under their dates (UTC); its `transform` (`op: satellite_comparison`) names both by hash with their scenes, credit and area. It is local, not one of the agent's tools, and writes nothing to the graph.

**On the job page** ([12 §8](12-ui-design.md)):
- A history opens with its oldest and newest picture under a divider to swipe, or side by side, up to 4×. **Save comparison** starts `geo_compare`, whose page shows the saved pair in the same view.
- A `geo_cdse` search lists its scenes, each pass once. Up to six can be drawn over the searched area, as a history.

### 6.10 What changed between two satellite pictures (`ai_scene_change`, GEO-031)

The case's vision model compares two pictures that `geo_cdse` or `geo_satellite_history` drew of one area in one style, and says what is different on the ground and where. It is run as a job, isn't one of the agent's tools, captures nothing and writes nothing to the graph. The site watch ([§6.11](#611-watching-a-place-site_watch-geo-031)) runs it for each new scene.

- **Input.** `before_sha256` and `after_sha256`, in either order. Date, area and scale come from what was recorded when the pictures were captured. Pictures of another area, of the same moment or in another style are refused before the model is asked.
- **Output.** One `SceneChange` with a `verdict`:

  | Verdict | Means |
  |---------|-------|
  | `changed` | At least one change on the ground that the model is at least 50% sure of (`sure`) |
  | `no_visible_change` | Most of the ground could be compared, and nothing large enough to see is different |
  | `cant_tell` | Cloud, missing data or doubt; not an all-clear |

  Each of the `changes` says what the earlier and the later picture show there, with its `box` as fractions of the picture, its `bbox` on the map, its size in metres, a kind and the model's confidence. `before` and `after` name the two pictures by hash with their scene, date and credit. `not_counted` lists differences that are only season, light, weather or tide, `hidden` what one picture doesn't show, and `hidden_share` how much of the place that is.
- **What is checked.** A change without words for both pictures, without a box inside them, over ground one of them has no data of, or over identical pixels is dropped and listed in `dropped`. An answer that loses its changes this way, or gives an all-clear with more than half of the place hidden (`max_hidden`), becomes `cant_tell`, and `verdict_note` says why.
- **What the model is told.** The two dates, the latitude to the degree (for the season), the style, and the finest detail on the ground: 10 m for Sentinel-2 and Sentinel-1, 20 m for `swir`, coarser for a picture of a wide area. Buildings, earthworks, clearings and large ships show at that size; cars and single houses don't. It isn't told where the place is.
- **What it sees.** Both pictures at one size, small ones enlarged, brightened by one curve. The evidence stays as it was.
- **Cost.** One call with two pictures. None when the two have almost no ground in common.

### 6.11 Watching a place (`site_watch`, GEO-031)

"Watch this place" on the case map makes two things that also work on their own: a monitor on `geo_cdse` (CORE-008) and a rule on that monitor (CORE-016) that starts the recipe `site_watch` with the time of each new picture. Sentinel-2 only: `ai_scene_change` compares optical pictures.

- **The monitor.** Each check searches the last 30 days up to today, with at most 60% cloud over the whole scene, 110 km across, when made from the map. One pass over the place is one result, however many tiles it comes as and however often it is processed again. A picture that reaches the catalogue late is news if it was taken at most 14 days before the last good check.
- **The recipe.** It finds the new scene, draws it and the last clear one over the place on one frame (`geo_satellite_history`, which needs the Copernicus account), and has them compared (§6.10).
- **The last clear picture.** After a comparison it is the new picture of that one, unless more than 20% of the place was hidden in it or the verdict was `cant_tell`; then it stays what it was. So a cloudy day is never what the next picture is compared with, and what changed under the clouds is found by the next clear one. A place without an earlier comparison takes the newest scene of the 90 days before with at most 20% cloud that covers the whole place. Comparisons count as earlier ones when box and style are the same.
- **What the operator hears.** A new picture alone is no news: while the rule is on, the monitor's alert is raised as seen, so it is neither in the inbox nor pushed. When the recipe ends, its verdict goes on that alert (`look`, [03 §4](03-data-model.md)). `changed` brings it up as new and pushes it. So does a picture that couldn't be compared, as a warning with the reason. `no_visible_change`, `cant_tell` and "nothing clear to compare it with yet" stay seen and are listed under the monitor. When the rule reaches its limit for the day, the rule's own alert says so, and an alert the rule can take no time from comes up as new.
- **Known.** A change seen through part of the clouds can be told twice, because the next picture is compared with the same earlier one. Several passes found by one check are compared once, with the newest. With the rule off or deleted, every new picture is an alert.
- **From outside.** An AI assistant connected over MCP is neither offered this recipe nor can it start it, because it spends the operator's AI budget ([06 §12](06-security-opsec.md)).
- **Cost.** Two pictures at Sentinel Hub and one call to the model for each new picture. The map's form sets what a comparison may cost ($0.50 unless changed) and allows four a day.

## 7. Data model

New schema `geoint` (migration `0010`, renumbered if another PR takes it first). Full columns in [03 §4](03-data-model.md#geoint-geolocation-workbench).

```
investigation(id, case_id, subject_sha256, subject_kind ['image'|'frame'|'video'|'goal'|'text'], goal null, title, status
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

Migration `0012` (MG.7a) adds `investigation.agent` (the runtime's state, §4.2), the `runtime` step kind, and `jobs.job.investigation_id` (set on the round and tool jobs the runtime starts; null on every other job).

Why tables and not graph statements: clues and candidates are workflow state with geometry, elimination and many throwaway proposals; the graph holds findings. The confirmed result *is* a finding, so it goes to the graph:

- **On confirm** the API (as the operator, origin `operator`) writes an `HdGeolocation` entity (`subject` → the media entity, `latitude`, `longitude`, `accuracyM`, `method` = "agent-assisted", or "manual" when no AI clue or candidate was involved, `investigation`, `confirmedAt`) citing the manifest of the verification bundle (§7.1), or the subject itself when confirmed without one. The media entity is the case's entity whose `contentHash` is the subject's SHA-256, created as the operator's `Image`/`Video` when there is none. The coordinates live on the `HdGeolocation`, linked from the media entity (`geolocations`); FtM's media schemata have no coordinates of their own. A point candidate gives its point and radius; an area gives its centroid and the distance to its farthest point. Its strong identifier is (subject, investigation). It shows on the case Map tab (GEO-003) and in the graph.
- **Implementation (MG.2):** `heimdall-geoint` holds the models and the service, `heimdall-geoint-types` the vocabulary (clue types, constraint kinds and their value shapes, GeoJSON checks). The API routes are in 07 §2. `ai` adapters read an investigation with `ctx.read_geoint(id)` and write with `ctx.geoint` (`add_clues`, `add_candidates`, `score_candidates`, `add_step`, `update`), each call streaming a `geoint` run event (04 §3).
- **Implementation (MG.6):** `heimdall-solver` and its `data/` (§4.1), with `heimdall-geoint`'s `resolve` called from the writes above. The solver's pass replaces what `ctx.geoint.score_candidates` wrote, so the agent proposes candidates with `supports`, `contradicts` and its own confidence and leaves scoring to the solver.
- **Implementation (MG.7a):** `heimdall-agent` is the runtime and its rules (it needs the job service, so it sits above `heimdall-jobs`), and `heimdall-geoint-types` has the shapes (`AgentState`, `ToolRequest`, `ToolBox`, `ToolResult`). `ctx.geoint` gains `tools` and `finish_round`, and `ai` adapters get `ctx.skills`.

### 7.1 The verification bundle

`POST /api/geoint/candidates/{id}/confirm-with-bundle` (`heimdall-geoint`, `bundle`) confirms a candidate together with what the operator checked it against. The operator marks a region of the subject and of the reference, picks the reference (a tool's street view or satellite picture, or any other image of the case) and may write what matches. The items and the manifest are in [05 §2](05-evidence-spec.md#2-capture-rules) rule 9. For a video the operator picks one of its opened frames (`subject_frame_sha256`); the crop is derived from it, and the manifest names it as `subject_frame` beside the video.

- **Order of work.** The pictures are decoded and drawn first, without a lock. One transaction then locks the investigation, checks that the candidate can still be confirmed, captures the parts and the manifest, and confirms the candidate citing the manifest. If any of it fails, nothing is confirmed.
- **The marks.** A place that has clues needs a mark on each of them first (§11.3); the route answers 409 until then. The manifest lists the marks. The older `confirm` doesn't ask.
- **What can't be made is named, not fatal.** No reference, a video of which no frame was chosen, or a picture that can't be decoded leaves that part out, with the reason in the manifest's `left_out` and in the reply.
- **The trail** in the bundle ends before the confirmation: the confirming step names the bundle, so the bundle can't hold it.
- The older `confirm` route stays, for a location confirmed without a bundle.

## 8. Map

The workbench needs a map before M5's collectors exist, so the shared map layer moves forward into MG.4 and M5 builds on it.

- **MapLibre GL** in `frontend/src/features/map/`, styled from the theme tokens at runtime like the graph.
- **The UI makes no third-party requests** (12 §10). Tiles come from the API:
  - **Vector basemap**: a local Protomaps `.pmtiles` extract on the blob volume, served by the API with range requests. The worker installs the world by itself; `heimdall map fetch-basemap` adds an area at street level. Works offline.
  - **Streets and satellite as you look around** (§8.2): on by default, loaded by the worker an area at a time with decoy areas, and kept.
  - **Imagery** (optional): a configured XYZ imagery source fetched by the **tile service** in the worker through `core.egress`, cached on disk, and served by the API from the cache. The API itself still never calls out ([ADR-0030](adr/0030-agent-in-the-loop-geolocation.md) explains the split). A Sentinel scene found by `geo_cdse` plugs in as another source (§6.5).
- Layers in the workbench: candidates (ranked, with their state marks, leads marked), the solver's candidate space (shaded; eliminated area dimmed), Overpass hits, the sun-azimuth line, street-level and street view points (and the prior heatmap if GEO-018 returns).

### 8.1 How MG.4 built it

- **Map directory** `Settings.map_dir` (`HEIMDALL_MAP__DIR`, default `/evidence/map`, not evidence): `basemap.pmtiles`, `basemap.json` (source URL, build, area, zooms, tile count, SHA-256, when), `assets/fonts/<stack>/<range>.pbf`, `assets/sprites/<flavor>[@2x].json|png`, and the imagery cache `tiles/<source>/<z>/<x>/<y>` (with `<y>.absent` for a 404).
- **`heimdall map fetch-basemap [--bbox w,s,e,n]`** (`heimdall-maps`): picks the newest build from the Protomaps build list (or `--url`), reads its header and root directory, fetches only the leaf directories that hold wanted tiles, then the tile data in merged ranges (gaps ≤ 64 KiB, requests ≤ 8 MiB), and writes a new PMTiles v3 archive with the source's tile bytes unchanged: the whole world to `world_zoom` (6) and the bbox to `max_zoom` (15). Over `max_tiles` (400,000) it refuses before downloading anything. Then it fetches label glyphs for `fontstacks` and sprites for `sprites` from the Protomaps assets repository. All through `map.route` (default `vpn`), failing closed when the route is down; internal URLs are refused. The new files replace the old ones only when complete.
- **API** (`/api/map/*`, 07 §2): `config`, the archive with range requests, glyphs, sprites, and imagery tiles. All need the session.
- **Tile service** (`heimdall-maps`): `TileService` serves from the cache or fetches the tile through the source's route, after a token from the source's Redis bucket (`tiles:<name>`), and caches it. Only PNG, JPEG and WebP up to `max_bytes` are kept; 404 is remembered as "no tile". A cached tile is fetched again after `refresh_days`. The default worker runs it; on a cache miss the API asks for the tile (concurrent misses share one fetch) and waits up to `map.tile_wait_s` (20 s).
- **`ctx.map_tile`** gives adapters the same service, and **`geo_tiles`** captures a `span`×`span` mosaic around a point as PNG evidence whose `transform` lists each tile's URL and fetch time, the zoom, the extent and the point's pixel position. It emits nothing to the graph.
- **Frontend** (`frontend/src/features/map/`): `MapView` (MapLibre GL 6 with the `pmtiles` protocol; the worker script is bundled and served same-origin, so the CSP needs no `blob:`), `buildStyle` (Protomaps' light or dark layers with surfaces and labels from the theme tokens; imagery between the basemap's fills and its labels; labels dropped when no fonts were fetched; an `overlay` GeoJSON source for points, lines and areas whose features style themselves through their properties (`color`, `fillOpacity`, `lineWidth`, `lineOpacity`, `radius`, `strokeColor`, `strokeWidth`; `mover`, `heading` and `label` make a point an aircraft that points where it flies); `MapView` reports clicks with the overlay features under them, and through `onViewChange` what part of the world it shows), and a **Map** page in the sidebar with a layer switch. Without a basemap or imagery the page says how to fetch it.

### 8.2 The map loads as you look around

Decided in [ADR-0076](adr/0076-the-map-is-streamed-by-area-with-fixed-decoys.md); `cover.rs`, `decoys.rs`, `flights.rs`, `streets.rs` and `streaming.rs` in `heimdall-maps`.

- **On or off:** `map.stream` (default on), and the choice in **Settings, Maps** goes before it (`streaming.json` in the map directory; a file that can't be read means off). Off, nothing is fetched and only what was downloaded is shown, with the areas that were kept left on disk.
- **The world map installs itself:** the default worker fetches the world to `world_zoom` with fonts and sprites when there is none, one worker at a time, and tries again after 1 to 15 minutes when it fails. The map page and Settings say that it is on its way, or why not. An extract the operator fetched is never replaced.
- **What is asked for in place of a tile:**

| Wanted | Fetched | Decoys |
|---|---|---|
| Street tile, zoom 0 to 6 | nothing: the installed world map has it | none |
| Street tile, zoom 7 to 10 | its whole zoom-7 square at that zoom | three |
| Street tile, zoom 11 to 15 | its whole zoom-10 block at that zoom | three |
| Satellite tile (or a source with `cover`), zoom 0 to 4 | the whole world at that zoom | none |
| zoom 5 and 6 | nothing: the map draws them from zoom 4 | none |
| zoom 7 and deeper | its zoom-7 square, from zoom 10 a block of 8 by 8 tiles | three |

- **The three decoys** are the block moved by whole zoom-7 squares. The distances are drawn when a region is first looked at (four points within 6 by 6 squares, one of them the place, on the same kind of land, populated, thinly populated or sea, where that can be had), kept in `decoys.json`, and used for everything within 8 squares of what was looked at there. They are the same at every zoom, so a view, a zoom in and a pan look the same at all four places. The order is random.
- **What the provider can still tell:** the rough region, the zoom, the time, and that one of four places was looked at. An empty area is a less likely target than a city. Panning from one region into another that was looked at before shows a seam at the real place only. For a place that must not be hinted at, turn streaming off and fetch a large area with `fetch-basemap`.
- **Kept:** the wanted block under `streets/`, up to `street_cache_gb` (5) and for `street_refresh_days` (180), or in the tile cache. Decoys are fetched whole and dropped: a decoy that was kept would not be asked for when it is looked at, and that would tell it apart.
- **Failures:** each part is tried again by the worker, wanted or not. If one still fails, nothing of the block is kept, and the next try asks for all of it with its decoys.
- **Waiting:** two blocks with their decoys at a time, each once. A tile that isn't there yet is a 202 with `Retry-After`; the map's `area://` protocol asks again and the map says "Loading this area…". A failure is shown on the map and tried again after 15 seconds.
- **Not covered:** imagery and elevation sources of the operator without `cover: true`, which `geo_tiles` and `geo_terrain` ask for single tiles, and everything the other tools look up.

## 9. Security and OPSEC

- Images sent to a model are re-encoded from pixels (no EXIF, XMP, ICC, thumbnails), downscaled to the model's limit, and only the subject or its crops are sent. The original evidence never changes.
- The case's `llm_policy` governs images exactly as text: `hosted` (Claude), `local_only` (the Ollama vision model in `HEIMDALL_AI__OLLAMA_VISION_MODEL`), `disabled` (the workbench still works by hand: clues, Overpass, sun, map, confirm).
- Tool calls that send case media off the machine are gated (§6) and carry the noisy badge.
- Skill files and reference tables are checked by the secret guard like prompts; no keys in skills.
- Imagery and elevation tile requests show the tile host which area is being looked at. They leave through each source's egress route (default `vpn`) from the worker, never from the browser or the API, and the cache means an area is fetched once. A streamed map asks for whole areas and decoys instead, which leaves the host the rough region and four candidates (§8.2). The basemap extract's range requests show the build host the `--bbox`, once.

## 10. Evaluation (GEO-021)

The harness lives in this repository; the photos live outside it (ADR-0032).

- **Harness** (MG.11a): `heimdall geoint-eval --corpus DIR`, in the `geoint_eval` module of `heimdall-ai-eval`. For each photo it opens a case and an investigation that don't name it, in a scratch database, and runs the full loop on autopilot with a fixed budget (`--max-rounds`, `--max-tool-calls`, `--max-input-tokens`): the real agent runtime, runner, solver and local tools (crops, OCR, metadata, sun). It reports the share within 1 km, 25 km, 200 km, 750 km and 2,500 km, country accuracy, rounds, tokens and cost per photo solved. Metrics, gate and baseline are in [08 §6.1](08-test-plan.md): a skill, prompt or model change must not lower the baseline.
- **Recorded calls**: every tool run that leaves the machine is answered from `fixtures/<id>/`, one JSON file per call (`<adapter>-<hash of adapter and input>.json`: input, results, evidence), with the captured bytes in `blobs/<sha256>`. A call without a recording fails as a source that is down, and is counted. `--record` runs such calls for real, on the routes set in Settings, and records those that succeeded or were refused for their input; a timeout or a blocked source isn't recorded. A tool that needs a key is on offer in a replay when the corpus has recordings of it. Outside tools (§6) are offered only with `--allow-outside-tools`.
- **Records**: each photo's run is kept whole in `<id>.json`, by default under `records/<start time>/` in the corpus (`--records DIR` for another place, `--no-records` for none): the photo's line of the report, the investigation with every step (the model's reasoning, tool results, challenges, scores), each model call with its tokens and cost, each adapter run, and a session's messages. The scratch database is dropped after a run, so this is what a wrong answer is traced with. A run that failed has one too. The records show where the photos were taken, and a session's hold the text of the skills it read, so they stay with the corpus and never enter this repository.
- **Switches**: `--no-leads` and `--no-challenge` turn off `ai_geolocate`'s `leads` and `challenge` (MG.7c), `--no-match` takes `geo_match` away (MG.12a), so each can be measured against the baseline. A build without the part refuses its switch.
- **Rounds or session** (U1c): `HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE=session` in the harness's environment runs every photo as a session (§4.7), within the session's dollars and minutes per photo; the report's `prompts` say which shape ran. A run is compared with the baseline whatever shape that had, which is how the two are measured against each other. The commands are in [10 §10](10-runbook.md).
- **Reasoning score** (`--judge`, optional): `geolocate_judge.v1` splits the reference chain into steps and says of each whether the agent's reasoning holds it. A step found counts 1, partly 0.5, missing or contradicted 0; the score is the mean.
- **Corpus format**: a directory with a `manifest.jsonl`, one line per item: `id`, `file`, `lat`, `lon`, `country`, `accuracy_m`, `tags`, and an optional `reference_chain` path (a Markdown file on how a human located it), plus `photos/`, `chains/` and `fixtures/`. Paths are relative to the directory. `--check` (and every run) refuses unknown fields, repeated ids, missing or stray files, photos that carry GPS coordinates, and positions outside the stated country.
- **Where the photos live**: the real corpus is unpublished photos with known coordinates, kept in the operator's private skills repository (MG.11b scaffolds it; the owner adds the photos) and passed to the harness by path. This repository ships only a small smoke corpus of openly licensed images under `crates/heimdall-ai-eval/geoint_corpus/`, which CI runs with the fake provider and no network. No eval photo from the private corpus enters this repository, a pull request or a fixture. Skills carry no `examples/` today; the corpus replaces them.

## 11. UI: the Geolocate workspace (UI-006)

Route `/cases/:id/geolocate/:investigationId`, opened from an image or keyframe ("Geolocate"), from the Evidence tab, or from a video's keyframe strip. Three resizable panes (console density by default):

1. **Media** (left): the subject with clue boxes drawn on it (each with its state mark, [12 §6](12-ui-design.md#6-status-vocabulary)). Draw a box to add a clue or ask the agent about that region. Video: keyframe strip; clues filter by frame.
2. **Map** (centre): §8 layers. Click a candidate to see its supporting and contradicting clues; Confirm, Reject. Draw an area to add a `within`/`not_within` constraint.
3. **Trail** (right): the investigation's steps, newest at the bottom: rounds with the skills used and the model's short reasoning, clues to accept or reject, the one-time "Allow outside tools for this investigation" prompt (and Withdraw), tool results with their evidence, solver updates ("eliminated 41 of 52 candidates: country_not_in from clue C7"). A feedback box sends a sentence to the next round. Header: mode switch (Autopilot, the default / Step), Next round, Pause, budget used, the case's AI policy.

Confirming a place that has clues happens on the check screen (§11.3), where each clue is compared. A place without clues opens a dialog instead. Both build the verification bundle (the reference image, the side-by-side) and save it as evidence.

### 11.1 How MG.8a built it

MG.8a is the workspace worked by hand, on the API of MG.2 alone. MG.8b added what needs the agent (§11.2).

- **Route and layout** (`frontend/src/features/geolocate/`): the route sits outside the case layout so the panes get the whole width; the header links back to the case and to the subject in Evidence, and shows the status. **Close investigation** and **Reopen** are there; a closed investigation is read-only. The side panes have pixel widths remembered per browser; each divider is a `separator` that drags or moves with the arrow keys.
- **Media pane**: the subject image with one button per clue box (checked solid, not checked dashed, ruled out struck through: [12 §6](12-ui-design.md#6-status-vocabulary)). Dragging over the picture, or **Add clue**, opens one form: kind of clue (§5.3), what you see, and the region as four percentages that the drag fills in and the keyboard can type. The operator's clue is accepted as added. The clue list under it accepts and rejects. A video subject plays; its opened frames lie under it with their times and how many clues each has. A picked frame is shown with its boxes and can be marked, narrows the list to its clues, and moves the player to its moment. A clue shows its time, and selecting it goes there (GEO-019).
- **Map pane**: candidates as points (with their uncertainty circle) or areas, each with its state mark on the map and in the list below it: not checked, checked by you (confirmed) or ruled out (rejected by the operator, or eliminated by a clue; the detail says which). `within` and `not_within` areas of clues that aren't rejected are drawn too, dashed until the clue is checked, the excluded ones hatched. **Add candidate** and **Draw area** each open a form that a map click fills in (a position; one more corner) and that can be typed instead. An area is saved as an operator clue of type `other` carrying one `within` or `not_within` constraint, so it shows in the clue list and can be rejected like any clue. Selecting a candidate, on the map or in the list, shows its position, radius, score, reasoning, and supporting and contradicting clues (each selects the clue in the media pane), with **Confirm location** and **Reject**.
- **After confirming** (§11.2) the candidate links to the case Map tab and to its entity in the graph.
- **Trail pane**: the steps the API returns (the newest 500), oldest first, each as a line naming who acted and the clue or candidate concerned, and a box that posts a note for the next round.
- **Live updates**: the workspace listens to the event streams of the jobs in flight and of the newest its trail names (six at most) and reads the investigation again on a `geoint` event for it (07 §4) and when such a job ends. Events replayed from a job's history don't trigger a read. The runtime takes its next step after a job's stream has ended, so while the agent works the workspace also reads the investigation every three seconds. The operator's own changes refresh through their requests.
- **Entry points**: **Work out where it was taken** on an image or video of the case (under Place it, 12 §2) and **Geolocate** on every frame of a keyframe strip (the video workspace and the reverse-search start page). It reopens the item's newest investigation that isn't closed, or opens a new one.
- **Case Map tab** (`frontend/src/features/map/case-map-page.tsx`, GEO-003 part): the case's `HdGeolocation` entities as confirmed locations, and the GPS positions in the results of the case's finished `media_metadata` jobs (the newest 200 jobs are looked at, at most 50 read), labelled as what the file says about itself. Both are on the map and in a list beside it, with links to the investigation, the graph and the evidence item. A file whose metadata was never read doesn't show. The news reports in the results of the case's finished `geo_gdelt` jobs (at most 20 read; GEO-006) are a third layer that can be switched off: one dot per place, each report once, the reports with their articles under the place in the list. Entities with coordinates of their own (`Address`, `RealEstate`) show too.
- **Movement and time on the case Map tab** (W3.5, ships W3.9; GEO-001, GEO-002, GEO-003; `movers.ts`, `time-window.ts`, `time-bar.tsx`, `tracking-section.tsx`):
  - **Now** shows the whole case, the aircraft and ships in view and the last 24 hours of the watched ones' tracks. A stretch of time (24 hours, 7 or 30 days, chosen dates) turns on the slider, and the map then shows what happened from the start of the stretch up to the slider's moment.
  - An aircraft or ship stands at its **last received position, never at one worked out between two**. An aircraft is held for 5 minutes, 12 when parked, a ship for 15 (what lies still is stored every ten minutes), and both for at least twice the sample interval where only samples are left; then it leaves the map. A track breaks over a longer silence, and the part after the slider's moment is faint.
  - What has no time always shows. A conflict report counts for its whole day in UTC. A picture's time is its best estimate from the Timeline.
  - At most 20 tracks of each kind are drawn, and the list says how many were left out.
  - Ships have a colour, a switch and a list of their own. One points where its bow points, else along its course while it makes at least half a knot; without either it is a dot. What it is doing (under way, at anchor, ...) is what its crew set.
  - One picked on the map, aircraft or ship, shows what is known of it and its track, and can be watched from there; a ship is watched by its MMSI. The list says which watched ships and which areas are over what the AIS network allows (GEO-002).
  - **What else was here?** (Q5e, GEO-030; `frontend/src/features/nearby/`) is asked from a confirmed location, a file's position, a place of the graph, and a click on an empty point, which opens a small bar with its coordinates. The window is that of the picture; for a clicked point it is the stretch shown, or the last 24 hours while the map shows now. A stretch over 28 days leaves the times to the operator.
  - **Alerts on an area** (W3.7, GEO-007; `area-alerts.tsx`): the bell in its row. The rules are in [ADR-0069](adr/0069-area-alerts-are-read-from-the-stored-positions.md), the alerts on the Monitors screen.

### 11.2 How MG.8b built the agent's side

- **Agent bar** (`agent-bar.tsx`, `agent.ts`): the mode switch, then only the actions the runtime would accept now (§4.2). **Run** starts it, **Continue** carries on after a pause or a wait, **Next round** runs one, **Pause**, **Stop**. One sentence says what runs or why it waits. A spent budget offers **Raise the budget**, whose dialog can save and continue. The AI policy is the case's, so changing it here holds for the whole case; with AI off the agent can't be started. Beside the budget stands the case's AI use against its caps (AI-011).
- **Private details** (`private-calls.tsx`, AI-013): calls that would send something of the case are listed at the top of the trail with the detail, the tool and the whole input, each with **Send it**, and **Go on without them** below.
- **Outside tools** (`outside-tools.tsx`): while calls are held (§6), the top of the trail asks once, with each call's tool, reason, input and the picture it would send, and the tools that allowing covers. **Go on without them** drops the held calls. Afterwards a line says how it was answered, with **Withdraw**.
- **Trail**: steps are headed by round. A tool result shows its summary and its evidence as thumbnails and links; a solver step names what it ruled out, by which clue, what came back and which clues exclude each other; the leads and the challenge of MG.7c are read from their `runtime` steps.
- **Layers** (`layers.ts`, `use-map-layers.ts`): the candidate space (`GET …/space`, read again after a solver pass that changed something) and the results of `geo_overpass`, `geo_suncalc`, `geo_streetview` and `geo_streetlevel`. The trail keeps an extract of long results; those are read whole from their job (the newest twelve). Each layer with something to show has a switch that is also its legend, remembered per browser. A click on a hit or a view shows what it is, its picture and its source.
- **Shortlist**: proposed and confirmed candidates by rank with their score, apart from those ruled out or rejected. The score has no fixed top (§4.1), so its bar is drawn against what a place would score if every clue that stands spoke for it and its proposer were certain: the clue weights plus 1. The scale is the same for every candidate and doesn't follow the best one, so a weak best candidate looks weak. A candidate opens to its score parts, the clue and constraint that ruled it out, its clues, and for a web lead the page it came from.
- **Confirm dialog** (`confirm-location.tsx`), for a place without clues since V4a (§11.3): the subject and the reference side by side, a region on each by drag or as numbers, accuracy and a note, then the route of §7.1. The reference can't be the subject, a file made from it (a crop, a crop of a crop), or the picture the subject was cut from; other frames of the subject's video stay on offer.

### 11.3 The check screen (V4a)

`/cases/:id/geolocate/:investigationId/check?candidate=` (UI-008, [ADR-0052](adr/0052-interface-upgraded-screen-by-screen.md); `check-page.tsx`, `check.ts`). **Check side by side** above the shortlist opens it on the best open place, and **Confirm location** on a place that has clues opens it on that one. Back and Esc return to where it was opened from.

- **Which clues.** Every clue the place rests on and every clue that speaks against it, except those the operator rejected. They keep the investigation's order, so which side a clue is on doesn't show before the reasoning is opened.
- **Marks.** Same, Different or Can't tell, per clue and place. **Confirm** works once every clue has one, whichever it is. A mark doesn't accept or reject the clue and doesn't change the score.
- **Regions.** A clue has its own box on the subject; dragging on either picture, or typing percentages, sets where the selected clue is there. The close-ups show that region with a quarter more around it, and the whole picture until there is a region. A clue read from a video's frame is compared on that frame.
- **The reference.** The same pictures as in the confirm dialog (§11.2). A street-level view with a position says how far from the place it was taken: views within 1 km, or within the place's own radius, come first, and views of other places come last and are never chosen by themselves. **None of these** compares with nothing.
- **The reasoning** stays closed until **Show the agent's reasoning**: why the agent proposed the place, which clues it counts for and against it, the challenge (§4.5) and the score's parts. Opening it isn't recorded.
- **What is sent.** The route of §7.1. The note holds the operator's own words; the marks are on the server already, and the manifest and the trail's confirming step list them. The two regions are around the clues marked on both pictures, or around all clues of the subject when none was marked on the reference.
- **Not this place** rejects the candidate and goes on to the next one. A rejected place has no bundle, so its reason in the trail holds the operator's words and then the marks, such as "Same: Banded lighthouse. Can't tell: Two cranes.", with the picture a clue was compared with when it isn't the one on show. It never leaves out a mark: with many clues their names get shorter, and at last each is its number on the screen. The agent reads it in its next round.
- **Saving** (V4b, `check.rs`, `place-check-store.ts`). Marks and regions are saved as they are made, one row per place and clue ([03 §4](03-data-model.md#4-relational-schema-postgresql), `check_mark`), one request after the other. A check can be left, reloaded or opened in another browser and gone on with, starting with the picture that was compared last. When a mark can't be saved, the screen says so with **Try again**, keeps it, and holds up **Confirm**. The accuracy and the note aren't marks: they stay in the tab and are lost on reload or sign-out.
- **Where marks don't go.** Not to the solver, and not to the trail while the place is open: a mark says what the operator saw in two pictures, and the agent should not take a half-done check for a decision.

## 12. Open questions for the owner

1. ~~**Order.**~~ Decided 2026-12-18: MG goes first.
2. ~~**Autopilot gating.**~~ Decided 2026-12-18: one approval per investigation covers its outside tool calls (§6).
3. ~~**Street-level source.**~~ Closed 2026-12-18 (ADR-0032): Mapillary alone first (MG.5c, key-gated), with Google Street View through `geo_streetview` (MG.5d) as the broad source; KartaView and other viewers are later selector files.
4. ~~**Learned prior.**~~ Closed 2026-12-18 (ADR-0032): deferred out of MG (GEO-018, MG.10). The agent's own first guesses serve as the prior; it returns when the eval shows they are too weak.
5. **Visual matching: should or must?** The plan says should, with the eval deciding (GEO-020, MG.12a). The card is the same either way; the answer only changes whether MG can close without it.
