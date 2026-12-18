# 04 — Adapter Specification

Version 0.1 · 2026-10-03. Every external source, search engine and bundled tool is integrated as an **adapter**. This is the most important contract for agents: most feature work is "write an adapter".

## 1. Adapter kinds

| Kind | Runs on queue | Examples |
|------|---------------|----------|
| `api` | `default` | crt.sh, RDAP, Companies House, GLEIF, adsb.lol (on-demand lookups), GDELT, urlscan |
| `tool` | `default` / `media` | Maigret, Sherlock, ExifTool, yt-dlp, holehe, ffmpeg-based keyframes, Pillow crops, Whisper transcription (`media_transcribe`, ADR-0018) |
| `browser` | `browser` | Google Lens, Yandex, TinEye, page capture, social profile capture |
| `collector` | (collector process) | aisstream.io WebSocket, ADS-B AOI polling |
| `ai` | `ai` | entity extraction, summarisation |

## 2. Directory layout (one per adapter)

```
backend/heimdall/adapters/revimg_yandex/
├── __init__.py          # exports ADAPTER
├── adapter.py           # class implementing the contract
├── adapter.toml         # metadata + defaults (see §4)
├── selectors.yaml       # browser adapters only: versioned DOM selectors
├── parse.py             # pure functions: raw → normalised results (unit-testable)
├── fixtures/            # recorded responses / saved HTML for contract tests
│   └── *.html|*.json
└── test_adapter.py      # contract + parse tests (offline), canary test (marked live)
```

Naming: `<area>_<source>` with areas `revimg`, `capture`, `media`, `ti`, `inv`, `geo`, `ai`, `fact`, `web`. Examples: `revimg_google_lens`, `ti_crtsh`, `inv_maigret`, `geo_adsblol`.

## 3. The contract

```python
# backend/heimdall/adapters/base.py  (normative sketch)
class Adapter(Protocol):
    meta: AdapterMeta                    # loaded from adapter.toml
    Input: type[BaseModel]               # pydantic model of accepted input
    Result: type[BaseModel]              # pydantic model of one normalised result

    async def run(self, ctx: RunContext, inp: "Input") -> RunSummary: ...
    async def healthcheck(self, ctx: RunContext) -> Health: ...   # cheap; used by canary/health page

class RunContext:
    run_id: str; case_id: str; job_id: str
    log: BoundLogger
    http: httpx.AsyncClient              # pre-built with egress route, UA, timeouts
    browser: BrowserSession | None       # browser adapters only (Playwright context + page)
    rate: RateLimiter                    # await ctx.rate.acquire()  (also auto-acquired by ctx.http)
    llm: LlmSession                      # ai adapters only: the case's LLM per its llm_policy (ADR-0024)
    geoint: GeointSession                # ai adapters only: writes to a geolocation investigation (13 §4)
    skills: SkillSession                 # ai adapters only: the operator's geolocation skill pack, read-only (13 §5)
    egress: ResolvedRoute                # the run's route; tool adapters hand it to core.egress.tool_env
    scratch_dir: Path                    # private, on the evidence filesystem, removed after the run
    cancelled: asyncio.Event
    async def progress(self, pct: float, msg: str) -> None
    async def result(self, r: BaseModel) -> None          # → jobs.run_result + SSE
    async def capture(self, data: bytes | Path, *, mime, source_url=None,
                      derived_from=None, transform=None) -> EvidenceRef   # → evidence store
    async def read_evidence(self, sha256) -> EvidenceFile | None    # an item of this case: ref + read-only path
    async def map_tile(self, source, z, x, y) -> MapTile | None     # imagery tile via the worker's tile service (13 §8)
    async def record_archive(self, sha256, service, entry) -> None  # third-party archive copy → item.archive_urls (EVD-004)
    async def emit_entity(self, schema: str, props: dict, *, evidence: EvidenceRef | None = None,
                          confidence: float | None = None,
                          ai: dict | None = None,          # ai adapters: LlmReply.provenance (AI-002)
                          citations: dict | None = None,   # prop → value → Citation(quote, start, end)
                          on_invalid=None) -> str          # entity ID; 03 §5
    async def needs_human(self, reason: str, timeout_s: int = 600) -> None  # browser handoff (UI-003)
```

