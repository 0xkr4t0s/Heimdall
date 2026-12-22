# 0057 — "What else was here" says how sure each hit is

- **Status:** Accepted (card Q5d)
- **Date:** 2026-12-22
- **Related requirements:** GEO-030; builds on GEO-001, GEO-002, GEO-004, GEO-008, MV-018, MV-019

## Context
For a place and a window of time, Heimdall has positions it collected, results of earlier runs in every case, and images and videos with a confirmed place. Five outside sources know more. They differ in how exact they are: an aircraft sends its position every few seconds, a news report means a town and a day, a ship is "somewhere in the area". Laid on one map alike, a report from the town hall looks like a witness at the pier.

They also fail differently. No ships can mean that none passed, that nobody was listening, that the key is missing or that the service was down.

## Decision
- **Two questions, two calls.** What Heimdall holds is one read that answers at once and asks nobody. The outside sources are one job of a case with a run for each, so rate limits, evidence, retries and cancelling are the ones every job has. Both give the same answer, so one screen shows both.
- **Every hit has its error, and says `inside` or `maybe`**, for the place and for the time apart. What the source doesn't say about its error is assumed from its kind (03 §13) or left open, never taken as exact. What is too vague for any place is left out and counted.
- **Every source is named in every answer**, with one of seven states. Only a source that was asked, answered and reaches that place and time may say "nothing".
- **Read across cases.** The operator is one person, and the point is that another case may hold the answer. A caller can name the cases (`held(…, cases, …)`), for one that must leave some out.
- **Pairs are found in memory, from tracks**, minute by minute on a grid, in `heimdall_collector::near`, which takes tracks from any source and needs no database.
- **No new table and no new index.** A window is read by the index by time. Four weeks over 7 million positions took a few seconds on the cloud machine, in an unoptimised build.
- **A source that can't be read fails alone**: each is read in a savepoint, for at most 20 seconds.

## Alternatives considered
- **A recipe of `heimdall-recipes`.** Its steps follow from each other; these runs don't, and each needs its own form of the question. The job carries the name `nearby` without the engine.
- **One score for how well a hit fits.** It would hide whether the place or the time is in doubt.
- **Pairs in SQL** (`ST_DWithin` on a self-join). Positions of two movers are never of the same second, so it needs the same interpolation, and it can't include the archive's tracks.
- **A spatial index on the positions.** It slows every write of the collector for a question asked now and then.
- **Storing the answer.** It would go stale with the next result, deletion or confirmed location.

## Consequences
- The screen (Q5e) can draw what is sure and what isn't differently, and has the reason for every empty source.
- The assumed errors are in one place, `hit.rs`, and can be corrected there.
- Aircraft between two archive points more than two minutes apart are nowhere, so a pair in a long, thinned track can be missed; `meetings_note` says so.
- News that came out more than a day after an event isn't found.
- A busy place over weeks is cut at 500,000 positions a series, and says from when on.
- A sixth outside source is a line in `ask::SOURCES`, its input in `ask::inputs`, its kind in `held::kind_of` and its reading in `hit::result`.
