"""Parity data and fixtures for the `heimdall-api` crate (card R21, ADR-0043), written by the Python
reference (`heimdall/api/app.py` with FastAPI 0.142.2 and Starlette 1.7.0 as `backend/uv.lock` pins
them).

What it writes:

- `crates/heimdall-api/data/mimetypes.json`: Python's built-in `mimetypes` tables (`types_map`,
  `encodings_map`, `suffix_map`), which Starlette's `FileResponse` reads through `guess_type` to
  label the SPA's files. The backend image has no `/etc/mime.types`, so only the built-in tables
  count.
- `crates/heimdall-api/data/swagger_ui.html` and `swagger_oauth2_redirect.html`: the pages FastAPI
  serves at `/api/docs` and `/docs/oauth2-redirect`.
- `crates/heimdall-api/data/openapi.json`: the part of the frozen `frontend/src/api/openapi.json`
  that no mounted crate exports yet: the health route (this crate's own) and the routes of
  `heimdall-graph`, `heimdall-jobs`, `heimdall-fusion` and `heimdall-maps`, with every schema
  they reach.
- `crates/heimdall-api/tests/fixtures/mimetypes.json`: `guess_type` on file names.
- `crates/heimdall-api/tests/fixtures/routing.json`: how the real application routes odd paths,
  methods and encodings, asked without a session so every route answers before it touches the
  database: 401 where a route takes the request, the catch-all's 404 where none does, 405, and the
  public pages.
- `crates/heimdall-api/tests/fixtures/spa.json`: the SPA mount (`_mount_spa`) over a made-up build
  directory: the files it holds (with fixed modification times), and every answer's status,
  headers and body.

Run it from the repository root with the backend's environment (`cd backend && uv sync --frozen`):

    PYTHONPATH=backend backend/.venv/bin/python scripts/rust_parity/api_fixtures.py

No service is needed. Every value is made up, and a rerun writes the same files. `--check` writes
nothing and fails when the committed files differ.
"""

from __future__ import annotations

import argparse
import asyncio
import difflib
import hashlib
import json
import mimetypes
import os
import sys
import tempfile
from pathlib import Path
from typing import Any
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "crates" / "heimdall-api"
FROZEN = ROOT / "frontend" / "src" / "api" / "openapi.json"

# The frozen document's paths whose crate exports no OpenAPI part of its own, so this crate holds them.
HELD = {
    "health": ["/api/health"],
    "heimdall-graph": [
        "/api/cases/{case_id}/entities",
        "/api/entities/{entity_id}",
        "/api/cases/{case_id}/graph",
        "/api/cases/{case_id}/graph/facets",
        "/api/cases/{case_id}/merge-suggestions",
        "/api/cases/{case_id}/merge-suggestions/{suggestion_id}/accept",
        "/api/cases/{case_id}/merge-suggestions/{suggestion_id}/reject",
        "/api/entities/merge",
        "/api/entities/{entity_id}/split",
        "/api/entities/{entity_id}/merges",
        "/api/merges/{merge_id}/undo",
        "/api/cases/{case_id}/cross-case-matches",
        "/api/entities/{entity_id}/cross-case-matches",
        "/api/cases/{case_id}/ai/proposals",
        "/api/ai/proposals/{proposal_id}/accept",
        "/api/ai/proposals/{proposal_id}/reject",
    ],
    "heimdall-jobs": [
        "/api/cases/{case_id}/jobs",
        "/api/cases/{case_id}/captures",
        "/api/jobs/{job_id}",
        "/api/jobs/{job_id}/cancel",
        "/api/runs/{run_id}/resume",
        "/api/jobs/{job_id}/results",
        "/api/jobs/{job_id}/events",
        "/api/adapters",
        "/api/adapters/{name}",
        "/api/entities/{entity_id}/pivots",
        "/api/cases/{case_id}/ai/extract",
    ],
    "heimdall-fusion": ["/api/fusion/{job_id}", "/api/fusion/{job_id}/graph", "/api/thumbs"],
    "heimdall-maps": [
        "/api/map/config",
        "/api/map/basemap.pmtiles",
        "/api/map/fonts/{fontstack}/{glyph_range}.pbf",
        "/api/map/sprites/{name}",
        "/api/map/tiles/{source}/{z}/{x}/{y}",
    ],
}

# Routes no crate on `main` serves yet, and the card that brings them (crates/heimdall-api/README.md).
NOT_MOUNTED = {
    "/api/runs/{run_id}/handoff": "R25",
    "/api/cases/{case_id}/ai/summary": "R21 after A20",
    "/api/cases/{case_id}/ai/suggestions": "R21 after A21",
}