`ai` adapters call `await ctx.llm.structured("<prompt name>", Schema, **values)`, which renders `heimdall/ai/prompts/<name>.vN.md`, sends it to the provider the case's `llm_policy` allows, re-read before every call (failing closed), takes a rate-limit token and returns `LlmReply(data, provenance, input_tokens, output_tokens)`. Every call is first written to the spend ledger (AI-011): a hosted call that would cross a cap per case or per day raises `SpendCapReached` before anything is sent, and the run fails without a retry. To show the model pictures (AI-008), pass `LlmImage(label, data)`s as the third positional argument, `ctx.llm.structured("<name>", Schema, [LlmImage(...)], **values)`; the runner re-encodes them without metadata, and `await ctx.llm.vision()` says beforehand whether the case's model can take them. They never import `heimdall.ai` ([ADR-0024](adr/0024-ai-adapters-reach-the-llm-through-the-run-context.md)). `ai_extract` (M2.7) is the reference: it reads an evidence item's text, drops every value whose quote isn't in it or doesn't state it, and emits the rest as proposals with their citations. `ai` adapters that work on a whole case call `await ctx.read_case(...)` for its live statements and notes (and, with `pivots=True`, the pivots that are on and haven't run), and `heimdall.adapters.case_kit` turns them into a numbered case file whose references map back to statements, evidence and notes; `ai_summary` and `ai_suggest` (M2.10) use it ([ADR-0026](adr/0026-case-summaries-and-suggestions-read-the-case-through-the-run-context.md)). Tests pass `FakeContext(findings=CaseFindings(...))`. `ai` adapters that geolocate media (MG.7b) read an investigation of their case with `await ctx.read_geoint(investigation_id)` (all clues and candidates, the newest steps, and `solver`: the solver's latest pass with the constraint roles, conflicts, candidate space summary, ranking and eliminations, 13 §4.1) and write through `ctx.geoint`: `add_clues` and `add_candidates` (proposals, with `ai=` provenance), `score_candidates` (ranks and eliminations written directly; the solver's next pass replaces them), `add_step` (the trail) and `update` (status `running`/`waiting`/`open`, skills loaded, budget used). The solver runs inside `add_clues` and `add_candidates`, so candidates come back ranked or eliminated without the adapter scoring them. A tool whose output the solver needs puts a `solver` object (`heimdall.geoint.types.SolverFacts`, e.g. the hits of a feature search) in its `tool_result` step's payload, and `add_step` re-solves on it; a malformed one raises `ParseError`. Shapes come from `heimdall.geoint.types`, the one domain module adapters may import besides the evidence types. An investigation of another case, or a confirmed or closed one, raises `ParseError` ([13](13-geolocation.md) §4, §7). Tests pass `FakeContext(geoint_state=GeointState(...))` and read `ctx.fake_geoint.calls`. An adapter that runs the rounds of an investigation for the agent runtime (13 §4.2, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)) takes the input `{investigation_id, round}` and uses two more calls: `await ctx.geoint.tools(id)` returns a `ToolBox` (the tools on offer, each with `tool`, `title`, `approval` and `input_schema`, and what is left of the budget), and `await ctx.geoint.finish_round(id, tool_calls=[ToolRequest(tool, input, reason)], done=None)` ends the round: the runtime starts the calls as jobs once the run has succeeded, or, with `done="why"` and no calls, lets the investigation wait with its shortlist. Only the investigation's current round may call it; a retried run calls it again and replaces what it said. The results of the last round's calls are `tool_results(state.steps, round=n - 1)` from `heimdall.geoint.types`. In such a run `update` counts only tokens: rounds, tool calls and the status are the runtime's. `await ctx.skills.catalogue()`, `.catalogue_text()`, `.select(scene_tags, requested=…, countries=…)`, `.render(id)` and `.reference(id, name)` read the operator's skill pack; an unknown skill or reference raises `ParseError`, and an adapter that isn't `ai` gets `NotConfigured`. `demo_geolocate` is the reference for the round contract: it plays a script instead of asking a model. Tests pass `FakeContext(toolbox=ToolBox(...), skills=FakeSkills([FakeSkill(info, body, references)]))`; `finish_round` is recorded in `ctx.fake_geoint.calls`.

