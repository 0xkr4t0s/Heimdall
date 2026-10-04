# 0013 — Live view for challenge hand-off, relayed by the API

- **Status:** Proposed
- **Date:** 2026-10-04
- **Related requirements:** UI-003, NFR-002; [ADR-0012](0012-browser-runtime.md)

## Context
When a browser adapter hits a CAPTCHA, the operator has to see and use that run's real browser (UI-003). The first plan (02 §8, 06 §3, 07) published noVNC on `127.0.0.1:6080` with a one-time token. That's a second listening port and a second auth scheme to keep safe. The same one-operator, localhost/Tailscale setup is also reached through the API's origin.

## Decision
- The browser worker runs **x11vnc on its Xvfb display**, listening only on the internal Docker network. No port is published on the host.
- While a run has a browser, the worker records where its VNC server is (`liveview:run:<run_id>` in Redis), and removes the record when the browser closes.
- **`POST /api/runs/{run_id}/handoff`** (signed in, CSRF) checks that the run is `needs_human` and has a live browser, writes an audit entry, and returns a **one-time token** (60 s, single use) as `ws_path`.
- **`WS /api/runs/{run_id}/live-view?token=…`** needs the session cookie, a same-origin `Origin` header (against cross-site WebSocket hijacking) and the unused token for that run. The API then relays bytes between the WebSocket and the worker's VNC port.
- The UI uses noVNC's RFB client (`@novnc/novnc`, loaded only on the hand-off page) at `/cases/:id/jobs/:jobId/handoff/:runId`, with **Resume job** next to it.
- Profile warm-up reuses the same path: the `browser_warmup` adapter opens another browser adapter's profile (`Adapter.browser_of`) and waits for the operator.

## Alternatives considered
- **noVNC served by the worker on `127.0.0.1:6080`:** a second published port with its own token check, and it breaks behind Tailscale unless that port is forwarded too.
- **A CDP screencast:** no extra server, but input forwarding (mouse, keyboard, IME) would be ours to build, and CAPTCHA widgets are sensitive to synthetic input.
- **A VNC password:** x11vnc runs without one, like Postgres and Redis on the same internal network. The API is the only published entry point, and it requires session, origin and token.

## Consequences
- Remote access needs nothing beyond the API's origin (Tailscale serve or an SSH tunnel to 8080).
- Each browser worker shows one display, so it runs one browser job at a time (`max_jobs = 1`, as before). More concurrency means more browser workers, each registering its own address.
- A WebSocket route isn't in the OpenAPI document. Its auth is covered by dedicated tests (`tests/integration/test_liveview.py`), not by the OpenAPI-driven 401 sweep.
