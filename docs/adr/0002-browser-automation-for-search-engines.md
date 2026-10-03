# 0002 — Browser automation instead of search APIs

- **Status:** Accepted (owner decision, 2026-10-03)
- **Date:** 2026-10-03
- **Related requirements:** MV-001, MV-003, G4, INV-007, EVD-003/004

## Context
The flagship feature needs Google Lens, Yandex, Bing and TinEye. Google Lens and Yandex have no official reverse-image API. Bing's Search APIs, including Visual Search, were retired in August 2025. Third-party search-results (SERP) APIs cost money per query and have their own limits. Heimdall is private and for one operator, and its owner wants to avoid unnecessary API spend.

## Decision
Search engines and websites without a suitable free API are driven through their **normal web UIs**, using Playwright and real Chromium, with persistent profiles, human-paced interaction and DOM/embedded-JSON parsing. Paid APIs are used only where no free option is good enough, and are switched off until a key is configured.

## Alternatives considered
- **SERP APIs (SerpApi etc.):** reliable, but recurring cost per query and still limited. Kept as a possible future fallback adapter, not the default.
- **Official APIs only:** impossible for Lens/Yandex, and Bing's has been retired.
- **Headless HTTP scraping without a browser:** breaks quickly against modern bot protection and JS-rendered result pages.

## Consequences
- Engines change their pages, so selectors must be data (`selectors.yaml`), versioned, and watched by daily canaries ([08](../08-test-plan.md)).
- CAPTCHAs will happen. A human handoff (UI-003) is a core feature, not an edge case.
- Throughput is limited by careful pacing (roughly 1 search per 20–30 s per profile on strict engines). Fusion and the UI must stream partial results.
- Needs a browser-worker container with Xvfb + noVNC and persistent profile volumes.