Adapters that need imagery call `await ctx.map_tile(source, z, x, y)` (`source=None` takes the first configured picture source). It goes through the worker's tile service (13 §8): the shared disk cache, the source's own egress route and its rate limit, which the map in the UI uses too. It returns `MapTile(source, z, x, y, data, mime, encoding, url, fetched_at)` or `None` where the source has no tile, and raises `NotConfigured` for a source that isn't configured. `geo_tiles` (MG.4) is the reference. Elevation tiles come the same way, from a source whose `encoding` is `terrarium` or `mapbox`, asked for by name (`geo_terrain`, 13 §6.3). Tests pass `FakeContext(tiles=lambda source, z, x, y: MapTile(...))`.

The OpenStreetMap service adapters, `geo_overpass` and `geo_nominatim` (MG.5a), share `heimdall.adapters.osm_kit.request`: one request through `ctx.http` with the answer read up to a size cap, 429/403/5xx mapped to typed errors, no redirects followed, and the wait broken off as soon as the run is cancelled (an Overpass query can take minutes). Both return run results only; the geolocation agent turns hits into candidates through `ctx.geoint` in its own run.

An adapter whose input makes the run visible to third parties beyond the source itself (06 §4, e.g. `capture_page` with `archive: true`) overrides `noisy(inp)` to return True; job creation then refuses it (409) unless the case's `noisy_actions` is on. `ctx.browser.browser_version` (e.g. "chromium 140.0.7339.16") is there for capture manifests.

Rules:
1. **No side channels.** Adapters get network access only through `ctx.http` / `ctx.browser`, which applies egress, UA and rate limits. They write output only through `ctx.result` / `ctx.capture` / `ctx.emit_entity`.
2. **Parsing is pure.** `parse.py` turns raw responses into `Result` models without I/O, so tests can run on fixtures.
3. **Raise typed errors** from `heimdall.core.errors`: `InvalidInput`, `RateLimited(retry_after)`, `ChallengeRequired`, `Blocked`, `SourceUnavailable`, `ParseError`, `Timeout`, `NotConfigured`.
4. **Partial output is fine.** Emit results as they arrive, and a later failure doesn't discard earlier results.
5. **Respect cancellation.** Check `ctx.cancelled` between steps, and don't block for more than 10 s without checking.
6. **Capture what you rely on.** If a result depends on a page or response, capture it (screenshot / raw JSON) as evidence and link it.
7. **Version everything.** Bump `version` in `adapter.toml` whenever parse logic or selectors change. Record the underlying tool version at runtime (`maigret --version`, etc.).

## 4. `adapter.toml`

```toml
name = "revimg_yandex"
version = "1.0.0"
kind = "browser"
title = "Yandex Images (reverse search)"
inputs = ["Image"]                 # FtM/Hd schemata or input types this adapter pivots from
outputs = ["HdWebResult"]
source_key = "yandex"              # shared rate-limit bucket
enabled_by_default = true
requires = []                      # e.g. ["HEIMDALL_ADAPTER__TI_HIBP__API_KEY"]; adapter disabled until set

[rate_limit]                       # token bucket per source_key
rate = 1                           # tokens
per_seconds = 20
burst = 1
concurrency = 1                    # max simultaneous runs for this source

[timeouts]
run_s = 300

[egress]
default_route = "vpn"              # direct | vpn | socks:<name> | tor

[retry]
max_attempts = 2
on = ["RateLimited", "SourceUnavailable", "Timeout"]

[pivot]                            # GRAPH-007: input kind → the input field that takes the value
Image = "image_sha256"
```

