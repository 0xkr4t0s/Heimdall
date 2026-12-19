# From the current frontend to case review

[Design and screens](README.md) · [Roadmap](../09-roadmap.md) · [HTTP and event contract](../07-api-spec.md)

## Decisions to make if adopted

| Baseline | Proposed change | Trade-off |
| --- | --- | --- |
| [12 §§1–3](../12-ui-design.md), UI-001 · cobalt accent, global icon rail, case tabs, capped pages | Ink rail with visible case actions, a persistent case switcher, rust action colour and full-width work surfaces. Keep login, Cases, global search, adapter health, settings and sign-out global. | The 80 px rail costs 16 px over today's rail. Labels reduce the need to remember icons. Contain prose within roughly 65 characters per line even on large screens. |
| 12 §§4–5 · local time first, density changes the layout | UTC explicitly on case comparisons with the original offset at the source. Preserve local time preference elsewhere. Compact rows change spacing, never the position of evidence or actions. | UTC takes adjustment but avoids silently mixing camera, platform and collector zones. A stable selection matters during long sessions. |
| [13 §11](../13-geolocation.md#11-ui-the-geolocate-workspace-ui-006), UI-006 · three horizontal panes with a persistent trail | Stack subject over map and switch the right inspector between candidates, clues and trail. Retain keyboard-resizable separators and a full-width manual layout option in production. | More image detail at 1280 px, less visible history. Surface active round, blocked reason and urgent interventions even with Trail closed. |
| W1–W3 and X describe capabilities, some with separate tabs | Combine proposals and urgent work in Review, keep direct routes, use a shared map for checks, incidents and replay. Make Agents the home of manual jobs as well as plans, with an explicit Jobs list. | Fewer destinations to learn. A deep link must still reach the exact object with its case and selection intact. |

Keep [ADR-0011](../adr/0011-shadcn-ui-component-layer.md). Update its Light table token and tabs references if adopted. Production uses the existing shadcn/Base UI primitives, Tailwind variables, TanStack Router/Query/Table, Lucide, Cytoscape and MapLibre. Native controls, CSS, fixed graph geometry and a generated raster stand in for these in the isolated study. They are disposable. No new component library, schema, deployment mode or change to ADRs 0009, 0021–23, 0029–30, 0032–33 or 0043 is needed. Capture the owner's approved decisions in 12 and 13 before changing production defaults.

## Implementation details

- **Shell.** 62 px header, 80 px rail, 18–36 px gutters, 20 px split, 370–490 px inspector. A short laptop viewport compacts controls. Lists and inspectors scroll independently. Keep decision actions reachable, keep the chosen item in view, and restore focus to the invoking row after a dialog. Below the split threshold stack the surfaces. Keep tables horizontally scrollable. The working target is a laptop at 1280 px or wider.
- **Type and colour.** Bundled Instrument Sans at 14/20 for reading, 17 for sections, 27 for the task. Bundled JetBrains Mono at 12 for UTC, IDs and hashes. Use ink on cool gray with white working surfaces. Dark mode lifts panels above charcoal. Rust means action/selection, violet indicates machine authorship, amber needs attention, green describes a positive state or supporting check. Reserve red for destructive actions and failure. Map [the prototype variables](../../frontend/proposal/style.css) to existing semantic tokens. Pair colour with words, icons, border style and programmatic state. Check 4.5:1 text contrast, visible focus, zoom, reduced motion and high contrast modes in both themes.
- **Selection.** A case ID plus subject and selected record identify the work. Keep stable IDs in existing route parameters. Preserve scroll, crop transform, media time and filters per view in memory. Avoid copying evidence text or personal identifiers into browser storage. A citation should resolve to case, statement, exact passage/frame, evidence hash, derivation, adapter version, run and observed time where available. Explicitly label missing links. A tombstone keeps identity and disables preview. Render text as inert text. Serve thumbnails, map assets and evidence through Heimdall. No remote embeds, link unfurling, font fetches, telemetry or direct provider calls.
- **Interaction.** Ctrl/⌘ K searches the case, with a deliberate global scope switch. Group results by object, action and other case. Enter inspects, never authorizes egress. Escape closes the top layer. Keep focusable list equivalents for canvas operations, arrow-key resizing, numeric region entry and labeled controls. Preserve text drafts through navigation. Announce status changes politely without moving focus. Opening external browser control is an explicit handoff to the existing API-served session.
- **Loading and failure.** Show the selected subject while auxiliary lists load. Distinguish empty, unknown, stale and unavailable. An incomplete page of jobs cannot justify “all clear”. Keep the last successful read with its timestamp on disconnect. On reconnect resume events by job, refetch authoritative state, reconcile by stable ID and step sequence, then re-enable decisions. Never replay a write on a timer. If a job completes during review keep the selection, flag changed evidence and ask the operator to review the changed decision. Archive disables mutations. A hash mismatch takes priority and blocks packaging the affected item pending resolution.

## Agent control states

Use the generated client and the worker-owned loop in [13 §4.2](../13-geolocation.md#42-the-agent-runtime-mg7a). These are production behaviors. The prototype exercises a subset.

| Observed state | What the investigator sees and can do |
| --- | --- |
| Open / manual | Case AI policy, enabled tools and budgets. AI disabled retains manual clues, map and confirmation. Local-only limits the model, independently of adapter egress. |
| Round / tools | Round, calls and ledger spend against investigation and case/day limits. Open linked runs, partial results and sources. Feedback applies next round. Pause stops new work while active calls finish. Cancel stops in-flight jobs and drops queued calls. |
| Outside tools held | Name every held tool, payload, reason and route. With noisy actions off the tools are refused. Otherwise allow for this investigation or continue locally via Resume / Next round. Explain future calls before granting. Withdraw cancels active outside calls and restores asking. |
| Step / paused / budget / failed | Show the server's reason. Offer Next round, Resume, review limits, or open the failed run as appropriate. Raising a budget never resumes work by itself. A failed tool can coexist with usable results. A CAPTCHA offers the live browser, retry or skip. |
| Done / confirmed / closed | Inspect surviving candidates and counterevidence. Confirmation ends work. A closed investigation is read-only until reopened. Bundle creation and failure must have their own status. |
| General investigation (W2) | Goal → editable plan → one approval → rounds → challenged findings → individual accept/edit/reject. Separate plan authorization from evidence decisions. Preserve partial results and explicit scope on pause, retry and cancellation. |

## What can ship against today's API

| Slice | Existing foundation | Follow-up data or operation |
| --- | --- | --- |
| Review and collection | Case, evidence, notes, jobs, fusion, AI proposals, suggestions, merge and cross-case match queries. Current search and health routes. | Compose the first view from paginated case queries. Exact global counts, durable read state, priority and resumable case-wide updates would benefit from a case activity feed. Do not fabricate totals. |
| MG.8b / MG.9 | Geoint state, space, steps, feedback, agent controls, outside-tools decisions, candidate decisions, usage ledger and job events. | Reference selection and persisted bundle artifacts with a manifest, creation status and retry. Add frame-level links and challenge/lead provenance as those cards land. Existing confirmation writes a location, which can be displayed on its own. |
| W1 | Existing capture, metadata, fusion results, graph and investigation sources. | Time claims with trust basis, precision, intervals and source offsets, Event membership, derived forensic layers, imagery dates and swipe artifacts. Export selection, narrative citations, bundle references, job output and offline manifest. |
| W2 | Existing entity statements, applicable pivots, manual jobs, AI proposal review. | Plan ID/revision, explicit scope approval, limits, round lineage, findings and evidence spans. Server recipe catalogue, step dependencies and waiting inputs. Adapter availability and disclosure details for new pivots. |
| W3 | Existing case map and job events. | Monitor schedule, next run, health, backoff, alert diff and acknowledgement. Time-bounded positions, source freshness, retention gaps, area events and live cursor. |
| X.1–3 | Command search can start with current search and selection-aware pivots. | FtM stream import/export jobs with source artifact and validation errors. Trusted timestamp token, authority and verification result for evidence and offline checks. |

## Rollout and rollback

1. **Baseline.** Keep every existing URL. Add MSW scenarios for a long trail, missing basemap, local-only case, partial fusion and a blocked job. Measure how many view changes it takes to find a contradiction and reopen its source. Test at 1280 × 720 and wide desktop with both themes. No telemetry.
2. **First production slice.** Behind a local preference, reuse `features/geolocate` and `features/map` at the same investigation URL. Introduce the shared source inspector in Evidence. Keep today's manual controls, typed geometry, overlays, keyboard splitters and no-map behavior. Wire the real MG controls using existing mutations, job SSE and step paging. Keep current confirmation until bundles exist. Reject stale writes in the UI and reconcile after mutation.
3. **Shell and review.** Change `components/app-shell.tsx` and `features/cases/case-layout.tsx` together. Preserve Overview as case brief, Proposals as a filtered queue, Jobs and handoff under Agents, Map under Watch with locations available before tracking exists, Notes as a panel and direct page. Keep reverse search, global search and settings links. Add X.1. Test browser back, refresh, keyboard return, deleted items and cross-case navigation. Disable the preference to restore the old shell without migrating case data.
4. **Extend by wave.** Ship timeline and report before investigation plans, then monitors. Gate each action on real capabilities. Keep upcoming features out of production navigation until usable. Check a ZIP offline, verify plan approval boundaries, and replay an alert against stored samples before enabling each wave. Remove old presentations only after parity, then retire the study.

## Reproduce the screens

With Vite running on port 5173, run these from `frontend/`. Use the project's Playwright Chromium installation or set `CHROMIUM` to an installed Chromium executable.

```sh
npx tsc -p proposal
node proposal/render.mjs
# To deliberately replace the eleven JPEGs
node proposal/render.mjs --save
```

The walkthrough checks the approval boundary, source inspection, selection, rejection, replay, both themes and laptop overflow. It rejects off-origin and API requests and checks for page errors. It uses a second Vite HTML entry, outside the SPA route tree, production entry and Vitest test files. Run `npm test`, `npm run lint`, `npm run typecheck` and `npm run build` separately for the shipping application.
