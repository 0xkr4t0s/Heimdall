# heimdall-monitors

Monitors, alerts and rules. Monitors and alerts (card W3.1, CORE-008, CORE-009, [ADR-0041](../../docs/adr/0041-monitors-are-jobs-compared-by-key.md)). A monitor is one adapter with one input, run again on a schedule; what is new or changed raises an alert. Tables: [docs/03 §4](../../docs/03-data-model.md), migration `0017`. A rule (card Q7a, CORE-016, [ADR-0058](../../docs/adr/0058-a-rule-starts-once-per-alert-within-its-own-limits.md), migration `0032`) starts a recipe or the geolocation agent when an alert comes in.

| Module | Holds |
|--------|-------|
| `watch` | `WATCHES`: which adapters can be watched, and what makes two of their results the same. Pure |
| `diff` | What differs between a check and what the monitor knows. Pure |
| `schedule` | When the next check is due, and what a failure means for it. Pure |
| `store` | The monitors: create, list, change, delete, check now |
| `engine` | `Engine::tick(now)`: settles the checks that ended, starts the ones due. The default worker calls it every minute |
| `media` | The photos and videos of new posts, on their way to the `new_video` recipe (CORE-015, [ADR-0042](../../docs/adr/0042-a-followed-channel-is-an-adapter-that-remembers.md)); `MediaRecipe`, the hook `heimdall-worker` fills. Migration `0019` |
| `alerts` | `raise`, `clear`, `list`, `unseen`, `mark_seen` |
| `looks` | What a rule's recipe saw of the alert that started it (GEO-031): `hold` keeps such an alert from the operator, `write` puts the verdict on it |
| `integrity` | The alerts of the integrity check (EVD-005) and the audit chain (CORE-006) |
| `push` | `push_alerts`: the optional webhook, every minute |
| `rules` | `store` (the rules and their starts), `values` (what is taken from an alert, pure), `engine` (`Rules::tick(now)`, every minute), and `Starter`, which `heimdall-worker` fills |
| `areas` | What aircraft and ships do in an area (card W3.7, GEO-007, [ADR-0069](../../docs/adr/0069-area-alerts-are-read-from-the-stored-positions.md), migration `0037`): `store` (what is told about each area), `presence` (what a position or a silence means, pure), `engine` (`Areas::tick(now)`, every minute) |
| `routes` | `router()`, mounted by `heimdall-api`; `openapi()`, its part of the document (`data/openapi.json`) |

## Watching one more adapter

1. Add its row to `WATCHES`, in name order: the result kind, the key fields, the watched fields, how to title a result. If a run emits too much or too little to compare, give the adapter a switch that emits a result for comparing (`switches`, as `geo_cdse`, `ti_crtsh` and `ti_dns` have) and name the input fields it makes useless (`unused`). If the source gives only a part of what it has, name the date of a result (`dated`).
2. Add a result to `result_of` in `tests/watch.rs`, made from the adapter's own type, so a renamed field fails there.

If its results have photos or videos, name the field that lists them in `media`: `[{kind, url, sha256, left_out}]`, as `capture_channel` writes it. Its monitors can then search and geolocate new ones, and its alerts name the saved photos, which a rule can hand the agent.

Nothing else changes: the API, the form and the worker read the table. Choose the key so that it survives a rerun (no rank, time or evidence hash in it), and set `gone` only when the source's answer is complete.

## Raising an alert from another crate

`alerts::raise(conn, NewAlert { … })` in the caller's transaction. Give a lasting condition a `dedupe_key`: it then has one unseen alert, which counts `times`. `alerts::clear` marks it as seen when the condition is over, if that needs no look. The inbox groups by monitor, then by `dedupe_key`, then by `area_id` in the payload.

**An alert raised from a job names it in its payload, as `job_id`.** Without it a rule can't tell that the alert comes from work a rule started.

## Letting rules listen to a new kind of alert

1. Give its payload `changes` with the fields of `diff::Change` (`change`, `title`, `url`, `evidence_sha256`, `values`, and `photos` if it has saved some), and `counts` (and `photos`, a number) if it names only some.
2. Add the kind to `rules::LISTENS_TO`, and to the enums of `data/openapi.json` here and in `heimdall-inbox`.

## A recipe that looks before the operator is told

A new satellite picture is no news until someone has looked at it. While an active rule on the monitor itself starts a recipe of `looks::LOOKERS`, the monitor's alert is raised as seen. The rule hears it all the same. When the recipe ends, `heimdall-worker` calls `looks::write`, and `changed` or `failed` makes the alert unseen again, with a new time and the push due. The recipe has to end in a verdict every time, or its alerts stay unheard.

## What the engine does

- **A check** is a job with recipe `monitor`, started by `system`. The first that succeeds records what is there.
- **Holds back:** one check in flight per `source_key`, two per queue, one on the browser queue. The longest due goes first.
- **Pauses** itself after `Blocked`, `ChallengeRequired`, `InvalidInput` or `NotConfigured`, or when the check can't be started. Resuming clears the failure and checks at once.
- **Backs off** after any other failure: the wait doubles up to a day; one alert at the third in a row, cleared when a check succeeds.
- **Starts one `new_video` recipe at a time** on what waits in `monitors.media`, over all monitors, the longest waiting first. One that can't be started keeps its reason, raises one alert and makes room for the next.
- An archived case's monitors rest. A cancelled check is no failure.

## What the area alerts keep to

- One alert per area and minute for everything that happened there. `area_mover` holds who is inside, so nothing is told twice, also with two workers.
- The last ten minutes are read again each time, because a position is stored a little after it was sent.
- Silence counts from when the collector last began to listen, not from the last position alone. A test of silence has to set the collector's three Redis keys.
- Rules don't listen to them: the payload has `events`, not `changes`.

## What a rule keeps to

- Off until turned on; hears what is raised from then on, for a day; once per alert (`rule_start`, unique).
- Limits per start and per UTC day. A running start counts at its budget, an ended one at its cost.
- The agent gets a photo once per case (`photo_sha256`), whichever rule took it. Two rules of a case take turns at this.
- An alert with a `rule_start_id` starts nothing. `alerts::raise` sets it.
- Over a limit or refused: one alert of kind `rule` per reason and day. A database fault leaves no row and is tried again.

## Tests

`tests/monitors.rs`, `tests/alerts.rs`, `tests/media.rs`, `tests/rules.rs` and `tests/areas.rs` need the test Postgres and Redis; the webhook is a loopback server behind the route's proxy. Every answer is held to `data/openapi.json`.