`[pivot]` makes the adapter a pivot from entities in the graph view (GRAPH-007, `heimdall.jobs.pivots`). Each key is an input kind and each value the field of the adapter's input that receives the entity's value; the other fields keep their defaults. Kinds: `Url` (each URL-typed value of the entity), `Image`, `Video`, `Audio` (the case's evidence item the entity stands for, by its SHA-256 in `contentHash`, matched on MIME type), `Evidence` (any such item), or an FtM/`Hd*` schema name (the entity's caption, for that schema and its descendants). A pivot is offered only when the resulting input validates. An adapter without `[pivot]` offers none, e.g. one whose input needs more than one value (`media_crop`).

## 5. Browser adapters

Browser adapters drive real search engines and sites through their web UIs ([ADR-0002](adr/0002-browser-automation-for-search-engines.md)).

### 5.1 Sessions and profiles
- Each `source_key` gets one or more **persistent Chromium profiles** in the `browser-profiles` volume (`/profiles/<source_key>/<n>`). They keep cookies and consent state across runs, which cuts down on CAPTCHAs.
- Run headed in Xvfb (not headless). Use a realistic, stable viewport, locale and timezone that match the egress route's exit location. Don't randomise fingerprints on every run; stable and boring blends in better.
- One page per profile at a time (`concurrency` ≤ number of profiles).
- Add human-like pacing: random 0.5–2.5 s delays between UI actions, and keep the configured rate between searches.
- Recycle the context after `Blocked`, after 3 consecutive failures, or every N runs (configurable).

