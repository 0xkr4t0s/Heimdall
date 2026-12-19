# 0046 — The Rust browser runtime drives Playwright's own driver (playwright-rs)

- **Status:** Accepted (card R25, 2026-12-19; the dependency licence exception was chosen by the owner on the card's decision). Keeps [ADR-0002](0002-browser-automation-for-search-engines.md) and [ADR-0012](0012-browser-runtime.md); amends their language only.
- **Date:** 2026-12-19
- **Related requirements:** UI-003, NFR-003, NFR-009, NFR-012

## Context
The Python browser worker drives Chromium with Playwright for Python: one persistent context per run on a leased profile, headed in Xvfb, with the egress route's proxy, locale and timezone ([ADR-0012](0012-browser-runtime.md)). [ADR-0043](0043-rust-backend-rewritten-bottom-up-switched-once.md) rewrites the backend in Rust and left this one choice open: a Rust Playwright binding, or keep the browser worker in Python. The plan said a spike would settle it.

What the browser adapters need from the driver, counted over the Python adapters (`capture_page`, `web_search`, `revimg_yandex`, `revimg_google_lens`, `geo_streetview`, `browser_warmup`) and the test kit: a persistent context with launch options (proxy with credentials, locale, timezone, viewport, no service workers, no downloads, sandbox switch), Playwright's own selectors (`button:has-text("Accept all")`, `text=/unusual traffic/i`, used in every `selectors.yaml`), locators (`first`, `count`, `is_visible`, `click`, `inner_text`, `get_attribute`, `wait_for`, `set_input_files`), the file chooser, the mouse wheel, `evaluate`, `title`, `content`, full-page screenshots, `goto` and `reload` with their responses (status, headers, body, redirect chain, TLS details), `response` events, request routing (`route`, `fallback`, `abort`, `unroute`), and CDP sessions with events (`Browser.getVersion`, `Page.captureSnapshot` for MHTML, `Fetch.*`, `Network.*`).

## The spike (2026-12-18, in the cloud container)
`playwright-rs` 0.22.0 (Apache-2.0, driver Playwright 1.65.2) against the Chromium installed there, headless and headed under `xvfb-run`. Every call above worked: the persistent context with locale, timezone and viewport as set (`navigator.webdriver` false), routes fulfilling and aborting, `response` events, the file chooser and `set_input_files`, the mouse wheel (after a mouse move, as in a real browser), `evaluate`, CDP `Browser.getVersion` and an MHTML snapshot, full-page PNG screenshots, and all of the Playwright-only selectors. A launch took about 0.9 s. One quirk: the binding's `CDPSession::send` returns the CDP answer wrapped in `{"result": …}`; the runtime reads both shapes.

Not covered in the cloud, and not part of this decision: real search engines and their bot checks, and the VNC hand-off on a real display. The binding runs Microsoft's own driver, the program Playwright for Python also runs, so the browser behaves as before; the adapter canaries (A22–A27, live, on the owner's machine) check the real sites.

## Decision
- **`heimdall-browser` drives Chromium through `playwright-rs`**, the binding that speaks Playwright's protocol to Microsoft's Node driver. Selectors, auto-waiting and browser behaviour are Playwright's own, so `selectors.yaml` files move across unchanged.
- **One driver and one Chromium per run**, started on the leased profile and stopped when the run ends, as the reference starts `async_playwright()` per session (NFR-003).
- **The driver is a program beside the binary.** The binding's build script assembles it (npm's `playwright-core` plus a pinned Node) into the user cache; `PLAYWRIGHT_DRIVER_PATH` points at another copy (a directory holding `node` and `package/cli.js`). Chromium is installed by that driver (`npx playwright-core@1.65.2 install chromium chromium-headless-shell`, the version the binding pins), so the browser revision always matches the driver. The Rust image (card R22/R26) installs both; this card changes no image.
- **The SDK's `BrowserPage` trait stays the adapters' view of the page.** `heimdall-browser` implements it over Playwright's `Page`, and its `PlaywrightPage` exposes the Playwright page for what the trait doesn't carry yet. Each browser adapter card (A22–A27) widens the SDK trait by the calls it ports, implemented in `heimdall-browser` in the same change: the exception to "one card, one crate" that the trait's two halves need.
- **A Playwright error on a page call** is `Timeout` (Playwright's timeout) or `SourceUnavailable` (anything else) with the reference's message (`TimeoutError: …`, `Error: …`). The reference let Playwright's exception through and the run ended as `InternalError`; Rust adapters return typed errors.
- **Licence exception:** `playwright-rs` pulls in `option-ext` (MPL-2.0, through `dirs`). `deny.toml` allows MPL-2.0 for that crate only (owner's choice on the card).

## Alternatives considered
- **Keep the browser worker in Python.** The Rust worker would hand browser runs to a Python process, the browser adapters would stay Python, and the Rust adapter crates A22–A27 would have nothing to port to. A second runtime with its own settings, logging and run context remains until someone ports it anyway.
- **chromiumoxide** (raw CDP, MIT/Apache, no Node). Chromium only, which is all Heimdall uses, but no Playwright selector engine: every `:has-text()` and `text=/…/` in the selector files would need an engine of our own, and auto-waiting, the file chooser and routing would be rewritten by hand. The browser would also look different to bot checks than the Playwright it replaces.
- **Patching `dirs` out instead of the licence exception.** Avoids MPL code but carries a `[patch.crates-io]` stub through every binding upgrade.

## Consequences
- The binding is pre-1.0; an upgrade can change its API. It is used in one crate, so an upgrade touches `heimdall-browser` only. The driver version moves with the binding; the image and CI install the browser for the version the binding pins.
- Node stays in the browser image (it already does: the Python Playwright ships its own Node driver).
- CI installs Chromium for the pinned driver before the offline test run; the browser tests pass without running where no browser can start, except in CI (`HEIMDALL_TEST_REQUIRE_SERVICES=1`).
- The live-view routes (`POST /api/runs/{id}/handoff` and the WebSocket relay to the worker's VNC server, `api/routes/liveview.py`) live in this crate (`routes`), and `heimdall-api` mounts them: the hand-off behind the sign-in layer, the WebSocket outside it (it checks the session cookie, origin and one-time token itself, as the reference did). FastAPI leaves WebSocket routes out of the OpenAPI document, so the API's Starlette-style router lists `LIVE_VIEW_PATH` separately and sends only WebSocket requests there.
