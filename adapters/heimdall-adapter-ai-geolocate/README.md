# heimdall-adapter-ai-geolocate

The adapter `ai_geolocate` (cards MG.7b, MG.7c and U1c; GEO-011, GEO-013, GEO-014, GEO-023, GEO-024, AI-012): the vision agent of the geolocation
workbench. One run is one round of an investigation, started by the agent runtime (`heimdall-agent`)
with `{investigation_id, round}`. The round reads the investigation, shows the model the picture, what
the last tool calls returned and the loaded skills, checks everything the model answers, writes clues,
candidates and a trail step, and ends with tool calls or a reason to stop. How it works and why:
[docs/13 §4.3 to §4.5](../../docs/13-geolocation.md).

With `HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE=session` a new investigation runs as one conversation with the
model instead (`src/session.rs`, docs/13 §4.7). Rounds are the default.

There is no Python adapter of this name, so there is nothing to compare it with: it is listed in
`heimdall_adapters::WITHOUT_REFERENCE`, and its prompts in `heimdall-ai`'s parity test.

| File | What it holds |
|------|---------------|
| `adapter.toml` | The manifest and the limits of a round |
| `src/lib.rs` | `adapter()`, the run: triage or a later round, the writes, `GeolocateRound` (the result) |
| `src/input.rs` | `RoundInput` |
| `src/reply.rs` | `TriageReply`, `RoundReply` and `ChallengeReply`: the reply schemas the model fills (every key required, no unions, no free-key objects) |
| `src/check.rs` | What of a reply is kept: closed lists, constraints, boxes, clue references, repeats, tools. What isn't is a `Dropped { what, item, why }` |
| `src/briefing.rs` | The text of a prompt: the investigation, tool results, skills on offer, tools |
| `src/pictures.rs` | The pictures of a round, their labels, and pixels as shown to pixels as stored |
| `src/video.rs` | A video as the subject: the opening calls, its frames, its transcript or the sound for a model that hears (AI-018), and the moment of a clue (13 §4.9) |
| `src/pages.rs` | The web pages searches found, each once, and whether a quote is on one |
| `src/leads.rs` | Web leads: checked against their page, looked up, and added as candidates a round later |
| `src/challenge.rs` | The challenge pass and what a contradiction weighs |
| `src/session.rs` | The investigation as one conversation: its opening, its own tools, and which words may be told in it |
| `src/facts.rs` | A finished `geo_overpass` or `geo_overture` search as facts for the solver |
| `src/text.rs` | Clipping, and keeping block tags in data from closing a prompt's block |
| `tests/adapter.rs` | Rounds on the SDK's test kit with a scripted model |

The prompts are `geolocate_triage.v3.md`, `geolocate_round.v6.md`, `geolocate_session.v2.md` and `geolocate_challenge.v2.md` in
`crates/heimdall-ai/prompts/`. A changed prompt is a new version file. They name the clue types, scene tags and constraint kinds in
prose; a test holds them to the lists in `heimdall-geoint-types`.

## The round's trail step

A `triage` or `round` step with: `round`, `reasoning` (what the operator reads), `scene_tags` (triage),
`skills` and `references` (asked for, loaded by later rounds), `skills_loaded` (`id@version`),
`clue_ids`, `candidate_ids`, `leads`, `tool_calls`, `done`, `dropped` (at most 50) and `ai` (provider, model,
prompt). Which skills and reference files a round loads is read back from these steps, so a round
holds no state of its own. The same goes for leads: one is settled once a `runtime` step with
`event: "leads"` names its id. A challenge is a `runtime` step with `event: "challenge"`, a video's
opening one with `event: "overview"`. None of them may
be a `triage` or `round` step, because a retry reads those as the round's own.

## Off switches

`HEIMDALL_ADAPTER__AI_GEOLOCATE__LEADS=false` and `HEIMDALL_ADAPTER__AI_GEOLOCATE__CHALLENGE=false`, for
comparing runs with and without them. They hold for both shapes.

## Tests

`cargo test -p heimdall-adapter-ai-geolocate` needs nothing. `heimdall-worker`'s `tests/geolocate.rs`
runs an investigation through the real runtime, runner, tools and database with a scripted model. The
same file holds the live run (`live_rounds`, ignored): every image of a folder through up to four
rounds with the hosted model, its trail printed.

```
docker compose -f deploy/docker-compose.test.yml up -d --wait
export HEIMDALL_AI__ANTHROPIC_API_KEY=...        # and HEIMDALL_GEOINT__EXTRA_SKILLS_DIR for the skill pack
HEIMDALL_LIVE_PHOTOS=/path/to/photos \
  cargo test -p heimdall-worker --test geolocate -- --ignored --nocapture live_rounds
```

For sessions add `HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE=session`, the model's price in `HEIMDALL_AI__PRICES`, and
`HEIMDALL_GEOINT__SESSION_MAX_USD` for what one photo may cost.