How this is built ([ADR-0012](adr/0012-browser-runtime.md)): for each run of a `kind = "browser"` adapter, the runner leases a free profile (a Redis lease, so one run per profile), launches Chromium on it with `core.egress.browser_launch_options` (route proxy, the route's `locale`/`timezone` or the `HEIMDALL_BROWSER__*` defaults, WebRTC limited to the proxied path), and passes the page as `ctx.browser.page`. When the run ends it closes Chromium, counts the outcome against the profile and recycles it per the policy above (`HEIMDALL_BROWSER__RECYCLE_AFTER_FAILURES`, `__RECYCLE_EVERY_RUNS`). The Chromium version becomes the run's `tool_version`. Adapters never launch or close a browser.

An adapter that works on another browser adapter's profiles overrides `browser_of(inp)` to return that adapter's name; the run then gets that adapter's profile and egress route. `browser_warmup` uses this for profile warm-up (10-runbook §2).

Shared helpers live in `heimdall.adapters.browser_kit`:
- `load_selectors(__file__)` reads `selectors.yaml`; `Selectors.at("results.ready")` looks up a path.
- `wait_for_ready(ctx, sel, ready)` waits for `ready`, dismisses `consent` matches, and on a `challenge` match calls `ctx.needs_human()`. After the operator resumes it gives the page up to `settle_s` (10 s) to leave the challenge before counting another one (at most `max_handoffs`, then `ChallengeRequired`). It raises `Timeout` if nothing appears.
- `pause()` (0.5–2.5 s), `first_match`, `dismiss_consent`, and `capture_page(ctx)` (full-page PNG plus rendered HTML as evidence).

### 5.2 Selectors as data
`selectors.yaml` holds all DOM knowledge, so fixing a broken engine usually means editing YAML, not code:

```yaml
version: 3                 # bump on any change
verified_at: 2026-10-03
upload:
  open_button: 'button[aria-label="Search by image"]'
  file_input: 'input[type=file]'
results:
  ready: '[data-testid="results"]'
  item: '.result-card'
  fields:
    url: { sel: 'a', attr: 'href' }
    title: { sel: '.title', text: true }
    thumb: { sel: 'img', attr: 'src' }
    site: { sel: '.source', text: true }
challenge:                 # any match → ctx.needs_human()
  - 'form#captcha'
  - 'iframe[src*="recaptcha"]'
  - 'text=/unusual traffic/i'
consent:
  - 'button:has-text("Accept all")'
```
(The selectors above are illustrative, not real values. Each engine's real selectors are discovered and recorded during implementation.)

Next to it, `selectors.lock` records the version and a hash of everything except `version` and `verified_at`. A unit test fails when the selectors change but the lock doesn't match: bump `version`, then run `uv run heimdall selectors-lock <adapter>` (it refuses if the version wasn't bumped). Comments and `verified_at` can change freely.

Prefer selectors based on role, text and stable attributes over generated class names. When an engine exposes structured data in the page (embedded JSON), parse that instead of the DOM.

### 5.3 Standard flow for reverse-image engines
1. Open the engine's start page; dismiss consent if `consent` matches.
2. Upload the frame through `file_input.set_input_files()`. If upload isn't possible, fall back to a URL-based search only when the image is already public; never upload case images to third-party hosts just to get a URL.
3. Wait for `results.ready` or `challenge`. On a challenge, call `ctx.needs_human()`, then re-check.
4. Scroll and expand to collect up to `max_results` (default 50).
5. Screenshot the results page, then `ctx.capture()` the screenshot and HTML.
6. Parse into `RevImgHit` results and emit them through `ctx.result()`.

Engine notes: Yandex's hits come from its "Sites" page (`match_type` unknown). Google Lens uses the "Exact matches" tab (`match_type` exact, `first_seen` from the date Google shows) and resolves each `/goto` link through `page.context.request` with `max_redirects=0`, which uses the context's proxy and cookies (checked) and never contacts the destination site.

### 5.4 The `RevImgHit` result (shared by all reverse-image engines)

It lives in `heimdall.fusion.hits` (a domain interface adapters may import, like `evidence.types`). Build hits with `RevImgHit.make(...)`, which fills `canonical_url` with `graph.normalize.canonical_url` (03 §3). Engine adapters share `heimdall.adapters.revimg_kit`: the input model `RevImgInput` (`image_sha256` of an image in the case's evidence, `max_results`), `query_image(ctx, inp)` (refuses anything that isn't an image of this case before any request), and `parse_size`. `parse.py` applies the `selectors.yaml` field specs to the captured HTML with `browser_kit.extract_items` (plain CSS, no browser), so hits always come from the evidence that was stored. Each hit's `extra.evidence_sha256` names that page.

```python
class RevImgHit(BaseModel):
    engine: str                    # "google_lens" | "yandex" | "bing" | "tineye" | ...
    frame_sha256: str              # which query image
    rank: int                      # position in that engine's results (1-based)
    page_url: HttpUrl
    canonical_url: str             # filled by core normalisation
    page_title: str | None
    site_name: str | None
    image_url: HttpUrl | None      # the matching image itself
    thumb_url: HttpUrl | None
    thumb_phash: str | None        # unset; fusion reads the pHash of the case's copy (ADR-0021)
    match_type: Literal["exact", "visually_similar", "entity", "unknown"]
    first_seen: datetime | None    # e.g. TinEye crawl date
    width: int | None; height: int | None
    extra: dict = {}               # engine-specific (e.g. Lens "entity" labels, Yandex "sites" text)
```

### 5.4a Street view (`geo_streetview`, GEO-022)

A browser adapter that isn't a search engine: it looks at a web street-view viewer at a position and direction ([13 §6.2](13-geolocation.md#62-street-view-geo_streetview)). What differs from the flow in §5.3:
- Nothing is uploaded or typed. The adapter builds the viewer address from numbers (`parse.view_url`) and opens it; `selectors.yaml` holds one section per viewer under `sources.<name>` (address templates, the picture selector, what shows that the panorama is loaded, where the capture date is shown, consent and challenge selectors), and `parse.py` has one address reader per viewer (`STATE_READERS`). Adding a viewer is a new section, a reader and fixtures.
- "Ready" is read from the address bar (the viewer rewrites it to name the panorama) plus the picture and `loaded` selectors. An address that stays without a panorama (Google: street view without an id), or a page that says there is no imagery, means "no panorama here": a result, not an error.
- Each view is one screenshot of the viewport (JPEG, taken once two screenshots in a row are the same). The interface is hidden without naming it: the picture is the largest match of the picture selector, and every element that isn't it, around it or inside it is hidden, so a renamed button can't end up in the evidence. No HTML is stored: the picture is on a canvas.
- Consent screens are dismissed and challenges or sign-in walls go to the operator, with the same rules as `wait_for_ready`.
- One rate-limit token per page the viewer loads.

### 5.5 Fusion (MV-004/005)

`heimdall.fusion.fuse` is pure: the search job's hits and the case's thumbnail copies in, ranked groups out. `GET /api/fusion/{job_id}` runs it on each call, so it reflects the results so far.

1. **Thumbnails.** When an engine run succeeds, the job runner adds a `media_thumbs` run to the same job for the hits' `thumb_url`s the case doesn't hold yet (ADR-0021). Each thumbnail becomes an evidence item (`source_url` = the URL the engine listed) with its pHash.
2. **Grouping.** Hits are grouped by `canonical_url`; groups whose thumbnails' pHashes are within 6 bits (Hamming) are merged, single linkage, so the same picture on two pages is one group. Hits without a fetched thumbnail group by page only.
3. **Score** (MV-005): `engine_weight·engines + frame_weight·frames + exact_match_bonus`, defaults 2, 1 and 2; the bonus applies when any engine called a hit in the group an exact match. The weights and the merge distance are `HEIMDALL_FUSION__ENGINE_WEIGHT`, `__FRAME_WEIGHT`, `__EXACT_MATCH_BONUS` and `__PHASH_MAX_DISTANCE`. Each group carries its breakdown.
4. **Order:** score, then the best engine rank in the group, then the earliest date, then the URL, so the same hits always give the same order.
5. **What a group shows:** the best-ranked hit's page (title and site from the first hit that has them), its registrable domain, every page URL in the group, the engines and frames, the earliest `first_seen`, a thumbnail and its evidence SHA-256, and every hit. Engine-specific labels (e.g. Yandex's description of a page) are kept as **hints**, per engine.