FIXED_MTIME_NS = 1_766_000_000_123_456_789


def dumps(value: Any) -> str:
    return json.dumps(value, indent=1, ensure_ascii=False, sort_keys=False) + "\n"


def dumps_lines(items: list[Any]) -> str:
    """A list with one item per line (the exchange fixtures stay small and diff by request)."""
    return (
        "[\n" + ",\n".join(json.dumps(i, ensure_ascii=False, separators=(",", ":")) for i in items) + "\n]\n"
    )


# --- mimetypes ------------------------------------------------------------------------------------


def mime_tables() -> dict[str, Any]:
    db = mimetypes.MimeTypes()  # the built-in tables only: no system files are read into it
    return {
        "types_map": dict(sorted(db.types_map[True].items())),
        "encodings_map": dict(sorted(db.encodings_map.items())),
        "suffix_map": dict(sorted(db.suffix_map.items())),
    }


MIME_NAMES = [
    "/srv/web/index.html",
    "/srv/web/assets/app-3f2a.js",
    "/srv/web/assets/app.css",
    "/srv/web/favicon.ico",
    "/srv/web/logo.svg",
    "/srv/web/logo.svgz",
    "/srv/web/a.png",
    "/srv/web/a.PNG",
    "/srv/web/a.Png",
    "/srv/web/font.woff",
    "/srv/web/font.woff2",
    "/srv/web/font.ttf",
    "/srv/web/font.otf",
    "/srv/web/manifest.webmanifest",
    "/srv/web/data.json",
    "/srv/web/app.js.map",
    "/srv/web/robots.txt",
    "/srv/web/noext",
    "/srv/web/.hidden",
    "/srv/web/.hidden.js",
    "/srv/web/..js",
    "/srv/web/a.b.c.js",
    "/srv/web/a.js.gz",
    "/srv/web/a.js.GZ",
    "/srv/web/a.js.br",
    "/srv/web/a.css.bz2",
    "/srv/web/a.tar.xz",
    "/srv/web/a.tgz",
    "/srv/web/a.TGZ",
    "/srv/web/a.taz",
    "/srv/web/a.tz",
    "/srv/web/a.tbz2",
    "/srv/web/a.txz",
    "/srv/web/a.gz",
    "/srv/web/dir.d/file",
    "/srv/web/a.wasm",
    "/srv/web/a.mjs",
    "/srv/web/a.webp",
    "/srv/web/a.avif",
    "/srv/web/a.mp4",
    "/srv/web/a.pdf",
    "/srv/web/a.xml",
    "/srv/web/a.csv",
    "/srv/web/a.md",
    "/srv/web/a.unknownext",
    "/srv/web/a.",
    "/srv/web/a.JS",
    "/srv/web/ünï.js",
    "/srv/web/a b.css",
    "/srv/web/a:b.js",
    "/srv/web/C:/x.js",
    "/srv/web/a.html.Z",
    "/srv/web/a.svg.gz",
    "relative/a.js",
    "a.js",
    ".js",
    "",
    "/",
    "/srv/web/a.json.gz.gz",
    "/srv/web/a.zip",
    "/srv/web/a.gif",
    "/srv/web/a.jpg",
    "/srv/web/a.jpeg",
    "/srv/web/a.ico.gz",
]


def mime_fixture() -> list[dict[str, Any]]:
    db = mimetypes.MimeTypes()
    out = []
    for name in MIME_NAMES:
        mime, encoding = db.guess_type(name)
        out.append({"name": name, "type": mime, "encoding": encoding})
    return out


# --- OpenAPI --------------------------------------------------------------------------------------


def refs(value: Any, found: set[str]) -> None:
    if isinstance(value, dict):
        ref = value.get("$ref")
        if isinstance(ref, str) and ref.startswith("#/components/schemas/"):
            found.add(ref.rsplit("/", 1)[1])
        for v in value.values():
            refs(v, found)
    elif isinstance(value, list):
        for v in value:
            refs(v, found)


def held_openapi() -> dict[str, Any]:
    doc = json.loads(FROZEN.read_text())
    paths: dict[str, Any] = {}
    for owner_paths in HELD.values():
        for path in owner_paths:
            if path not in doc["paths"]:
                sys.exit(f"{path} is not in the frozen document")
            paths[path] = doc["paths"][path]
    names: set[str] = set()
    refs(paths, names)
    schemas = doc["components"]["schemas"]
    todo = list(names)
    while todo:
        more: set[str] = set()
        refs(schemas[todo.pop()], more)
        for name in more - names:
            names.add(name)
            todo.append(name)
    return {"paths": paths, "components": {"schemas": {n: schemas[n] for n in sorted(names)}}}


