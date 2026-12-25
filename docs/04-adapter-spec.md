# 04 — Adapter Specification

Version 0.2 · 2026-12-18 (Rust contract, card R13). Version 0.1 · 2026-10-03. Every external source, search engine and bundled tool is integrated as an **adapter**. This is the most important contract for agents: most feature work is "write an adapter".

## 1. Adapter kinds

| Kind | Runs on queue | Examples |
|------|---------------|----------|
| `api` | `default` | crt.sh, RDAP, Companies House, GLEIF, OpenSky (flight history), GDELT, urlscan |
| `tool` | `default` / `media` | Maigret, Sherlock, ExifTool, yt-dlp, holehe, ffmpeg-based keyframes, Pillow crops, Whisper transcription (`media_transcribe`, ADR-0018) |
| `browser` | `browser` | Google Lens, Yandex, TinEye, page capture, social profile capture |
| `collector` | (collector process) | Open Waters AIS WebSocket, ADS-B AOI polling |
| `ai` | `ai` | entity extraction, summarisation |

## 2. Directory layout (one per adapter)

Rust ([ADR-0043](adr/0043-rust-backend-rewritten-bottom-up-switched-once.md)): one crate per adapter, `adapters/heimdall-adapter-<area>-<source>/`. It may depend only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`, `heimdall-ftm` and `heimdall-geoint-types` (`cargo xtask check-layers`); the SDK re-exports what an adapter needs from egress (`ResolvedRoute`, `check_public_url`, `tool_env`) and `reqwest`'s request types. The catalogue crate `heimdall-adapters` lists every adapter (02 §5.1).

```
adapters/heimdall-adapter-revimg-yandex/
├── Cargo.toml
├── adapter.toml         # metadata + defaults (see §4), read with include_str!
├── selectors.yaml       # browser adapters only: versioned DOM selectors
├── selectors.lock
├── src/
│   ├── lib.rs           # the type implementing `Adapter`, its input type, `pub fn adapter()`
│   └── parse.rs         # pure functions: raw → normalised results (unit-testable)
├── fixtures/            # recorded responses / saved HTML for contract tests
│   └── *.html|*.json
└── tests/               # contract + parse tests (offline), canary test (#[ignore = "live: …"])
```

Naming: `<area>_<source>` with areas `revimg`, `capture`, `media`, `ti`, `inv`, `geo`, `ai`, `fact`, `web`. Examples: `revimg_google_lens`, `ti_crtsh`, `inv_username`, `geo_opensky`. The adapter's name (`adapter.toml` `name`, job rows, API) keeps the underscore; the crate name uses dashes.

## 3. The contract

The contract is the crate `heimdall-adapter-sdk` (card R13). Normative sketch, abridged; the crate's doc comments are the full text:

```rust
#[async_trait]
pub trait Adapter: Send + Sync + 'static {
    type Input: AdapterInput;            // the pydantic Input model: validate(&Value) + json_schema()
    fn meta(&self) -> &AdapterMeta;      // from adapter.toml, AdapterMeta::from_toml in a LazyLock
    async fn run(&self, ctx: &dyn RunContext, input: Self::Input) -> Result<RunSummary, AdapterError>;
    fn noisy(&self, _input: &Self::Input) -> bool { false }                 // 06 §4
    fn browser_of(&self, _input: &Self::Input) -> Option<String> { None }   // warm-up
    async fn healthcheck(&self, _ctx: &dyn RunContext) -> Health { Health::ok() }
}

