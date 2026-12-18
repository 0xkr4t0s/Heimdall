# 0003 — Technology stack

- **Status:** Superseded by [0043](0043-rust-backend-rewritten-bottom-up-switched-once.md) for the backend (2026-12-18). The frontend choices stand, and the Python backend described here is the frozen reference until the switch.
- **Date:** 2026-10-03

## Context
The stack must suit (a) the OSINT ecosystem, (b) AI coding agents, which do best on mainstream, well-documented tools, and (c) one machine and one operator.

## Decision
- **Backend:** Python 3.12+ with `uv`; FastAPI + Pydantic v2; SQLAlchemy 2 (async) + Alembic; structlog; httpx. Python because Maigret, Sherlock, SpiderFoot, yt-dlp, followthemoney, imagehash, PySceneDetect and most OSINT tools are Python.
- **Browser automation:** Playwright for Python (async).
- **Frontend:** TypeScript + React + Vite, TanStack Query/Router/Table, Tailwind v4 with shadcn/ui components ([ADR-0011](0011-shadcn-ui-component-layer.md)); Cytoscape.js for graphs; MapLibre GL JS + deck.gl for maps; an OpenAPI-generated client.
- **Quality:** ruff, pyright, pytest, import-linter; eslint, tsc, vitest, Playwright Test.

## Alternatives considered
- **Go or TypeScript backend:** good performance, but loses direct use of the Python OSINT libraries.
- **Django:** heavier. FastAPI's async model fits SSE, Playwright and arq better.
- **Neo4j-centric graph UI tooling:** see ADR-0004.

## Consequences
One language across API, workers and adapters. CPU-heavy media work runs in worker processes, not in the API.
