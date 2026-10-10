# 0017 — Page capture: the WARC comes from the browser's own responses; noisy inputs need a case switch

- **Status:** Proposed
- **Date:** 2026-10-10
- **Related requirements:** EVD-003, EVD-004; 05 §2.5–2.6, 06 §4

## Context
EVD-003 asks for a WARC of each captured page next to the screenshot, the rendered HTML and the headers, all as evidence. The WARC should hold exactly what the browser fetched for the screenshot and HTML that were stored, through the run's egress route, so they corroborate each other. 05 §2.5 names Playwright's request interception, with MHTML through CDP as the fallback. EVD-004's archive submissions tell third parties about the target, so 06 §4 keeps them off unless switched on per case, and the case had no such switch yet.

## Decision
- **Record from response events.** `capture_page` listens to the page's `response` events while the page loads, scrolls and settles, with the browser cache off (CDP `Network.setCacheDisabled`), and writes each http(s) exchange as a request and a response record with `warcio`. The page's traffic is never intercepted or replayed, so the capture is exactly the browser's own load through the run's route.
- Playwright gives decoded bodies, so the stored response drops `Content-Encoding`/`Transfer-Encoding` and gets a `Content-Length` for what it holds. `headers.json` keeps the final document's headers as received. Request records leave out `Cookie` and `Authorization`, which are the research profile's session (05 §2.7).
- Bodies past a size cap are left out and counted, and streams that never finish are cut off after 15 s, so a page can't stall or fill the run. If the WARC can't be written, CDP `Page.captureSnapshot` gives `capture.mhtml` instead, and the manifest says which one it is.
- **Noisy inputs.** `Adapter.noisy(inp)` marks inputs that are visible to third parties, and job creation refuses them with 409 unless `core.case.noisy_actions` is on (a `PATCH /api/cases/{id}` field, audited). Archive copies are recorded on the bundle manifest's `archive_urls` through `ctx.record_archive`, which changes metadata only and is audited as `evidence.archive`.

## Alternatives considered
- **`page.route` interception (`route.fetch` + `fulfill`):** gives the raw bytes, but Playwright then makes every request itself, which changes how the page loads, and a bug in the interceptor breaks the page being captured.
- **A recording proxy (warcprox, pywb record mode) in front of the egress route:** the most faithful wire-level WARC, but it's another long-running service in the route that has to terminate TLS with its own CA trusted by the browser profiles.
- **MHTML only:** one CDP call, but it's a snapshot of the rendered page, not a record of the HTTP exchanges or their headers.
- **Checking the toggle only in the `/captures` endpoint:** the generic `/jobs` endpoint would bypass it. Checking it in job creation covers every route in, and later noisy adapters (urlscan public scans) get it for free.

## Consequences
- The WARC reflects decoded bodies, not the compressed bytes on the wire. That's recorded here and in 05 §2.5 so a reader of the evidence knows.
- Response bodies are held in memory until the WARC is written; the cap (`warc_max_mb`) bounds it.
- Save Page Now and archive.today are built from their known behaviour but not yet checked live (no route from the build sandbox). Their canaries are the first live check.
- The UI needs a switch for `noisy_actions` and the 📣 marker (06 §4); M1.11 adds the "capture page" action (MV-009).