#[async_trait]
pub trait RunContext: Send + Sync {
    fn run_id(&self) -> &str; fn case_id(&self) -> &str; fn job_id(&self) -> &str;
    fn log(&self) -> &dyn BoundLog;
    fn rate(&self) -> &dyn RateGate;     // ctx.rate().acquire().await (also taken by ctx.http())
    fn cancelled(&self) -> &Cancelled;   // is_set() / wait()
    fn config(&self) -> &Map<String, Value>;   // [config] with HEIMDALL_ADAPTER__<NAME>__<KEY> overrides
    fn http(&self) -> Result<&Http, AdapterError>;                    // egress route, UA, timeouts, rate token
    fn browser(&self) -> Result<&dyn BrowserSession, AdapterError>;   // browser adapters only
    fn llm(&self) -> Result<&dyn LlmSession, AdapterError>;           // ai adapters only (ADR-0024)
    fn geoint(&self) -> Result<&dyn GeointSession, AdapterError>;     // ai adapters only (13 §4)
    fn skills(&self) -> Result<&dyn SkillSession, AdapterError>;      // ai adapters only (13 §5)
    fn egress(&self) -> &ResolvedRoute;                               // tool adapters hand it to tool_env
    fn scratch_dir(&self) -> Result<PathBuf, AdapterError>;           // private, removed after the run
    fn cache_dir(&self) -> Result<PathBuf, AdapterError>;             // the adapter's own, outlives its runs
    fn shared_cache_dir(&self, name: &str) -> Result<PathBuf, AdapterError>; // the same, for adapters that share data
    async fn progress(&self, pct: f64, msg: &str) -> Result<(), AdapterError>;
    async fn result_value(&self, result: Value) -> Result<(), AdapterError>;   // emit_result(ctx, &r) takes any Serialize
    async fn earlier_results(&self, kind: &str, keys: &[String]) -> Result<Vec<Value>, AdapterError>;   // the newest per payload `key`, of any run in the case (ADR-0042)
    async fn capture(&self, data: CaptureData, options: CaptureOptions) -> Result<EvidenceRef, AdapterError>;
    async fn read_evidence(&self, sha256: &str) -> Result<Option<EvidenceFile>, AdapterError>;
    async fn map_tile(&self, source: Option<&str>, z: i64, x: i64, y: i64) -> Result<Option<MapTile>, AdapterError>;
    async fn read_case(&self, options: ReadCase) -> Result<CaseFindings, AdapterError>;
    async fn read_geoint(&self, investigation_id: &str, max_steps: i64) -> Result<GeointState, AdapterError>;
    async fn record_archive(&self, sha256: &str, service: &str, entry: Map<String, Value>) -> Result<(), AdapterError>;
    async fn emit_entity(&self, schema: &str, props: &Props, options: EmitOptions) -> Result<Emitted, AdapterError>;
    async fn needs_human(&self, reason: &str, timeout_s: i64) -> Result<(), AdapterError>;   // UI-003
}
```

How the pieces fit:
- **Inputs.** `AdapterInput::validate` is the pydantic model's `model_validate` (lax mode, extra keys ignored) and returns pydantic's `loc`/`msg` errors, which the API serves as 422 problems; `json_schema` is `model_json_schema()`. `from_serde` reads an input whose fields need no message of their own; `heimdall_geoint_types::lax` has pydantic's number and bool coercions. The registry, API and runner hold adapters as `Arc<dyn DynAdapter>` (blanket impl for every `Adapter`), which takes the job input as JSON: `validate_input` returns a `ValidInput` that only the adapter that made it can run.
- **Registry.** `Registry::new(adapters, environ)` (or `from_env`) keeps each adapter with its config (`[config]` overridden by `HEIMDALL_ADAPTER__<NAME>__<KEY>`, key lowercased), `config_hash` (SHA-256 of the canonical config with secret-looking keys masked) and `missing_requirements`. An adapter that shares another one's source and account names it in its manifest (`config_from = "geo_cdse"`, W1.9): that adapter's variables apply first and its own over them, so a secret is set once. `heimdall-adapters` builds the list (`registry(environ)`, `registry_from_env()`, `adapters()`): an adapter card adds its crate there as one `catalogue!` line, `<adapter name> => <crate>`, which calls the crate's `pub fn adapter()` (returning the adapter's own type), and, for an adapter the Python reference never had, its name to `WITHOUT_REFERENCE`; `heimdall-jobs` and `heimdall-agent` are handed the registry as a value.
- **Errors.** `heimdall_core::AdapterError` with its `ErrorClass` (rule 3 below). A cancelled run returns `heimdall_adapter_sdk::cancelled()` (`Timeout("run cancelled")`, `is_cancelled(&e)`), where Python raised `CancelledError`.
- **`read_evidence`.** `EvidenceFile` has the item's path, MIME type, origin, source and `transform` (W1.9): what its capture recorded, so an adapter that works on another's file reads the facts from there and not from the job input (`geo_compare`).
- **`emit_entity`.** `EmitOptions { evidence, confidence, ai, citations, skip_invalid, record }`; `record` is the source's own id of the thing (an officer's, an appointment's) and gives an entity without a strong identifier the same ID on every run (03 §3). It returns the entity ID and, with `skip_invalid` (Python's `on_invalid`), the messages of the values it left out.
- **Events.** `heimdall_adapter_sdk::events` has the job event types and wire shape (`jobs/events.py`); persisting and publishing them is `heimdall-jobs`'.
- **What the runner stores.** `AdapterInput::dump` is the input's `model_dump(mode="json")`, stored on the run row (an input without it is stored as the request gave it). `emit_result` passes the result type's name (`result_kind::<R>()`) to `RunContext::result_of`, which the run stores as the result's `kind`.

The paragraphs below name some calls in the short form of the first (Python) contract, `ctx.llm.structured(...)`, with the Rust call beside them where the shape differs.

`ai` adapters call `await ctx.llm.structured("<prompt name>", Schema, **values)` (Rust: `structured::<Schema>(ctx.llm()?, prompt, images, version, values)`, where `Schema: StructuredOutput`), which renders `heimdall/ai/prompts/<name>.vN.md`, sends it to the provider the case's `llm_policy` allows, re-read before every call (failing closed), takes a rate-limit token and returns `LlmReply(data, provenance, input_tokens, output_tokens)`. Every call is first written to the spend ledger (AI-011): a hosted call that would cross a cap per case or per day raises `SpendCapReached` before anything is sent, and the run fails without a retry. To show the model pictures (AI-008), pass `LlmImage(label, data)`s as the third positional argument, `ctx.llm.structured("<name>", Schema, [LlmImage(...)], **values)`; the runner re-encodes them without metadata, and `await ctx.llm.vision()` says beforehand whether the case's model can take them. The runner fits each picture to what the model takes; an adapter that reads pixel positions out of an answer prepares its own copy with the same limits (Rust: `ctx.llm()?.image_limits()` and `heimdall_imaging::prepare_image`). `ctx.llm()?.hearing()` says how much sound the case's model takes, if any (AI-018); `structured_with_sound` sends `LlmSound`s, 16 kHz mono WAV as `media_watch` saves it with `clip`, of which the runner passes on only the samples. They never import `heimdall.ai` ([ADR-0024](adr/0024-ai-adapters-reach-the-llm-through-the-run-context.md)). `ai_extract` (M2.7) is the reference: it reads an evidence item's text, drops every value whose quote isn't in it or doesn't state it, and emits the rest as proposals with their citations. `ai` adapters that work on a whole case call `await ctx.read_case(...)` for its live statements and notes (and, with `pivots=True`, the pivots that are on and haven't run), and `heimdall.adapters.case_kit` turns them into a numbered case file whose references map back to statements, evidence and notes; `ai_summary` and `ai_suggest` (M2.10) use it ([ADR-0026](adr/0026-case-summaries-and-suggestions-read-the-case-through-the-run-context.md)). Tests pass `FakeContext(findings=CaseFindings(...))`. `ai` adapters that geolocate media (MG.7b) read an investigation of their case with `await ctx.read_geoint(investigation_id)` (all clues and candidates, the newest steps, and `solver`: the solver's latest pass with the constraint roles, conflicts, candidate space summary, ranking and eliminations, 13 §4.1) and write through `ctx.geoint`: `add_clues` and `add_candidates` (proposals, with `ai=` provenance), `score_candidates` (ranks and eliminations written directly; the solver's next pass replaces them), `add_step` (the trail) and `update` (status `running`/`waiting`/`open`, skills loaded, budget used). The solver runs inside `add_clues` and `add_candidates`, so candidates come back ranked or eliminated without the adapter scoring them. A tool whose output the solver needs puts a `solver` object (`heimdall.geoint.types.SolverFacts`, e.g. the hits of a feature search) in its `tool_result` step's payload, and `add_step` re-solves on it; a malformed one raises `ParseError`. Shapes come from `heimdall.geoint.types`, the one domain module adapters may import besides the evidence types. An investigation of another case, or a confirmed or closed one, raises `ParseError` ([13](13-geolocation.md) §4, §7). Tests pass `FakeContext(geoint_state=GeointState(...))` and read `ctx.fake_geoint.calls`. An adapter that runs the rounds of an investigation for the agent runtime (13 §4.2, [ADR-0033](adr/0033-the-worker-that-ends-a-job-starts-the-next-round.md)) takes the input `{investigation_id, round}` and uses two more calls: `await ctx.geoint.tools(id)` returns a `ToolBox` (the tools on offer, each with `tool`, `title`, `approval` and `input_schema`, and what is left of the budget), and `await ctx.geoint.finish_round(id, tool_calls=[ToolRequest(tool, input, reason)], done=None)` ends the round: the runtime starts the calls as jobs once the run has succeeded, or, with `done="why"` and no calls, lets the investigation wait with its shortlist. Only the investigation's current round may call it; a retried run calls it again and replaces what it said. The results of the last round's calls are `tool_results(state.steps, round=n - 1)` from `heimdall.geoint.types`. In such a run `update` counts only tokens: rounds, tool calls and the status are the runtime's. `await ctx.skills.catalogue()`, `.catalogue_text()`, `.select(scene_tags, requested=…, countries=…)`, `.render(id)` and `.reference(id, name)` read the operator's skill pack; an unknown skill or reference raises `ParseError`, and an adapter that isn't `ai` gets `NotConfigured`. `demo_geolocate` is the reference for the round contract: it plays a script instead of asking a model. Tests pass `FakeContext(toolbox=ToolBox(...), skills=FakeSkills([FakeSkill(info, body, references)]))`; `finish_round` is recorded in `ctx.fake_geoint.calls`.

An `ai` adapter that the agent runtime starts for a round can carry on the investigation's stored conversation with the model instead of asking it once: `ctx.session(investigation_id, &agent)` (AI-012, [13 §4.6](13-geolocation.md)). `agent` implements `SessionAgent`: how the conversation opens and what the adapter's own tools answer. The call ends the round itself, so the adapter doesn't call `finish_round`. `SessionPrompt::without` names job tools this conversation isn't offered. `ctx.llm()?.converses()` says whether the case's model can. What the opening and those tools answer reaches the model as it is, so neither may hold text from outside; the results of tools that run as jobs are quoted by the runtime (AI-013, [06 §10](06-security-opsec.md)).

Adapters that need imagery call `await ctx.map_tile(source, z, x, y)` (`source=None` takes the first configured picture source). It goes through the worker's tile service (13 §8): the shared disk cache, the source's own egress route and its rate limit, which the map in the UI uses too. It returns `MapTile(source, z, x, y, data, mime, encoding, url, fetched_at)` or `None` where the source has no tile, and raises `NotConfigured` for a source that isn't configured. `geo_tiles` (MG.4) is the reference. Elevation tiles come the same way, from a source whose `encoding` is `terrarium` or `mapbox`, asked for by name (`geo_terrain`, 13 §6.3). Tests pass `FakeContext(tiles=lambda source, z, x, y: MapTile(...))`.

An adapter that reads public data which is slow to fetch again can keep it in `ctx.cache_dir()` (W1.11): a directory per adapter under `<evidence>/cache/`, on the evidence filesystem, which outlives its runs. It is not evidence: it isn't in the backup, anything in it may be gone at the next run, and the adapter keeps its size in bounds itself. Nothing about a case goes in it. `geo_embed` is the reference ([ADR-0037](adr/0037-overhead-search-reads-public-embeddings-by-range.md)); `geo_overture` keeps parts of map files there; tests pass `FakeContext::with_cache(dir)`.

The OpenStreetMap service adapters, `geo_overpass` and `geo_nominatim` (MG.5a), share `osm_kit::request`: one request through `ctx.http` with the answer read up to a size cap, 429/403/5xx mapped to typed errors, no redirects followed, and the wait broken off as soon as the run is cancelled (an Overpass query can take minutes). Both return run results only; the geolocation agent turns hits into candidates through `ctx.geoint` in its own run.

An adapter whose input makes the run visible to third parties beyond the source itself (06 §4, e.g. `capture_page` with `archive: true`) overrides `noisy(inp)` to return True; job creation then refuses it (409) unless the case's `noisy_actions` is on. `ctx.browser.browser_version` (e.g. "chromium 140.0.7339.16") is there for capture manifests.

Rules:
1. **No side channels.** Adapters get network access only through `ctx.http` / `ctx.browser`, which applies egress, UA and rate limits. In Rust a `reqwest::Client` constructor or `Command::new` outside egress and the tool kit fails the build (`clippy.toml`). They write output only through `ctx.result` / `ctx.capture` / `ctx.emit_entity`.
2. **Parsing is pure.** `parse.rs` turns raw responses into result types without I/O, so tests can run on fixtures.
3. **Return typed errors** (`AdapterError::invalid_input(…)` etc.): `InvalidInput`, `RateLimited(retry_after)`, `ChallengeRequired`, `Blocked`, `SourceUnavailable`, `ParseError`, `Timeout`, `NotConfigured`.
4. **Partial output is fine.** Emit results as they arrive, and a later failure doesn't discard earlier results.
5. **Respect cancellation.** Check `ctx.cancelled()` between steps (or `select!` on `ctx.cancelled().wait()`), and don't block for more than 10 s without checking.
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
default_route = "vpn"              # direct | vpn | socks:<name> | tor (see below)

[retry]
max_attempts = 2
on = ["RateLimited", "SourceUnavailable", "Timeout"]

[pivot]                            # GRAPH-007: input kind → the input field that takes the value
Image = "image_sha256"
```