# --- the application ------------------------------------------------------------------------------


class _NoEnqueue:
    async def enqueue(self, *args: Any, **kwargs: Any) -> None:  # pragma: no cover - never called
        raise AssertionError("no request here queues anything")


class _NoTiles:
    async def request(self, *args: Any, **kwargs: Any) -> bool:  # pragma: no cover - never called
        raise AssertionError("no request here asks for a tile")


def _clean_env() -> None:
    # Starlette's `guess_type` reads the system's tables too; the backend image has none, so neither
    # does this run.
    mimetypes.knownfiles = []
    mimetypes.init()
    for name in list(os.environ):
        if name.upper().startswith("HEIMDALL_"):
            del os.environ[name]


def make_app(web_dist: Path | None) -> Any:
    from heimdall.adapters.registry import Registry
    from heimdall.api.app import create_app
    from heimdall.core.config import Settings

    # Nothing here reaches a database or Redis: both connect on first use, and no request gets that far.
    # The lifespan creates the evidence directory, so it gets a scratch one (the default `/evidence`
    # isn't writable on CI).
    settings = Settings(
        web_dist=web_dist,
        evidence_dir=Path(tempfile.mkdtemp(prefix="heimdall-api-fixtures-")),
        db={"url": "postgresql+asyncpg://nobody:nothing@127.0.0.1:1/none"},
        redis_url="redis://127.0.0.1:1/0",
    )
    return create_app(
        settings, registry=Registry.discover(environ={}), enqueuer=_NoEnqueue(), tiles=_NoTiles()
    )


def encode_body(body: bytes) -> dict[str, Any]:
    try:
        return {"text": body.decode("utf-8")}
    except UnicodeDecodeError:
        return {"sha256": hashlib.sha256(body).hexdigest(), "size": len(body)}


async def asgi(app: Any, req: dict[str, Any]) -> dict[str, Any]:
    """One request as uvicorn hands it over: the path split from the query at the first `?` and
    percent-decoded (`urllib.parse.unquote`), the raw path kept, no other normalisation."""
    raw = req["path"].encode("ascii")
    raw_path, _, query = raw.partition(b"?")
    headers = [(b"host", b"testserver")]
    headers += [(k.lower().encode("latin-1"), v.encode("latin-1")) for k, v in req.get("headers", {}).items()]
    scope = {
        "type": "http",
        "asgi": {"version": "3.0", "spec_version": "2.4"},
        "http_version": "1.1",
        "method": req["method"],
        "scheme": "http",
        "path": unquote(raw_path.decode("ascii")),
        "raw_path": raw_path,
        "query_string": query,
        "root_path": "",
        "headers": headers,
        "client": ("127.0.0.1", 50000),
        "server": ("testserver", 80),
        "state": {},
    }
    sent = False

    async def receive() -> dict[str, Any]:
        nonlocal sent
        if not sent:
            sent = True
            return {"type": "http.request", "body": b"", "more_body": False}
        await asyncio.sleep(3600)
        return {"type": "http.disconnect"}

    messages: list[dict[str, Any]] = []

    async def send(message: dict[str, Any]) -> None:
        messages.append(message)

    try:
        await app(scope, receive, send)
    except Exception:  # noqa: BLE001 - ServerErrorMiddleware answers first, then re-raises
        pass
    start = next(m for m in messages if m["type"] == "http.response.start")
    body = b"".join(m.get("body", b"") for m in messages if m["type"] == "http.response.body")
    if req["method"] == "HEAD":
        body = b""  # uvicorn sends no body for HEAD
    return {
        "request": req,
        "status": start["status"],
        "headers": [[k.decode("latin-1"), v.decode("latin-1")] for k, v in start["headers"]],
        "body": encode_body(body),
    }


async def play(app: Any, requests: list[dict[str, Any]]) -> list[dict[str, Any]]:
    async with app.router.lifespan_context(app):
        return [await asgi(app, req) for req in requests]

