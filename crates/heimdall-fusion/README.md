# heimdall-fusion

Cross-engine reverse-image result fusion in Rust (card R16, ADR-0043): the search job's hits from every engine and frame, grouped by page and by thumbnail pHash and ranked by the MV-005 score; "add to graph" (MV-009); and the thumbnail proxy. It replaces `backend/heimdall/fusion/`, the read and promote half of `jobs/promote.py` and `jobs/thumbs.py`, and `api/routes/fusion.py`.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `hits` | `RevImgHit`, read back from `jobs.run_result` as `RevImgHit.model_validate` reads it (lax Python mode, `HttpUrl` as pydantic-core parses and writes it) | `fusion/hits.py` |
| `fuse` | `fuse()`: grouping by canonical URL, single-linkage merge by pHash distance, score, order, hints. Pure | `fusion/fuse.py` |
| `store` | A job's hits, the case's thumbnail copies (`case_thumbnails`), thumbnail run statuses, `mark_in_graph`, `add_group` (one `HdWebResult` per page, each hit citing its run and live results page, the pHash citing the `media_thumbs` copy) | `jobs/promote.py`, `case_thumbnails` of `jobs/thumbs.py` |
| `routes` | `router(FusionState)`: `GET /fusion/{job_id}`, `POST /fusion/{job_id}/graph`, `GET /thumbs`, and the finder's two; `openapi()`, the finder's part of the document (`data/openapi.json`) | `api/routes/fusion.py` |
| `post` | What a post's address says: platform, account, and the time in an X, TikTok or Instagram number. Pure | new in Rust |
| `copies` | `CaseCopies::read(conn, case_id, looks)` and `.of(original)`: the copies of an image or video, ranked (INV-010) | new in Rust |
| `accounts` | The account of a copy as a `UserAccount` linked to the media | new in Rust |
| `url` | `domain_of` and the `urlsplit(...).hostname` it reads (Python 3.12.3) | `fusion/fuse.py` |

Every database function takes the caller's `&mut PgConnection`; `add_group` writes the graph through `heimdall_graph::write_entity`, so it must run in a transaction. `heimdall-api` (R21) mounts `router(state)` under `/api` behind the operator sign-in, security headers and fallbacks. `FusionState` holds the runtime pool, the blob store, `settings.fusion` and `kinds`, the adapter registry's kind by adapter name (it decides the default confidence of a promoted hit: R21 passes `move |name| registry.get(name).map(|r| r.kind())`).

## The first-uploader finder

