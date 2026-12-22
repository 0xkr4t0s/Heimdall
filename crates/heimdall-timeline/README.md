# heimdall-timeline

Two views of a case's images and videos.

**The verified-time timeline** (card W1.4, MV-018): for each media item of a case, every time claim the case holds, each with its evidence and a trust level, and the best estimate of when the media was made. The rules are in [docs/03 §7](../../docs/03-data-model.md#7-time-claims).

**The incident view** (card W1.12, MV-019): the media of one event, each with its confirmed locations and its timeline, and what they say together. The rules are in [docs/03 §8](../../docs/03-data-model.md#8-incidents).

Both are new in Rust; the Python backend never had them.

| Module | Holds |
|--------|-------|
| `claim` | One function per source that turns what is stored into a `Claim`: `capture`, `upload`, `posted` (a post elsewhere with the same picture, from `heimdall_fusion::copies`), `first_seen`, `file_metadata`, `sun_window`, `scene_clues`, `imagery`. Pure |
| `span` | `Span`, a closed range of time with open ends, and the set operations on sorted lists of them. Pure |
| `estimate` | `resolve`: which claims fit together, which conflict, and the `best` and `firm` estimates. Pure |
| `store` | `case_timeline(conn, case_id)`: reads evidence, run results and geolocation investigations, and gives the case's `MediaTimeline`s sorted by best estimate; `media_timeline(conn, case_id, sha256)` gives the one of an image, video or frame |
| `incident` | `case_incidents` and `incident` read the case's events and one of them; `create_incident`, `add_media` and `remove_media` write the event and its `proof` statements through `heimdall-graph`, in the caller's transaction |
| `incident::located_media` | The images and videos of a case that have a confirmed location, with their timelines, for `heimdall-nearby` (GEO-030) |
| `routes` | `router()`: `/cases/{case_id}/timeline` and `/cases/{case_id}/incidents…`, mounted by `heimdall-api`; `openapi()`, their part of the document (`data/openapi.json`) |

Both are computed on each call in one read-only snapshot, so a new run, an accepted clue, a confirmed location or a deleted item shows at once. Only the event itself is stored, in the graph.

`best.windows` is the set of spans in which the media can have been made, `firm` the same without low-trust claims, and `span::intersect` tells whether two items can be from the same moment.

**A new source of dates** is a new function in `claim`, a `Kind` (its place in the enum is the order in which claims of equal trust are applied), a query in `store`, the enum in `data/openapi.json`, and the name in `frontend/src/features/timeline/model.ts`.

## Tests

- `tests/claims.rs`: the rules of docs/03 §7 without a database.
- `tests/timeline.rs`: a seeded case on the test Postgres, through the route; the answer is held to `data/openapi.json`.
- `tests/incidents.rs`: incidents through the routes, with locations written as confirming a candidate writes them.