# A newline in the path (from `%0A`): a route's `{param}` (`[^/]+`) takes it, the catch-all's
# `{path:path}` (`.*`) doesn't, and `$` matches before one final newline. Hand-picked, plus what a
# 6,000-request random walk over the route table found different before these were matched.
NEWLINE_REQUESTS = [
    ("GET", "/api/cases/%0A"),
    ("GET", "/api/cases/x%0A"),
    ("GET", "/api/cases/x/evidence%0A"),
    ("POST", "/api/cases%0A"),
    ("GET", "/api/cases%0A/"),
    ("GET", "/api/nothing%0A"),
    ("OPTIONS", "/api/nothing%0A"),
    ("HEAD", "/api/nothing%0A"),
    ("GET", "/api/%0A"),
    ("GET", "/api/%0A%0A"),
    ("GET", "/api/%0Ax"),
    ("GET", "/api%0A"),
    ("GET", "/api/openapi.json%0A"),
    ("HEAD", "/api/docs%0A"),
    ("GET", "/docs/oauth2-redirect%0A"),
    ("GET", "/docs/oauth2-redirect/%0A"),
    ("GET", "/x%0Ay"),
    ("GET", "/x%0Ay/"),
    ("GET", "/api/map/config%0A"),
    ("GET", "/api/map/CONFIG"),
    ("GET", "/api/map/BASEMAP.PMTILES"),
    ("GET", "/api/map/fonts"),
    ("GET", "/api/map/x"),
    ("POST", "/api/map/x"),
    ("GET", "/api/map/fonts/Noto/0-255.pbf%0A"),
    ("GET", "/api/map/fonts/Noto/%0A.pbf"),
    ("PATCH", "/api/jobs/%0A/events"),
    ("DELETE", "/api/CASES/%0Ax1/ai/usage"),
    ("POST", "/api/geoint/candidates/%0A/confirm/"),
    ("HEAD", "/api/cases/%0A/entities/"),
    ("GET", "/api/cases/%0A/ENTITIES"),
    ("POST", "/api/cases/%0A/notes/"),
    ("GET", "/api/jobs/-1%0A/"),
    ("PUT", "/api/jobs/%0A/events"),
    ("GET", "/api/entities/%0A/cross-case-matches/"),
    ("POST", "/api/evidence/a+b%0A/verify/"),
    ("GET", "/api/map/tiles/-1%E2%80%8B//%0Aa+b/a+b"),
    ("DELETE", "/api/map/tiles/%0A/a+b/@01HZZZZZZZZZZZZZZZZZZZZZZZ/a%20b%3B/"),
    ("PATCH", "/api/geoint/investigations/%0A%2F"),
    ("POST", "/api/geoint/CANDIDATES/.%0A/confirm"),
    ("POST", "/api/cases/%0A/merge-suggestions/a%2Fba%2Fb/reject"),
    ("GET", "/api/geoint/investigations/%0A/space/%09"),
    ("GET", "/api/cases/%0A/graph?x=%0A"),
]


def routing_requests() -> list[dict[str, Any]]:
    doc = json.loads(FROZEN.read_text())
    reqs: list[dict[str, Any]] = []

    def add(method: str, path: str) -> None:
        reqs.append({"method": method, "path": path})

    skip = set(NOT_MOUNTED) | {"/api/health", "/api/auth/login"}
    for template, ops in doc["paths"].items():
        if template in skip:
            continue
        methods = [m.upper() for m in ops if m != "parameters"]
        segments = template.split("/")
        params = [i for i, s in enumerate(segments) if "{" in s]

        def fill(values: dict[int, str]) -> str:
            parts = []
            for i, s in enumerate(segments):
                if i in values:
                    # `{glyph_range}.pbf`: only the placeholder is replaced.
                    head, _, rest = s.partition("{")
                    _, _, tail = rest.partition("}")
                    parts.append(head + values[i] + tail)
                else:
                    parts.append(s)
            return "/".join(parts)

        plain = fill({i: "x1" for i in params})
        for method in methods:
            add(method, plain)
        # The other methods the catch-all takes, OPTIONS, and HEAD.
        for method in ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "HEAD"]:
            if method not in methods:
                add(method, plain)
        method = methods[0]
        add(method, plain + "/")
        add(method, plain.replace("/api/", "/api//", 1))
        add(method, plain + "%2F")
        add(method, plain.replace("/api/", "/%61pi/", 1))
        literal = next((i for i, s in enumerate(segments) if i > 1 and "{" not in s and s), None)
        if literal is not None:
            seg = segments[literal]
            enc = "%" + format(ord(seg[0]), "02X") + seg[1:]
            add(method, plain.replace("/" + seg, "/" + enc, 1))
            add(method, plain.replace("/" + seg, "/" + seg.upper(), 1))
        for i in params:
            for value in [
                "",
                "a%2Fb",
                "%2F",
                "%2e%2e",
                "..",
                ".",
                "a%20b",
                "%C3%A9",
                "%FF",
                "%25",
                "a%3Fb",
                "a+b",
                "%00",
            ]:
                add(method, fill({j: ("x1" if j != i else value) for j in params}))
    for method in ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "HEAD"]:
        for path in [
            "/api",
            "/api/",
            "/api//",
            "/api/nope",
            "/api/nope/",
            "/api/%6Eope",
            "/nope",
            "/",
            "//",
            "/api/openapi.json",
            "/api/docs",
            "/docs/oauth2-redirect",
            "/api/openapi.json/",
            "/api/docs/",
            "/docs/oauth2-redirect/",
            "/api/%64ocs",
            "/%64ocs/oauth2-redirect",
        ]:
            add(method, path)
    add("GET", "/api/n%C3%B6pe")
    add("GET", "/api/n%F6pe")
    add("GET", "/api/a%2Fb")
    add("GET", "/api/cases%3Fx")
    for method, path in NEWLINE_REQUESTS:
        add(method, path)
    return reqs


