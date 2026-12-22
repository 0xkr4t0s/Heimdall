# heimdall-timeline

The verified-time timeline (card W1.4, MV-018): for each media item of a case, every time claim the case holds, each with its evidence and a trust level, and the best estimate of when the media was made. New in Rust; the Python backend never had it. The rules are in [docs/03 §7](../../docs/03-data-model.md#7-time-claims).

| Module | Holds |
|--------|-------|
| `claim` | One function per source that turns what is stored into a `Claim`: `capture`, `upload`, `first_seen`, `file_metadata`, `sun_window`, `scene_clues`, `imagery`. Pure |
| `span` | `Span`, a closed range of time with open ends, and the set operations on sorted lists of them. Pure |
| `estimate` | `resolve`: which claims fit together, which conflict, and the `best` and `firm` estimates. Pure |
| `store` | `case_timeline(conn, case_id)`: reads evidence, run results and geolocation investigations, and gives the case's `MediaTimeline`s sorted by best estimate; `media_timeline(conn, case_id, sha256)` gives the one of an image, video or frame |
| `routes` | `router()`: `GET /cases/{case_id}/timeline`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

Nothing is stored: the timeline is computed on each call in one read-only snapshot, so a new run, an accepted clue or a deleted item shows at once.

**For the incident view (W1.12):** call `case_timeline` inside your own transaction. `best.windows` is the set of spans in which the media can have been made, `firm` the same without low-trust claims, and `span::intersect` tells whether two items can be from the same moment.

**A new source of dates** is a new function in `claim`, a `Kind` (its place in the enum is the order in which claims of equal trust are applied), a query in `store`, the enum in `data/openapi.json`, and the name in `frontend/src/features/timeline/model.ts`.

## Tests

- `tests/claims.rs`: the rules of docs/03 §7 without a database.
- `tests/timeline.rs`: a seeded case on the test Postgres, through the route; the answer is held to `data/openapi.json`.
