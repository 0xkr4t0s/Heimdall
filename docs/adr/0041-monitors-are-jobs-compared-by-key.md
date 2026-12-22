# 0041 — A monitor's check is an ordinary job, compared by a key per adapter

- **Status:** Accepted (built by card W3.1)
- **Date:** 2026-12-22
- **Related requirements:** CORE-008, CORE-009, EVD-005; used by TI-006, GEO-007 and CORE-015

## Context
A monitor asks the same question again and again and tells the operator only what is different. Four things make that harder than a timer:
- Two answers to one question are never the same bytes. Ranks move, times and evidence hashes are new, lists come in another order. Compared whole, everything is news.
- A source that is asked by the hour, for months, unattended, sees more of Heimdall than one the operator asks by hand. Its limit, its refusals and its CAPTCHAs matter more.
- Certificates, areas and followed channels (W3.2, W3.7, W3.8) and the weekly integrity check all have something to tell, and not all of them are questions to an adapter.
- The operator is one person, often away. An alert that nobody reads is worth nothing, and one that repeats every hour is soon not read.

## Decision
- **A check is an ordinary job** of the monitor's case: recipe `monitor`, one adapter, one input, started by `system`. So it has the adapter's route, rate limit, timeout, evidence, audit rows and job page without a line of new code, and nothing in the engine talks to a source. Jobs with this recipe are left out of what is running and what ended in "waiting for you".
- **What makes two results the same is a fact about the adapter**, written down once per adapter in `heimdall_monitors::watch::WATCHES`: the result kind, the fields that identify a result, the fields whose change is news, and whether new, changed and gone results are reported. An adapter without a row can't be watched. "Gone" is only for a source whose answer is complete.
- **The first check records and says nothing.** Later checks are compared with everything the monitor has seen, not with the last answer alone, so a page that drops out of a search and returns is not news twice.
- **The default worker's minute tick is the scheduler**: it settles the checks that ended and starts the ones due, under one advisory lock. Times stay on the monitor's own grid. Checks missed while the worker was off are made up by one.
- **It holds back.** One check in flight per source and two per queue (one on the browser queue), the longest due first, so monitors never crowd out what the operator does by hand. 15 minutes is the shortest interval.
- **A refusal stops the monitor, a fault slows it down.** After `Blocked`, `ChallengeRequired`, `InvalidInput` or `NotConfigured` asking again is useless or harmful: the monitor pauses itself and says why. Any other failure doubles the wait, up to a day, and is told once, at the third in a row.
- **Alerts are a table any crate above can write to** (`alerts::raise`). An alert may have no monitor and no case, as the integrity check's have. A condition that lasts has a `dedupe_key` and one unseen alert, which is raised again instead of doubled.
- **There is one inbox.** Unseen alerts are one more kind in "waiting for you" (`heimdall-inbox`, UI-007), one item per monitor or lasting condition. The Monitors screen lists every alert, with what changed. Seen or not is stored once, on the alert.
- **The webhook is a copy, and says little.** The worker posts one message a minute at most, through an egress route, failing closed. Its text goes to a service outside the deployment, so by default it says only how many alerts there are and how serious; the titles are an explicit setting. It is delivered at least once, and given up after ten tries: the alert is in the inbox either way.

## Alternatives considered
- **A cron expression per monitor**, as the first sketch of the table had. It can say "Mondays at nine", which nobody asked for, and it can say "every minute" by mistake. An interval has a lower bound the database can hold.
- **A generic comparison** (hash the result without a list of noisy fields). Every new field of an adapter would be news once for every monitor, and nothing would say what to call a result or whether its absence means anything.
- **Comparing with the last check only.** Needs no table of items, and reports a search engine's shuffling as news every day.
- **Calling the adapter from the engine**, without a job. Fewer rows, but a second path to a source, with its own limits, evidence and errors to keep equal to the first.
- **Alerts computed on read**, as the rest of the inbox is. Nothing would remember what the operator has seen, or that it was pushed.
- **Alert details in the push by default.** More useful on a phone. The title of an alert can be the name of a person under investigation, and that is the operator's to give away.

## Consequences
- W3.2 added a row to `WATCHES` for `ti_crtsh` and `ti_dns`, and three fields to a row. `switches`: what an adapter emits for the operator can be too much, or too little, to compare (crt.sh's certificates come with a download each, DNS records don't say which types got no answer), so a check may ask the adapter for a result made for comparing. `unused`: the input fields that then have no meaning, which the form leaves out. `dated`: a source that gives only a part of what it has will show an old result late; it is remembered, and is no news. W3.7 and W3.8 can raise alerts from their own code with `alerts::raise`.
- A field an adapter renames silently breaks its monitors, so `tests/watch.rs` reads every row from the adapter's own result type.
- A monitor leaves one job per check in its case, about 8,800 a year at one an hour. Nothing deletes old checks, seen alerts or items yet; retention is NFR-010's.
- The integrity check's alert is no longer only a log line. A clean check later doesn't take it back, because damage that comes and goes is worth a look.
- An alert can arrive on the phone twice when a worker dies between sending and noting it.