SPA_FILES: list[tuple[str, bytes]] = [
    ("web/index.html", b'<!doctype html><title>Heimdall</title><div id="root"></div>\n'),
    ("web/assets/app-3f2a.js", b"console.log('heimdall');\n" * 40),
    ("web/assets/app.css", b"body{margin:0}\n"),
    ("web/assets/font.woff2", bytes(range(256)) * 4),
    ("web/favicon.ico", b"\x00\x00\x01\x00icon"),
    ("web/logo.svg", b'<svg xmlns="http://www.w3.org/2000/svg"/>\n'),
    ("web/manifest.webmanifest", b'{"name":"Heimdall"}\n'),
    ("web/data.json", b'{"a":1}\n'),
    ("web/noext", b"plain\n"),
    ("web/UPPER.JS", b"x\n"),
    ("web/a.js.gz", b"\x1f\x8b\x08\x00fake"),
    ("web/.hidden", b"dot\n"),
    ("web/sp ace.txt", b"space\n"),
    ("web/ünï.txt", b"unicode\n"),
    ("web/sub/index.html", b"<p>sub</p>\n"),
    ("secret.txt", b"outside the build\n"),
]
SPA_LINKS = [
    ("web/link-out.txt", "../secret.txt"),
    ("web/link-in.js", "assets/app.css"),
    ("web/link-dir", "sub"),
]


def spa_requests() -> list[dict[str, Any]]:
    reqs: list[dict[str, Any]] = []
    for path in [
        "/",
        "/index.html",
        "/assets/app-3f2a.js",
        "/assets/app.css",
        "/assets/font.woff2",
        "/favicon.ico",
        "/logo.svg",
        "/manifest.webmanifest",
        "/data.json",
        "/noext",
        "/UPPER.JS",
        "/upper.js",
        "/a.js.gz",
        "/.hidden",
        "/sp%20ace.txt",
        "/%C3%BCn%C3%AF.txt",
        "/sub",
        "/sub/",
        "/sub/index.html",
        "/assets",
        "/assets/",
        "/missing",
        "/deep/client/route",
        "/cases/01HZX/graph",
        "/%2e%2e/secret.txt",
        "/..%2Fsecret.txt",
        "/assets/..%2F..%2Fsecret.txt",
        "//etc/passwd",
        "/%2Fetc%2Fpasswd",
        "/link-out.txt",
        "/link-in.js",
        "/link-dir/index.html",
        "/api",
        "/apix",
        "/api/nope",
        "/api/",
        "/index.html/",
        "/%69ndex.html",
        "/x%00y",
        "/docs/oauth2-redirect",
        "/api/openapi.json?x=1",
        "/?q=1",
        "/missing%0A",
        "/a.js%0A",
        "/x%0Ay",
        "/x%0Ay/",
        "/api/x%0Ay",
        "/%0A",
    ]:
        reqs.append({"method": "GET", "path": path})
    for method in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS", "HEAD"]:
        reqs.append({"method": method, "path": "/"})
        reqs.append({"method": method, "path": "/assets/app.css"})
        reqs.append({"method": method, "path": "/missing"})
    reqs.append({"method": "GET", "path": "/assets/app-3f2a.js", "headers": {"Range": "bytes=0-9"}})
    reqs.append({"method": "GET", "path": "/assets/app-3f2a.js", "headers": {"Range": "bytes=5000-"}})
    reqs.append({"method": "GET", "path": "/assets/app-3f2a.js", "headers": {"Range": "nonsense"}})
    reqs.append({"method": "GET", "path": "/", "headers": {"Range": "bytes=0-4", "If-Range": '"nope"'}})
    return reqs


