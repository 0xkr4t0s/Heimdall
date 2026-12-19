# Heimdall · A case built one decision at a time

**Proposal for review.** [12](../12-ui-design.md) still describes the shipping application. This study changes no production route, requirement status, ADR or API. [Run it locally](#try-the-case) or read the screens below. [Build sequence and API gaps](implementation.md).

**Start with the decision that brought the investigator back.** An agent has spent four rounds looking for a harbor. Three locations survived. One has two visual matches and a problem with the pier. Can I defend this location? What would disprove it? If I walk away now, will I find the same evidence again?

![A harbor photograph and candidate map beside a ranked shortlist with a contradictory clue](locate.jpg)

My recommendation is to give the material under examination most of the window, keep the decision and its sources beside it, and let jobs run in the background. One investigator can supervise several investigations. They can only check one claim carefully at a time.

## Try the case

From the repository root, run `cd frontend && npm install && npm run dev`. Open [the prototype](http://localhost:5173/proposal/) on the Vite origin. The normal app still opens at `/`. No login, API or keys are needed for the prototype. Reload to reset.

1. In **Locate**, compare pins 1 and 2. Click a letter on the photo. Check a source, close it, then accept or reject the clue. Open **Trail**, review outside access, withdraw it and leave feedback. Switch theme with the moon.
2. Return to **Candidates**, compare views, then confirm South Quay or reject it. Inspect **Report**. A rejected candidate should never become a finding.
3. Open **Agents**, edit the plan, approve it and simulate a round. Pause, leave for **Evidence**, return and resume. Finish the rounds. Inspect the graph before and after accepting the proposed account.
4. Try **Ctrl/⌘ K** and search for `capture.txt`. Check the page's date in **Timeline**, then scrub **Watch** across 10:18 UTC. Decide which, if either, tells you when the photograph was made.

The flat files in [frontend/proposal](../../frontend/proposal/) form a fictional, deliberately ambiguous case. The two images and map are generated illustrations. Coordinates, dates, observations, model labels, tracks, providers and run history are examples. The SHA-256 values identify the actual four bundled fixtures. The map is schematic and unsuitable for measurement. All decisions live in memory. Capture, jobs, agent outputs, graphs, alerts and handoff are scripted. Editing a plan demonstrates scope review and does not generate new findings. No file is exported. Use only fictional inputs.

## What changed my mind about the starting screen

I ran today's Vite app in Chromium with the Vitest case, evidence and adapter fixtures, following Cases → Overview → Jobs → Evidence → Geolocate at 1280 × 800. This was a walkthrough with mocked data, not a usability study.

- **Overview** puts a brief, summary, suggestions and counts above much of the job history. Useful on day one. Returning after a run, I still need to find which work requires me. Make the brief persistent and let decisions take priority over totals.
- **Jobs** exposes the adapter and route. **Evidence** has a productive list/detail split with a full hash and actions. Carry that split into the other workspaces. Move the run detail one level below the result, preserving direct access for failures and reproducibility.
- **Geolocate** defaults to a 340 px media pane, with about 315 px left inside for the image. The middle can be almost empty without a local basemap. The proposal gives the photo and map about 760 px each at that width. The cost is less vertical map area. Keep full-frame inspection and allow either surface to expand in production. A missing map should leave the image, coordinates and trail usable.
- The case route has seven tabs today and Geolocate leaves the case layout. Adding a tab for every roadmap card would make it harder to predict where results land. Keep a stable rail. Put tools on the object they can act on. A new adapter should rarely require a navigation change.

### Reference decisions

I looked at these web screens through Mobbin for interaction structure. None provides Heimdall's evidentiary guarantees.

| Reference | Useful pattern | Adaptation |
| --- | --- | --- |
| [Frame.io video review](https://mobbin.com/screens/a5570f8f-da0c-4aac-b387-86edb3c7cbc6?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) | A pin on the image and a separate review column keep a comment tied to a visible place. | Lettered clue regions link bidirectionally to observations. Numbers belong to candidate places. The clean frame is always available. |
| [Grain transcript](https://mobbin.com/screens/ab28deaf-972a-422c-9175-38e536c7bce1?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) | A selected passage stays beside playable media. | Keep a source's exact passage or frame in view when checking an extracted value. A transcript hit seeks the parent video in production. |
| [ChatGPT research activity](https://mobbin.com/screens/73833b79-1dd5-4354-8fc4-a2e99c33a75e?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) | Activity and sources sit next to the answer. | Open on the contested finding. Keep the trail available for replay, with tool outcomes and evidence IDs. A transcript of agent activity is a poor substitute for a decision. |
| [Lemni inbox](https://mobbin.com/screens/a51199fe-5119-4d13-aac6-c93247c6071e?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) | An inbox keeps the queue, selection and contextual details together. | Queue only work that asks something of the operator. Drop assignees and team controls. At laptop width, open deep review in its own case view. |

## 1. Resume the case

![Review queue with brief, decisions and recent evidence](review.jpg)

**Review** is the case landing page. The prototype opens directly on a pending location to show a deep link's destination. The count means unanswered decisions. A partial job with usable results is visible separately. New work must never reorder the row under the pointer. In production, keep the current item anchored and offer “Show 3 new items”. Put integrity failures and blocked browser sessions first, then requested approvals, proposals and monitor changes. Deduplicate by case, object and decision type. Acknowledging an alert cannot accept a fact.

Empty case? Start with the question, a file drop, paste or page capture, and the case's model and egress choices. Empty queue? Show interrupted work, the last object and a way to collect something. Summary and suggested pivots stay on demand. **Notes** opens alongside any task. These are private working notes until deliberately included in a report.

## 2. Inspect the original and work outward

![Evidence inventory with selected original, hash, capture time and actions](evidence.jpg)

The evidence list is the durable index. A citation opens a quick inspection with the source and full hash. Closing it returns to the decision. Opening Evidence selects the corresponding row. For production, include MIME, size, exact URL or upload origin, capture UTC, adapter and tool versions, run, integrity state and parent transformation. A hash establishes identity of bytes. It says nothing about authorship. Keep verification results separate from capture metadata.

**Capture page** explains the destination and route before the visit. The example re-encounters identical content. Keep each observation and reuse the immutable bytes. Archives are explicit extra disclosures. Show screenshot, text, HTML, WARC and headers under one capture. For video, group derived frames by timestamp. Retain the selection across crop, OCR, transcript and search. A crop has its own hash and a path to the original.

**Reverse search** opens the merged result with an expandable score, engine coverage and retry of just the failed run. Keep successful results visible through a timeout. Production rows show matched frames, exact-match bonus, earliest observed copy and origin of each date. Put Capture page and Add to graph on the row. Never imply that the first copy found is the original.

## 3. Check the agent's answer

The [opening screen](locate.jpg) keeps a single selection across list, marker, uncertainty ring and evidence check. Rank is ordinal. A radius describes spatial precision. Neither is a probability. The first row is selected for inspection only. The check and warning symbols describe agreement with this candidate. A separate clue decision describes whether the observation is sound. Rejecting a clue should trigger a refreshed solver result. Keep eliminated candidates retrievable with the responsible constraint and clue.

![Dark theme with rounds, tool access and limits](trail.jpg)

**Trail** answers what happened, what left the machine, what failed and what can run next. Display the event sequence, model and prompt version, run IDs, evidence, remaining calls, rounds, input tokens and case/day caps. The sample shows a compact subset. Outside access applies once per geolocation investigation. Local AI describes the model only. It cannot promise that a lookup stays local. See [the control states](implementation.md#agent-control-states).

![Confirmation comparing two separate views with the contradictory map observation](bundle.jpg)

**Confirm** is a second look. Show the actual reference, strongest objection and accuracy together. Allow correction without rebuilding the search. In production, select a reference and record the investigator's rationale, especially when a conflict remains. Include the subject crop, reference, side-by-side and complete trail as hashed evidence. Never imply that the current confirm route already creates this bundle.

## 4. Authorize work, then judge its findings

![Editable investigation plan, scoped inputs and caps](plan.jpg)

A goal has a proposed plan. Show editable steps, data touched, destinations, recipes and caps before approval. Approval covers the reviewed scope. Pause before any expansion, and make the change visible. Inside that scope the agent works in rounds. Keep the same action names and trail ordering across agents. The geolocation solver, clue vocabulary and outside-tools consent stay specific to geolocation.

![Proposed account, quoted passage, counterpoint and edit control](finding.jpg)

Here the caption credits a **reference** photograph. It does not identify the uploader of the subject. The investigator can preserve that narrower statement, correct it or reject it. Store the citation and original proposal alongside any edit. The goal can remain unanswered even after a useful finding is accepted.

![Entity graph with location and account added by separate decisions](graph.jpg)

The **Graph** inspector starts with one statement and its source. In production, each property may have multiple, conflicting statements. Show observed time, confidence, adapter, job and evidence per value. Expand neighbors on demand, retain source/schema/time filters and provide a keyboard list alternative. Weak identities need merge review and undo. Cross-case matches open a visibly different case, never a silent join.

Offer only compatible actions. Accounts lead to username, profile or earliest-copy work. Organizations lead to officers and screening. Domain lookups can become one reusable recipe. Show route, disclosure, cost and disabled reason before running sensitive pivots. Keep breach, email, phone and Tor-only tools in the same capability menu with policy checks. A later provider adds an action to a type, not another top-level screen.

## 5. Separate the clocks

![Timeline of source claims with a selected import record](timeline.jpg)

**Timeline** keeps reported, observed and captured times distinct. The subject existed by 10:16 UTC. An 08:10 page date belongs to another image. Show the source's original timestamp, offset, precision, trust basis and any conflicting bounds. Unknown zones stay unknown. Render windows as intervals. Place items without defensible estimates in an undated group. A confirmed place can start a time-window run. An incident groups media by Event with synchronized map selection, without implying video alignment.

![Vessel replay at the perimeter crossing](watch.jpg)

**Watch** has a different clock. A monitor sees a change at a time. It does not date a photograph. Clicking an alert should replay that interval, highlight the boundary and show source freshness. Keep live and historical states visibly distinct, stop following live on scrub, mark gaps instead of drawing invented paths and expose backoff, paused and expired history. Flights use the same time controls. Integrity alerts link to the affected item. A channel monitor can queue capture and analysis without adding an AI claim to the record.

## 6. Hand over a checkable result

![Reader preview with the unresolved conflict, citations and evidence manifest](report.jpg)

The **Report** pairs a reader's preview with the inclusion list. The sample follows the decisions above. A production author selects statements, evidence, notes, a graph snapshot and bundles. Cite precise passages, frames and time bounds. Omit uncited generated sentences and review any AI draft before export. Show missing inputs, redactions and a final inventory before starting the export job. Package self-contained HTML printable to PDF and a ZIP with hashes and offline verification. Distinguish a missing signature from an invalid one.

The same comparison area can show a forensic overlay with the original, parameters and advisory warning, or matched satellite extents with acquisition times, cloud cover, attribution and a swipe divider. Save derived comparisons with both sources. A missing Content Credentials manifest proves nothing. These are extensions to the design, outside the interactive sample.
