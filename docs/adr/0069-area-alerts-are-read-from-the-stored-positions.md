# 0069 — Area alerts are read from the stored positions, and silence counts only while someone listens

- **Status:** Accepted (card W3.7)
- **Date:** 2026-12-22
- **Related requirements:** GEO-007; uses GEO-001, GEO-002, CORE-009

## Context
The operator wants to know when an aircraft or ship enters or leaves an area, goes dark or loiters. The collector stores every position in the areas, and of the watched ones everywhere ([ADR-0053](0053-flight-sources-are-the-collectors-not-adapters.md), [ADR-0063](0063-ships-come-from-open-waters-over-one-connection.md)). Three things make it harder than a point in a polygon:
- One that isn't watched has no position outside the area. When it leaves, it falls silent, as one that switches its transponder off does.
- Silence can also be ours: the collector stopped, the connection broke, no flight service answered, or the network allows fewer areas than there are.
- After every start the collector hears dozens for the first time that were there all along.

## Decision
- **A minute tick in the default worker reads the new positions** (`heimdall_monitors::areas`). It asks no source, so an alert costs nothing and can't fail on one. The collector stays a process that only collects.
- **It is no monitor.** A monitor is an adapter run as a job on a schedule and compared by key ([ADR-0041](0041-monitors-are-jobs-compared-by-key.md)); here nothing is run. The settings belong to the area, one set each (`monitors.area_alert`), and who is there is kept between ticks (`monitors.area_mover`).
- **One alert per area and tick**, of the new kind `area`, for everything that happened, with counts and the first 50 events. Ten ships that enter together are one line in the list and one push.
- **Watched or every one.** Entering, leaving and going dark are told of the ones watched in the area's case or outside any, or of every one if the operator chooses so. Loitering is always told of every one: the point is the one nobody thought to watch.
- **Leaving** is a position outside, beyond a margin of 0.5 nautical miles for aircraft and 0.1 for ships. For one that isn't watched it is also silence after a last position from which its course and speed take it across the border within minutes. The event says which (`how`: `crossed`, `edge`).
- **Going dark** is any other silence longer than the operator's threshold, at least 30 minutes, because a ship at rest is stored every ten. An aircraft on the ground or below 3,000 feet doesn't go dark: it has landed. Heard again is told too.
- **Silence counts only while the collector was listening.** The tick reads the collector's own state from Redis. While it stands still, or this area is left out of the subscription, the clock of silence stops, and it starts again from nothing.
- **Who is first heard soon after the listening began was there already** (5 minutes for aircraft, 15 for ships), unless a stored position shows it outside before.
- **Loitering** is a stay of the operator's length in which the path is at least 2.5 times as long as the place is wide, or that hardly moves: an aircraft within 2 nautical miles, a ship drifting at up to 2 knots. A ship at anchor, moored, aground or lying still doesn't loiter. It is told once per stay.
- **Nothing from before is told.** Switching alerts on, or changing the area's shape, starts over.
- **Rules don't listen to it** ([ADR-0058](0058-a-rule-starts-once-per-alert-within-its-own-limits.md)). No recipe takes an aircraft or ship today, so there is nothing for a rule to start.

## Alternatives considered
- **Judge each position in the collector as it comes in.** Quicker by up to a minute, but silence needs a clock anyway, and a fault in the alerts could stop the collecting.
- **A database trigger or PostGIS query per tick.** `ST_Contains` answers who is inside; the rest is state over time, which is easier to test as plain code.
- **An alert per aircraft or ship.** An area on a shipping lane would fill the list by noon.
- **Asking the collector to follow one a while after it leaves.** It would tell leaving from going dark for certain. For ships it uses up the few vessels the network allows without a token.

## Consequences
- An alert comes within about a minute of the position, plus up to five for loitering. A stop of the worker is made up for, up to six hours; after a gap of ten minutes, silence starts from nothing.
- A position that reaches the database over ten minutes after it was sent is not read. The sources used are at most a minute or two behind.
- One that isn't watched and switches off close to the border, heading out, is told as having left. The alert says that it was last heard on its way out.
- Reception gaps look like going dark. Far from shore, where few receivers listen, a long threshold is the better choice.
- "Every one" over a busy strait means an alert nearly every minute. The form says so.