async def spa_fixture() -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        files = []
        for rel, data in SPA_FILES:
            p = base / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
            os.utime(p, ns=(FIXED_MTIME_NS, FIXED_MTIME_NS))
            files.append({"path": rel, "hex": data.hex()})
        for rel, target in SPA_LINKS:
            (base / rel).symlink_to(target)
        app = make_app(base / "web")
        exchanges = await play(app, spa_requests())
    # The build directory's place differs between runs; it shows nowhere in the answers.
    return {
        "mtime_ns": FIXED_MTIME_NS,
        "files": files,
        "links": [list(x) for x in SPA_LINKS],
        "exchanges": exchanges,
    }


def spa_text(fixture: dict[str, Any]) -> str:
    exchanges = fixture.pop("exchanges")
    head = json.dumps(fixture, ensure_ascii=False, indent=1)
    return head[:-2] + ',\n "exchanges": ' + dumps_lines(exchanges)[:-1] + "\n}\n"


async def routing_fixture() -> list[dict[str, Any]]:
    return await play(make_app(None), routing_requests())


def swagger_pages() -> tuple[str, str]:
    app = make_app(None)
    from fastapi.openapi.docs import get_swagger_ui_html, get_swagger_ui_oauth2_redirect_html

    html = get_swagger_ui_html(
        openapi_url=app.openapi_url,
        title=f"{app.title} - Swagger UI",
        oauth2_redirect_url=app.swagger_ui_oauth2_redirect_url,
        init_oauth=app.swagger_ui_init_oauth,
        swagger_ui_parameters=app.swagger_ui_parameters,
    )
    return html.body.decode("utf-8"), get_swagger_ui_oauth2_redirect_html().body.decode("utf-8")


def outputs() -> dict[Path, str]:
    _clean_env()
    swagger, redirect = swagger_pages()
    return {
        CRATE / "data" / "mimetypes.json": dumps(mime_tables()),
        CRATE / "data" / "swagger_ui.html": swagger,
        CRATE / "data" / "swagger_oauth2_redirect.html": redirect,
        CRATE / "data" / "openapi.json": dumps(held_openapi()),
        CRATE / "data" / "not_mounted.json": dumps(NOT_MOUNTED),
        CRATE / "tests" / "fixtures" / "mimetypes.json": dumps(mime_fixture()),
        CRATE / "tests" / "fixtures" / "routing.json": dumps_lines(asyncio.run(routing_fixture())),
        CRATE / "tests" / "fixtures" / "spa.json": spa_text(asyncio.run(spa_fixture())),
    }


# The built-in `mimetypes` tables change between 3.12 patch releases (`.md`, `.markdown` and `.rst`
# came in one), so the files taken from them are written and checked only on a Python that has those
# entries, as the backend image's 3.12.15 does; an older 3.12 (CI's system Python) skips them.
MIME_BOUND = (CRATE / "data" / "mimetypes.json", CRATE / "tests" / "fixtures" / "mimetypes.json")


def _mime_tables_current() -> bool:
    return mimetypes.types_map.get(".md") == "text/markdown"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--check", action="store_true", help="fail if the committed files differ")
    args = parser.parse_args()
    failed = False
    files = outputs()
    if not _mime_tables_current():
        if not args.check:
            sys.exit(
                f"Python {sys.version.split()[0]} has old mimetypes tables; run this on 3.12.15, the backend image's"
            )
        print(
            f"Python {sys.version.split()[0]} has old mimetypes tables: {len(MIME_BOUND)} files not checked",
            file=sys.stderr,
        )
        files = {p: t for p, t in files.items() if p not in MIME_BOUND}
    for path, text in files.items():
        if args.check:
            old = path.read_text() if path.exists() else ""
            if old != text:
                failed = True
                diff = difflib.unified_diff(
                    old.splitlines(), text.splitlines(), str(path), "regenerated", lineterm=""
                )
                print("\n".join(list(diff)[:40]))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            print(f"wrote {path.relative_to(ROOT)}")
    if failed:
        sys.exit("fixtures differ from the Python reference; rerun scripts/rust_parity/api_fixtures.py")


if __name__ == "__main__":
    main()