Changing a default weight changes the golden set (`tests/unit/fusion_golden.json`, 08 §3): update both, and bump its `version`.

## 6. Tool adapters (subprocess)
- Call bundled CLI tools with `asyncio.create_subprocess_exec` (never `shell=True`) inside the worker container, with a timeout, and with the egress proxy passed through env (`HTTPS_PROXY`, `ALL_PROXY`). `heimdall.adapters.tool_kit.run_tool` does this: own process group, stdout lines to a callback, stderr tail, cancellation checks every 2 s, and a short grace period for the tool to exit after closing stdout (killing it there turned successes into failures on Linux).
- Build the subprocess environment with `core.egress.tool_env(ctx.egress, home=...)`, never by inheriting the worker's: it carries the route's proxy and nothing else, so `HEIMDALL_*` secrets and ambient proxies never reach the tool. If the tool has its own proxy flag, pass the route there too (`--proxy ""` forces direct).
- Start it in its own process group (`start_new_session=True`) and kill the group in a `finally`, so cancellation and the runner's hard cancel also stop its children (e.g. ffmpeg under yt-dlp).
- Work in `ctx.scratch_dir` and `ctx.capture()` the resulting `Path`; a tool's own requests bypass `ctx.http`, so take `ctx.rate.acquire()` yourself before each invocation.
- Strip the proxy URL from any tool output you put in an error message (it may carry credentials).
- Prefer machine-readable output (`maigret --json`, `exiftool -j -G -n`, `ffprobe -print_format json`).
- Pin tool versions in the image, and record `tool_version` per run.
- Maigret and Sherlock both run under `inv_username` ([ADR-0027](adr/0027-username-tools-in-their-own-venvs-recursion-in-the-adapter.md)); a thin orchestrator adapter merges their output by platform. Maigret's parsed profile fields take precedence. Each runs offline-first (`maigret --no-autoupdate`, `sherlock --local`: the site lists bundled with the pinned versions), once per identifier, with one rate token each. Recursion (INV-002) is the adapter's, not Maigret's (`--no-recursion`): each hop searches the usernames and IDs the previous hop's profiles named. A search with no hits whose site checks mostly failed (`max_error_ratio`) is `SourceUnavailable` for the operator's username, so a dead route fails closed instead of reporting "no accounts". Sherlock's site names are mapped to Maigret's by `platforms.json` (regenerate with `scripts/username_platforms.py` after a bump).