**Tor.** `default_route = "tor"` alone can be overridden by the operator, so an adapter for onion services also calls `require_tor(ctx.egress())?` first thing in `run` (`ti_ahmia`, `capture_onion`): any route but the one named `tor` over a SOCKS5 proxy is `NotConfigured`. `check_public_url` refuses onion addresses, so no other adapter takes one; code that may run on either kind of route uses `check_url_on(ctx.egress(), url)`, which allows them on Tor only.

`[pivot]` makes the adapter a pivot from entities in the graph view (GRAPH-007, `heimdall.jobs.pivots`). Each key is an input kind and each value the field of the adapter's input that receives the entity's value; the other fields keep their defaults. Kinds: `Url` and `Phone` (each value of the entity of that type), `EmailAddress` (each email-typed value), `Image`, `Video`, `Audio`, `Text` (the case's evidence item the entity stands for, by its SHA-256 in `contentHash`, matched on MIME type), `Evidence` (any such item), `NumberPlate` (a `Vehicle`'s `registrationNumber` with its one `country`, `gb:AB12CDE`), `CompanyId` (a company's `lei:…`, and its `gb:…` where the entity has the jurisdiction with the number), or an FtM/`Hd*` schema name (the entity's caption, for that schema and its descendants). The same table offers the adapter on an evidence item itself (UI-011, `heimdall_jobs::evidence_tools`), under Place it (`geo_*`), Find it elsewhere (`revimg_*`, `fact_*`, `web_*`, `ti_*`, `inv_*` and keyframes) or Read it (the rest). A pivot is offered only when the resulting input validates. An adapter without `[pivot]` offers none, e.g. one whose input needs more than one value (`media_crop`).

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