Card W2.13 (INV-010); the rules are in [docs/03 §9](../../docs/03-data-model.md#9-copies-and-who-posted-them-first). `heimdall-timeline` reads the same copies without `looks`, so only exact matches date the media there.

- **A new platform** is a function in `post` (and its profile address in `profile_url`); if yt-dlp puts the account's name in an unusual field, also a line in `copies::poster`. Its `service` must be the name `inv_username` gives the platform, or one account becomes two entities.
- The formulas in `post` were checked against the 48 posts that yt-dlp 2026.12.12 names in its tests with a time; ten of them are the unit test. 26 of 30 on X agree to within a second; the other four are two reposts and two live broadcasts, for which yt-dlp gives the time of the original or of the broadcast. All 15 on TikTok are 2 to 37 seconds early. Instagram rests on three posts only, up to 88 seconds early. Not checked on live search results.
- Bluesky's numbers hold a time too, but the poster's app makes them, so it isn't used. Telegram, Facebook and Threads numbers hold none that is documented.
- A search engine that finds a page with the picture in a reply or a sidebar makes the page's post a copy. Open the page before relying on it.

Not here: queuing a `media_thumbs` run after an engine run (`add_thumbs_run`) is part of the job runner and comes with `heimdall-jobs` (R18), which can use `store::case_thumbnails` to skip copies the case holds.

## Checking it against Python

All fixtures of the ported parts are written by the Python reference (`docs/08` §8 rule 2), by `scripts/rust_parity/fusion_fixtures.py`:

- `tests/parity.rs`, `hits.json`: 1,058 stored payloads (hand-written edge cases, seeded mutations, and URLs built from awkward parts for the WHATWG parser's corners) are read or refused as pydantic reads them, with the values it holds.
- `tests/parity.rs`, `fuse.json`: **the golden set is the gate** (`backend/tests/unit/fusion_golden.json`, read through the payloads engines store), with 25 cases from the unit tests and beyond (URL variants, the pHash threshold at and past the distance, transitive merges, unfetched and unhashable thumbnails, weights, ties, dates with and without zones, hints, the first-truthy fields, domains) and 60 seeded random cases; every group must equal Python's `model_dump(mode="json")`. `domain_of` on 83 URLs (the edge cases and every page URL `HttpUrl` wrote in `hits.json`).
- `tests/parity.rs`, `scenarios.json`: 3 hand-written scenarios (the integration test's search end to end, thumbnail lookups and their 404s, two cases with the same pages) and 40 seeded random ones run the three routes on a database: each answer (status and body, or for a thumbnail its headers and the body's SHA-256) and, after each write, the graph and audit rows, read by SQL the fixture carries so both sides compare Postgres's own JSON.
- `tests/contract.rs`: the 7 fusion exchanges of the API recording (`heimdall-contract`, R7) replay on `router()` with the recorded status, headers and body.

Regenerate from the repository root (needs the test Postgres; it builds and drops a scratch database; a rerun writes the same files; in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)):

```sh
PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/fusion_fixtures.py
```

A bigger set, written elsewhere:

```sh
PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/fusion_fixtures.py --random 600 --scenarios 150 --seed 2 --out /tmp/fusion
FUSION_PARITY_DIR=/tmp/fusion cargo test -p heimdall-fusion --test parity
```

The card ran that set (2,500 payloads, 600 random fusion cases, 150 scenarios) and 20,000 random URLs through `HttpUrl` and `domain_of` with no difference. `FUSION_PARITY_ONLY=<name>` runs one scenario.

## Differences from the Python reference

Everything else answers as Python answers.

- **`^` in a URL path.** pydantic-core 2.46 bundles a `url` release from before the WHATWG standard added `^` to the path percent-encode set, so it keeps `^`; the `url` crate here writes `%5E`. `hits::http_url` puts the `^` back (the path of a second parse with a marker in its place), so the result is pydantic's.
- **Integers beyond 64 bits in a stored hit** (`rank`, `width`, `height`): jsonb is read through `serde_json`, which turns them into floats (the store's finding), so such a hit is refused here and kept by Python. No engine writes such numbers.
- **A pHash that isn't 16 hex digits** makes `fuse` fail in both, with a different error (Python's `ValueError` or numpy's `OverflowError`). Hashes read from `bit(64)` always are.
- **A time without a zone** in the ranking is read as UTC; Python's `datetime.timestamp()` reads it in the machine's local time (UTC in the deployment).

An unexpected failure (a database error, `fuse` raising) is logged and answered with Starlette's plain-text `500 Internal Server Error`, as the Python app answers it.

## Python behaviour ported as it is

Listed for a later decision; none was changed in passing.

- `domain_of` on a page whose host is an IP address returns the "registrable domain" of the address: `http://192.168.0.1:8080/` gives `0.1`, which is shown as the group's domain and stored as the `HdWebResult`'s `domain`.
- A group whose hits carry `first_seen` both with and without a time zone makes `min()` raise `TypeError`, so `GET /api/fusion/{job_id}` (and "add to graph" on that job) answers 500 until the hits change.
- `job_hits` orders hits by run result id, a ULID that is random within one millisecond; hits that tie on rank, exact match, engine and page (two frames' searches finding the same page at the same rank) can therefore come in either order in a group's `hits`.
- `GET /api/fusion/{job_id}` reads any job, not only reverse-search ones; a job without hits answers with no groups.
- "Add to graph" recomputes the groups; if a thumbnail run finished between the operator's view and the click, the key they saw may no longer name a group and the answer is 404.
- `RevImgHit` lives in the fusion domain (04 §5.4), but Rust adapter crates may depend only on the SDK, so the engine adapters (A24, A25) can't build it from here. A shared hit type in `heimdall-adapter-sdk`'s reverse-image kit (or the adapters writing the payload themselves) is for those cards to settle.
