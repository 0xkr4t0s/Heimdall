# 0014 — Browser contexts don't announce automation

- **Status:** Accepted (owner decision, 2026-10-04)
- **Date:** 2026-10-04
- **Related requirements:** MV-003; [ADR-0002](0002-browser-automation-for-search-engines.md), [ADR-0012](0012-browser-runtime.md)

## Context
Chromium driven by Playwright sets `navigator.webdriver = true` (the `AutomationControlled` Blink feature). Checked live on 2026-10-04: Bing answers the image upload (`POST /images/kblob?iss=sbiupload`) with HTTP 400 while it's set, and 200 without it. Google sends the same upload to its "unusual traffic" page. ADR-0002 already decided that engines are used through their normal web UIs at human pace, with a stable, boring browser (04 §5.1).

## Decision
`core.egress.BROWSER_ARGS` includes `--disable-blink-features=AutomationControlled` for every browser context the runtime launches. Nothing else about the browser is disguised: no fingerprint randomisation and no user-agent spoofing. CAPTCHAs are still solved by the operator through the live view (UI-003), never automatically.

## Alternatives considered
- **Keep the default:** Bing's upload can't work at all, and Google challenges more often.
- **Per-adapter opt-in:** more settings for no gain; every engine adapter would turn it on.
- **Stealth plugins (patched fingerprints, spoofed plugins):** more surface to maintain and against 04 §5.1's "stable and boring" rule. Not needed for what we saw.

## Consequences
- Engines see an ordinary Chromium. Challenges still happen on fresh profiles (Google reCAPTCHA, TinEye's Cloudflare check) and are handed to the operator.
- If an engine starts refusing uploads again, check this first, before selectors.