Shared helpers live in `heimdall_adapter_sdk::browser_kit`. The page is the `BrowserPage` trait (`url`, `goto`, `is_visible`, `click`, `screenshot_png`, `content`); `heimdall-browser` implements it over Playwright (`playwright-rs`, [ADR-0046](adr/0046-browser-runtime-playwright-rs.md)). The trait carries only what the browser kit uses; each browser adapter card widens it by the Playwright calls its adapter makes and implements them in `heimdall-browser` in the same change. Added calls have default bodies (`NotConfigured`), so a test's scripted page implements only what its adapter uses: `goto_until(url, WaitUntil)`, `reload`, `count`, `set_input_files`, `mouse_wheel` (card A24); `wait_for_visible(selector, timeout)` (false when Playwright's timeout runs out), `wait_for_load_state`, `upload_via_file_chooser(click, path, timeout)` and `request_without_redirects(url, timeout)` (the browser context's request client with `max_redirects=0`: status and `location`) (card A25); `goto_status`, `title`, `evaluate`, `wait_for_load_state_within`, `refuse_requests`/`allow_requests` (card A27). `refuse_requests(filter, refused)` fails every request whose URL `filter` holds before it is sent, redirect hops included (Playwright routing plus a DevTools `Fetch` session), until `allow_requests()`; `web_search` uses it to keep read pages off the platform's own network (06 §8). Browser contract tests use `heimdall_browser::testing::{fixture_browser, serve_fixtures}` (`live_browser` for canaries); an adapter crate may not depend on `heimdall-browser`, so they live in the catalogue, `crates/heimdall-adapters/tests/<adapter>.rs`. Their own routes there use a host pattern, never `**/*`, which `refuse_requests` adds and removes.
- `Selectors::from_yaml(include_str!("../selectors.yaml"))` (or `load_selectors(dir)`) reads `selectors.yaml` as PyYAML reads it (YAML 1.1); `sel.at("results.ready")`, `at_str`, `at_list` look up a path.
- `wait_for_ready(ctx, &sel, ready, WaitOptions::default())` waits for `ready`, dismisses `consent` matches, and on a `challenge` match calls `ctx.needs_human()`. After the operator resumes it gives the page up to `settle` (10 s) to leave the challenge before counting another one (at most `max_handoffs`, then `ChallengeRequired`). It returns `Timeout` if nothing appears.
- `pause(low, high)` / `pause_default()` (0.5–2.5 s), `first_match`, `dismiss_consent`, and `capture_page(ctx)` (full-page PNG plus rendered HTML as evidence).
- For `capture_page` (card A23) the page also gives `goto_response` (the navigation's response), `wait_for_state` (`LoadState`), `on_response`/`remove_response_listener` (every response as a `PageResponse`: headers, body, redirect chain, TLS details), `devtools()` (a `DevTools` session: `send`, `detach`), `viewport_size`, `get_attribute` and `title`.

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

Next to it, `selectors.lock` records the version and a hash of everything except `version` and `verified_at`. A unit test fails when the selectors change but the lock doesn't match (`browser_kit::check_lock`): bump `version`, then rewrite the lock (`browser_kit::write_lock`, which refuses if the version wasn't bumped; run `cargo run -p heimdall-cli -- selectors-lock <adapter>` from the repository root). The hash is over the YAML values as sorted JSON. Comments and `verified_at` can change freely.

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

`RevImgHit::make` fills `canonical_url` (03 §3). An adapter crate can't depend on `heimdall-fusion`, so the emitting half is `heimdall_adapter_sdk::revimg_kit::{RevImgHit, HitFields}`: `RevImgHit::make(fields)` checks the URL fields as pydantic's `HttpUrl` does and returns `MakeHitError` (`Validation`, which engines may catch to skip a row, or `ValueError` from `canonical_url`'s `urlsplit`) with the reference's texts; fusion reads stored hits back with its own validator. Engine adapters share `revimg_kit` (Python: `heimdall.adapters.revimg_kit`): the input type `RevImgInput` (`image_sha256` of an image in the case's evidence, `max_results`), `query_image(ctx, inp)` (refuses anything that isn't an image of this case before any request), and `parse_size`. `parse.rs` applies the `selectors.yaml` field specs to the captured HTML with `browser_kit::extract_items` (plain CSS, no browser), so hits always come from the evidence that was stored. In Rust the HTML is parsed as browsers parse it (html5ever) and the CSS engine is the SDK's own, matching selectolax/lexbor for the selectors the adapters use (type, class, id, attribute operators, combinators, `:not`/`:is`/`:has`, `:nth-*`, `:first-child`…); anything else is refused as `NotConfigured`, never guessed. Each hit's `extra.evidence_sha256` names that page.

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
- Nothing is uploaded or typed. The adapter builds the viewer address from numbers (`parse.view_url`) and opens it; `selectors.yaml` holds one section per viewer under `sources.<name>` (address templates, the picture selector, what shows that the panorama is loaded, where the capture date is shown, consent and challenge selectors), and `parse.rs` has one address reader per viewer (`STATE_READERS`). Adding a viewer is a new section, a reader and fixtures.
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
- Call bundled CLI tools only through the tool kit, `tool_kit::run_tool(ctx, &argv, &ToolOptions { env, cwd })` / `run_tool_lines(…, on_line)` and `tool_version(argv, env, timeout)` (never a shell), inside the worker container, with the egress proxy passed through env (`HTTPS_PROXY`, `ALL_PROXY`). It does this: own process group, stdout lines to a callback, stderr tail, cancellation checks every 2 s, and a short grace period for the tool to exit after closing stdout (killing it there turned successes into failures on Linux).
- Build the subprocess environment with `core.egress.tool_env(ctx.egress, home=...)`, never by inheriting the worker's: it carries the route's proxy and nothing else, so `HEIMDALL_*` secrets and ambient proxies never reach the tool. If the tool has its own proxy flag, pass the route there too (`--proxy ""` forces direct).
- The tool kit starts it in its own process group and kills the group (`kill_on_drop` too), so cancellation and the runner's hard cancel also stop its children (e.g. ffmpeg under yt-dlp).
- Work in `ctx.scratch_dir` and `ctx.capture()` the resulting `Path`; a tool's own requests bypass `ctx.http`, so take `ctx.rate.acquire()` yourself before each invocation.
- Strip the proxy URL from any tool output you put in an error message (it may carry credentials).
- Prefer machine-readable output (`maigret --json`, `exiftool -j -G -n`, `ffprobe -print_format json`).
- Pin tool versions in the image, and record `tool_version` per run. A tool written in Python lives under `tools/py/<tool>/` in its own hash-locked environment and is installed by the image's `tools` stage (`deploy/images/heimdall.Dockerfile`, card R24; [`tools/py/README.md`](../tools/py/README.md)); Whisper runs as `heimdall-transcribe`, which prints JSON lines. A Rust library that can't be linked into the workspace is wrapped the same way: Content Credentials are read by `heimdall-c2pa` (`tools/c2pa/`), which prints one JSON object.
- Maigret and Sherlock both run under `inv_username` ([ADR-0027](adr/0027-username-tools-in-their-own-venvs-recursion-in-the-adapter.md)); a thin orchestrator adapter merges their output by platform. Maigret's parsed profile fields take precedence. Each runs offline-first (`maigret --no-autoupdate`, `sherlock --local`: the site lists bundled with the pinned versions), once per identifier, with one rate token each. Recursion (INV-002) is the adapter's, not Maigret's (`--no-recursion`): each hop searches the usernames and IDs the previous hop's profiles named. A search with no hits whose site checks mostly failed (`max_error_ratio`) is `SourceUnavailable` for the operator's username, so a dead route fails closed instead of reporting "no accounts". Sherlock's site names are mapped to Maigret's by `platforms.json` (regenerate with `scripts/username_platforms.py` after a bump).
- holehe runs under `inv_email` through `heimdall-holehe` (`tools/py/holehe/`), not its own command, which installs updates on start and prints no data. Each site that says it knows the address is asked about a control address nobody has (same provider, made from the run ID); a site that knows that one too is `unreliable` and no hit. A run where no service answered over HTTPS is `SourceUnavailable`. Gravatar is asked by the adapter through `ctx.http`; if one of the two fails the other's results are kept and the run's message names the failure.

## 7. Collector sources
- What the collector asks around the clock is not an adapter: no job runs it. The ADS-B services are entries in `heimdall-collector`'s `source.rs` ([ADR-0053](adr/0053-flight-sources-are-the-collectors-not-adapters.md)); the AIS network is one lasting connection (`ships.rs`, [ADR-0063](adr/0063-ships-come-from-open-waters-over-one-connection.md)). A lookup that a job makes once, such as OpenSky's history, is an adapter like any other.
- The rules for outside sources hold: requests and WebSockets (`connect_websocket`) through `heimdall-egress` on `HEIMDALL_COLLECTOR__ROUTE`, failing closed; a token from the source's bucket before each request; the adapters' error types; no key or query in an error or a log.
- The process owns persistence. A failed source rests (30 s, doubled up to 5 minutes, with jitter; as long as its `Retry-After` says; an hour after a 401 or 403) and the next one is asked. The AIS connection rests 5 s first, as there is no next one.
- Sources must handle subscription changes without restarting the process.
- Sources report their last answer to Redis, and `GET /api/geo/collector` calls the data stale after 5 minutes without one while something is watched. For ships it is stale while the connection doesn't stand.

## 8. Testing requirements (summary; full detail in [08-test-plan.md](08-test-plan.md))
- `parse.rs` unit tests on at least 2 fixtures (one normal, one edge or empty result).
- A contract test that runs `adapter.run` with mocked `ctx.http` / a fixture-served page and checks the result shape and evidence capture. Use `heimdall_adapter_sdk::testing::FakeContext` (`FakeContext::new(&adapter).with_http(…)`, `.with_page(…)`, `.with_handoff(…)`, `.with_llm(FakeLlm::new([...]))`, `.with_findings(…)`, `.with_tiles(…)`, `.with_geoint_state(…)`, `.with_toolbox(…)`, `.with_skills(…)`; HTTP mocks with `ScriptedServer` on loopback, reached with `.with_loopback_http()` or, for adapters that refuse loopback URLs, as the proxy of `.with_proxy_http(&server.url())`; saved pages with `serve_fixtures(dir)`; a script in a command-line tool's place with `fake_tool(path, script)`, never an executable the test writes itself, which can be "busy" when it starts). Adapters that read or write JSON the way the reference's `json` module does use `heimdall_adapter_sdk::pyjson` (`loads`, `loads_str`, `dumps`, `PyJson`) rather than a copy of their own. Python: `heimdall.adapters.testing.FakeContext`; tool adapters point their binary at a scripted fake (see `media_ingest/fixtures/fake_ytdlp.py`). Browser adapters serve saved pages with `serve_fixtures(dir)` and pass `browser=` from `fixture_browser()` (headless Chromium); `on_handoff=` stands in for the operator solving a challenge. `FakeContext.emit_entity` cleans props as the real store does and returns the same entity IDs; `ctx.entities` holds what was emitted. `ai` adapters pass `llm=FakeLlm(replies=[...])` with the model's answers as JSON.
- A live canary test (`#[ignore = "live: <host>"]`) with a known input and a loose assertion (e.g. "≥1 result whose domain is in an expected set"). It never runs in CI, only nightly or on demand (`scripts/run_canaries.py <name>`, [08 §5](08-test-plan.md#5-live-canaries)). Browser canaries live in `crates/heimdall-adapters/tests/<name>.rs`, open a headed browser and keep the captured page (or a screenshot of where the run stopped) on failure.
- Fixtures recorded from real pages go through `scripts/sanitize_fixture.py` (drops scripts, styles, embedded app state, session and request IDs, and any elements you name, e.g. a location footer, then reports what still looks like a token, IP address or place). In browser contract tests, every request that isn't to loopback is aborted, and the saved pages answer the engine's own URLs through request routing.
- Browser adapters must tell "the page hasn't finished loading" from "no results": wait for items, or for the page's loading placeholders to clear, and raise `SourceUnavailable` (retried) if they don't, rather than report zero hits.

## 9. Definition of done for a new adapter
- [ ] Directory, `adapter.toml`, input/result models, typed errors
- [ ] Rate limit and egress default set to match [11-data-sources.md](11-data-sources.md)
- [ ] Evidence captured for every result-bearing response
- [ ] Entities emitted with correct FtM/Hd schemata and confidence
- [ ] Offline tests pass; live canary passes once, run manually
- [ ] Listed in `11-data-sources.md`, with the requirement ID referenced in the PR