## 7. Collector adapters
- Implement `async def stream(self, ctx, spec) -> AsyncIterator[Point]`. The collector process owns persistence and reconnects with exponential backoff (1 s → 60 s max) plus jitter.
- They must handle subscription changes without restarting the process.
- They report liveness (last message time) to Redis, and the health page alerts after 5 minutes of silence when AOIs are active.

## 8. Testing requirements (summary; full detail in [08-test-plan.md](08-test-plan.md))
- `parse.py` unit tests on at least 2 fixtures (one normal, one edge or empty result).
- A contract test that runs `adapter.run` with mocked `ctx.http` / a fixture-served page and checks the result shape and evidence capture. Use `heimdall.adapters.testing.FakeContext`; tool adapters point their binary at a scripted fake (see `media_ingest/fixtures/fake_ytdlp.py`). Browser adapters serve saved pages with `serve_fixtures(dir)` and pass `browser=` from `fixture_browser()` (headless Chromium); `on_handoff=` stands in for the operator solving a challenge. `FakeContext.emit_entity` cleans props as the real store does and returns the same entity IDs; `ctx.entities` holds what was emitted. `ai` adapters pass `llm=FakeLlm(replies=[...])` with the model's answers as JSON.
- A live canary test (`@pytest.mark.live`) with a known input and a loose assertion (e.g. "≥1 result whose domain is in an expected set"). It never runs in CI, only nightly or on demand (`uv run pytest heimdall/adapters/<name> -m live --force-enable-socket`). Browser canaries use `heimdall.adapters.testing.live_browser()` and keep the captured page (or a screenshot of where the run stopped) on failure.
- Fixtures recorded from real pages go through `scripts/sanitize_fixture.py` (drops scripts, styles, embedded app state, session and request IDs, and any elements you name, e.g. a location footer, then reports what still looks like a token, IP address or place). In browser contract tests, `fixture_browser()` aborts every request that isn't to localhost, and the saved pages answer the engine's own URLs through `page.route(...)`.
- Browser adapters must tell "the page hasn't finished loading" from "no results": wait for items, or for the page's loading placeholders to clear, and raise `SourceUnavailable` (retried) if they don't, rather than report zero hits.

## 9. Definition of done for a new adapter
- [ ] Directory, `adapter.toml`, input/result models, typed errors
- [ ] Rate limit and egress default set to match [11-data-sources.md](11-data-sources.md)
- [ ] Evidence captured for every result-bearing response
- [ ] Entities emitted with correct FtM/Hd schemata and confidence
- [ ] Offline tests pass; live canary passes once, run manually
- [ ] Listed in `11-data-sources.md`, with the requirement ID referenced in the PR
