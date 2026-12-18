"""Parity fixtures for the `heimdall-http` crate (card R5, ADR-0043), written by the Python reference.

The Rust tests in `crates/heimdall-http/tests/parity.rs` read what this writes and must agree with it.
Most of it comes from a small FastAPI app built from the reference's own pieces: the problem handlers
of `heimdall.api.problems`, `current_operator` of `heimdall.api.deps` (with a made-up session store in
place of the database) and the security headers of `heimdall.api.app`. The Rust tests build the same
app from `heimdall-http` and replay every request. The rest are tables of the parsers FastAPI and
Starlette use under the API: query strings, cookies, scalar parameters, cursors, SSE lines and the
OpenAPI naming rules.

Run it from the repository root, on Python 3.12 as the backend image runs it (base64 decoding changed
in later 3.13 releases), with the library versions in `backend/uv.lock`:

    PYTHONPATH=backend uv run --no-project --python 3.12 --with fastapi==0.142.2 --with starlette==1.7.0 \
        --with pydantic==2.13.5 --with pydantic-settings==2.15.0 --with httpx --with httpx2 --with structlog \
        --with cryptography --with "sqlalchemy[asyncio]" --with arq --with redis --with playwright \
        --with argon2-cffi --with pyotp --with python-ulid python scripts/rust_parity/http_fixtures.py

Every value is made up, and a rerun writes the same files.
"""

from __future__ import annotations

import ast
import base64
import binascii
import json
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Annotated, Any, Literal

from fastapi import FastAPI, Header, Query, Request, Response
from fastapi.exceptions import RequestValidationError
from fastapi.responses import StreamingResponse
from heimdall.api import deps
from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation, problem_response
from heimdall.auth.service import CurrentOperator
from pydantic import BaseModel, Field, TypeAdapter, ValidationError
from starlette.datastructures import QueryParams
from starlette.exceptions import HTTPException as StarletteHTTPException
from starlette.middleware.base import BaseHTTPMiddleware, RequestResponseEndpoint
from starlette.requests import cookie_parser
from starlette.testclient import TestClient

ROOT = Path(__file__).resolve().parents[2]


def _security_headers() -> type:
    """`SecurityHeaders` and `SPA_CSP` from `heimdall/api/app.py`, taken from its source: importing the
    module would import every route and its dependencies."""
    source = (ROOT / "backend" / "heimdall" / "api" / "app.py").read_text(encoding="utf-8")
    tree = ast.parse(source)
    keep = [
        n
        for n in tree.body
        if (isinstance(n, ast.ClassDef) and n.name == "SecurityHeaders")
        or (isinstance(n, ast.Assign) and any(getattr(t, "id", "") == "SPA_CSP" for t in n.targets))
    ]
    namespace: dict[str, Any] = {
        "BaseHTTPMiddleware": BaseHTTPMiddleware,
        "Request": Request,
        "Response": Response,
        "RequestResponseEndpoint": RequestResponseEndpoint,
    }
    exec(compile(ast.Module(body=keep, type_ignores=[]), "app.py", "exec"), namespace)  # noqa: S102
    return namespace["SecurityHeaders"]


SecurityHeaders = _security_headers()
OUT = ROOT / "crates" / "heimdall-http" / "tests" / "fixtures"

GOOD_TOKEN = "tok-good-0123456789"  # noqa: S105 (made up for the test)
CSRF = "csrf-abcdef0123456789"
OPERATOR = CurrentOperator(
    id="01JZOPERATOR0000000000000",
    username="operator",
    csrf_token=CSRF,
    token_hash="x",  # noqa: S106
)
KEPT_HEADERS = (
    "content-type",
    "content-security-policy",
    "x-content-type-options",
    "referrer-policy",
    "x-frame-options",
    "cache-control",
    "x-accel-buffering",
)


# --- the mirror app -------------------------------------------------------------------------------


class _FakeSession:
    async def __aenter__(self) -> _FakeSession:
        return self

    async def __aexit__(self, *_: object) -> None:
        return None

    def begin(self) -> _FakeSession:
        return self


class _FakeDb:
    def session(self) -> _FakeSession:
        return _FakeSession()


class _FakeAuth:
    session_idle_hours = 12


class _FakeSettings:
    auth = _FakeAuth()


class _FakeState:
    db = _FakeDb()
    settings = _FakeSettings()


async def _resolve_session(_s: object, token: str, *, idle: object) -> CurrentOperator | None:
    return OPERATOR if token == GOOD_TOKEN else None


deps.resolve_session = _resolve_session  # type: ignore[assignment]


class ItemIn(BaseModel):
    title: str = Field(min_length=1, max_length=20)
    count: int = 0


def mirror_app() -> FastAPI:
    @asynccontextmanager
    async def lifespan(app: FastAPI) -> AsyncIterator[None]:
        app.state.heimdall = _FakeState()
        yield

    app = FastAPI(lifespan=lifespan)
    app.add_middleware(SecurityHeaders)
    app.add_exception_handler(Problem, handle_problem)
    app.add_exception_handler(RequestValidationError, handle_validation)
    app.add_exception_handler(StarletteHTTPException, handle_http)

    @app.get("/api/open")
    async def open_route() -> dict[str, bool]:
        return {"ok": True}

    @app.get("/api/private", dependencies=[deps.RequireOperator])
    async def private_get() -> dict[str, bool]:
        return {"ok": True}

    @app.post("/api/private")
    async def private_post(op: deps.Operator) -> dict[str, str]:
        return {"username": op.username}

    @app.delete("/api/private", dependencies=[deps.RequireOperator], status_code=204)
    async def private_delete() -> None:
        return None

    @app.get("/api/problem/{status}")
    async def problem(status: int, errors: bool = False) -> None:
        extra = [{"loc": ["egress_route"], "msg": "not configured"}] if errors else None
        raise Problem(status, "déjà vu — “quoted” ✓", errors=extra)

    @app.get("/api/page")
    async def page(limit: int = Query(50, ge=1, le=200), cursor: str | None = None) -> dict[str, Any]:
        return {"limit": limit, "cursor": cursor}

    @app.get("/api/search")
    async def search(
        q: str = Query(min_length=1, max_length=10),
        kind: Annotated[list[Literal["entity", "note", "evidence"]] | None, Query()] = None,
        exact: bool = False,
        limit: int = Query(20, ge=1, le=100),
    ) -> dict[str, Any]:
        return {"q": q, "kind": kind, "exact": exact, "limit": limit}

    @app.get("/api/tiles/{z}/{x}/{y}")
    async def tile(z: int, x: int, y: int) -> dict[str, int]:
        return {"z": z, "x": x, "y": y}

    @app.post("/api/items", status_code=201)
    async def create_item(body: ItemIn) -> dict[str, Any]:
        return body.model_dump()

    @app.get("/api/events")
    async def events(
        last_event_id: int = Header(0, alias="Last-Event-ID"),
        after: int | None = Query(None),
    ) -> StreamingResponse:
        start = after if after is not None else last_event_id

        async def stream() -> AsyncIterator[str]:
            data = json.dumps({"id": start + 1, "text": "é"}, separators=(",", ":"))
            yield f"id: {start + 1}\nevent: run_event\ndata: {data}\n\n"
            yield ": keep-alive\n\n"

        return StreamingResponse(
            stream(),
            media_type="text/event-stream",
            headers={"Cache-Control": "no-store", "X-Accel-Buffering": "no"},
        )

    @app.api_route(
        "/api/{path:path}", methods=["GET", "POST", "PUT", "PATCH", "DELETE"], include_in_schema=False
    )
    async def api_not_found(path: str) -> Response:
        return problem_response(404, f"no API route /api/{path}")

    return app


def _cookie(token: str) -> dict[str, str]:
    return {"cookie": f"heimdall_session={token}"}


REQUESTS: list[dict[str, Any]] = [
    # Problem responses and the fallbacks.
    *(
        {"method": "GET", "path": f"/api/problem/{s}"}
        for s in (400, 401, 403, 404, 409, 413, 418, 422, 429, 500, 503)
    ),
    {"method": "GET", "path": "/api/problem/409?errors=true"},
    {"method": "GET", "path": "/api/open"},
    {"method": "HEAD", "path": "/api/open"},
    {"method": "DELETE", "path": "/api/open"},
    {"method": "OPTIONS", "path": "/api/open"},
    {"method": "GET", "path": "/api/nothing/here"},
    {"method": "POST", "path": "/api/nothing/h%C3%A9re%20x"},
    {"method": "HEAD", "path": "/api/nothing"},
    {"method": "OPTIONS", "path": "/api/nothing"},
    {"method": "GET", "path": "/api/"},
    {"method": "GET", "path": "/elsewhere"},
    # Sign-in and CSRF (deps.current_operator).
    {"method": "GET", "path": "/api/private"},
    {"method": "GET", "path": "/api/private", "headers": {"cookie": "heimdall_session="}},
    {"method": "GET", "path": "/api/private", "headers": {"cookie": "other=1"}},
    {"method": "GET", "path": "/api/private", "headers": _cookie("tok-stale")},
    {"method": "GET", "path": "/api/private", "headers": _cookie(GOOD_TOKEN)},
    {
        "method": "GET",
        "path": "/api/private",
        "headers": {"cookie": f'a=1; heimdall_session="{GOOD_TOKEN}"; b'},
    },
    {
        "method": "GET",
        "path": "/api/private",
        "headers": {"cookie": f"heimdall_session=x; heimdall_session={GOOD_TOKEN}"},
    },
    {"method": "HEAD", "path": "/api/private", "headers": _cookie(GOOD_TOKEN)},
    {"method": "POST", "path": "/api/private"},
    {"method": "POST", "path": "/api/private", "headers": _cookie(GOOD_TOKEN)},
    {"method": "POST", "path": "/api/private", "headers": {**_cookie(GOOD_TOKEN), "x-csrf-token": "wrong"}},
    {"method": "POST", "path": "/api/private", "headers": {**_cookie(GOOD_TOKEN), "x-csrf-token": CSRF[:-1]}},
    {"method": "POST", "path": "/api/private", "headers": {**_cookie(GOOD_TOKEN), "x-csrf-token": CSRF}},
    {"method": "POST", "path": "/api/private", "headers": {**_cookie("tok-stale"), "x-csrf-token": CSRF}},
    {"method": "DELETE", "path": "/api/private", "headers": {**_cookie(GOOD_TOKEN), "x-csrf-token": CSRF}},
    {"method": "DELETE", "path": "/api/private", "headers": _cookie(GOOD_TOKEN)},
    # Query and path parameters.
    {"method": "GET", "path": "/api/page"},
    {"method": "GET", "path": "/api/page?limit=7&cursor=abc"},
    {"method": "GET", "path": "/api/page?limit=0"},
    {"method": "GET", "path": "/api/page?limit=201"},
    {"method": "GET", "path": "/api/page?limit=%2010%20"},
    {"method": "GET", "path": "/api/page?limit=1_0"},
    {"method": "GET", "path": "/api/page?limit=10.0"},
    {"method": "GET", "path": "/api/page?limit=10.5"},
    {"method": "GET", "path": "/api/page?limit=ten"},
    {"method": "GET", "path": "/api/page?limit=99999999999999999999999"},
    {"method": "GET", "path": "/api/page?limit=-99999999999999999999999"},
    {"method": "GET", "path": "/api/page?limit=3&limit=4"},
    {"method": "GET", "path": "/api/page?limit="},
    {"method": "GET", "path": "/api/page?cursor="},
    {"method": "GET", "path": "/api/page?cursor=a+b%2Bc"},
    {"method": "GET", "path": "/api/search?q=volna"},
    {"method": "GET", "path": "/api/search"},
    {"method": "GET", "path": "/api/search?q="},
    {"method": "GET", "path": "/api/search?q=elevenchars"},
    {"method": "GET", "path": "/api/search?q=x&kind=note&kind=entity&exact=yes"},
    {"method": "GET", "path": "/api/search?q=x&kind=note&kind=person&exact=maybe&limit=0"},
    {"method": "GET", "path": "/api/search?kind=nope&limit=x"},
    {"method": "GET", "path": "/api/tiles/3/4/5"},
    {"method": "GET", "path": "/api/tiles/3/x/5.5"},
    # JSON bodies.
    {"method": "POST", "path": "/api/items", "json": {"title": "Harbour", "count": 2}},
    {"method": "POST", "path": "/api/items", "json": {"title": "Harbour"}},
    {"method": "POST", "path": "/api/items", "json": {"title": ""}},
    {"method": "POST", "path": "/api/items", "json": {"title": "x" * 21}},
    {"method": "POST", "path": "/api/items", "json": {}},
    {"method": "POST", "path": "/api/items", "body": "", "headers": {"content-type": "application/json"}},
    {"method": "POST", "path": "/api/items", "body": ""},
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": "x"}',
        "headers": {"content-type": "text/plain"},
    },
    {"method": "POST", "path": "/api/items", "body": '{"title": "x"}'},
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": "x"}',
        "headers": {"content-type": "application/vnd.x+json; charset=utf-8"},
    },
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": ',
        "headers": {"content-type": "application/json"},
    },
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": "x",}',
        "headers": {"content-type": "application/json"},
    },
    {
        "method": "POST",
        "path": "/api/items",
        "body": "[1, 2]",
        "headers": {"content-type": "application/json"},
    },
    {"method": "POST", "path": "/api/items", "body": '"x"', "headers": {"content-type": "application/json"}},
    {"method": "POST", "path": "/api/items", "body": "null", "headers": {"content-type": "application/json"}},
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": 5}',
        "headers": {"content-type": "application/json"},
    },
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": "x", "count": "7"}',
        "headers": {"content-type": "application/json"},
    },
    {
        "method": "POST",
        "path": "/api/items",
        "body": '{"title": "x", "extra": 1}',
        "headers": {"content-type": "application/json"},
    },
    # Server-sent events.
    {"method": "GET", "path": "/api/events"},
    {"method": "GET", "path": "/api/events", "headers": {"last-event-id": "41"}},
    {"method": "GET", "path": "/api/events?after=7", "headers": {"last-event-id": "41"}},
    {"method": "GET", "path": "/api/events", "headers": {"last-event-id": "x"}},
    {"method": "GET", "path": "/api/events?after=", "headers": {"last-event-id": " 5 "}},
    {"method": "GET", "path": "/api/events?after=x&after=2"},
    {"method": "GET", "path": "/api/events?after=2&after=x", "headers": {"last-event-id": ""}},
]


def exchanges() -> list[dict[str, Any]]:
    out = []
    with TestClient(mirror_app(), follow_redirects=False) as client:
        for req in REQUESTS:
            headers = dict(req.get("headers", {}))
            kwargs: dict[str, Any] = {"headers": headers}
            if "json" in req:
                kwargs["json"] = req["json"]
            elif "body" in req:
                kwargs["content"] = req["body"].encode()
            r = client.request(req["method"], req["path"], **kwargs)
            sent = {**req}
            if "json" in req:
                sent["body"] = json.dumps(req["json"])
                sent["headers"] = {**headers, "content-type": "application/json"}
                del sent["json"]
            out.append(
                {
                    "request": sent,
                    "status": r.status_code,
                    "headers": {k: r.headers[k] for k in KEPT_HEADERS if k in r.headers},
                    "body": r.text,
                }
            )
    return out


# --- parser tables --------------------------------------------------------------------------------


def problems() -> list[dict[str, Any]]:
    out = []
    for status in (400, 401, 403, 404, 405, 409, 413, 418, 422, 429, 500, 503, 504):
        for detail, errors in (
            ("plain", None),
            ('ünïcode “quotes” \\ " \n tab\t', None),
            ("with errors", [{"loc": ["body", "frames", 0], "msg": "frame_sha256 not found in case"}]),
            ("empty errors", []),
        ):
            r = problem_response(status, detail, errors)
            out.append(
                {
                    "status": status,
                    "detail": detail,
                    "errors": errors,
                    "content_type": r.headers["content-type"],
                    "body": r.body.decode(),
                }
            )
    return out


QUERY_STRINGS = [
    "",
    "a=1",
    "a=1&b=2&a=3",
    "a",
    "a=",
    "=b",
    "=",
    "&&a=1&&",
    "a=1;b=2",
    "a+b=c+d",
    "a%20b=c%2Bd",
    "q=%zz%2",
    "q=%",
    "q=%C3%A9",
    "q=%C3",
    "q=%C3%28",
    "q=%E2%82",
    "q=%F0%9F%98%80",
    "q=%ED%A0%80",
    "q=%FF%FE",
    "q=a=b=c",
    "%61=%62",
    "q=\u00e9",
    "q=%C3\u00e9",
    "q=%e2%82%ac",
    "k=v&k=&k",
]

COOKIES = [
    "",
    "a=1",
    "a=1; b=2",
    "a=1;b=2;a=3",
    " a = 1 ; b = 2 ",
    "token",
    "=x",
    "a=",
    ";;a=1;;",
    'a="quoted"',
    'a="with \\"escape\\" and \\101\\102"',
    'a="\\400"',
    'a="\\x"',
    'a="',
    'a=""',
    "a=b=c",
    "a=\u00a01\u00a0",
    "a=\x1c1\x1f",
    "a=\x851",
    "heimdall_session=abc; heimdall_csrf=def",
]

SCALARS = [
    "5",
    " 5 ",
    "+5",
    "-5",
    "05",
    "1_000",
    "1__0",
    "_1",
    "1_",
    "5.0",
    "5.00",
    "5.5",
    "1e3",
    "0x10",
    " ",
    "",
    "\u0663",
    "5.0e0",
    "1.",
    ".0",
    "-0",
    "9" * 30,
    "-" + "9" * 30,
    "5\n",
    "\t5",
    "+-5",
    "1 0",
    "5.",
    "-5.0",
    "00",
    "inf",
    "-inf",
    "infinity",
    "Infinity",
    "nan",
    "NaN",
    "\u00a05",
    "5\u00a0",
    "\x1c5",
    "1_0.0",
    "1.0_0",
    "0.000",
    "-0.0",
    "+.5",
    "1e",
    "1e+2",
    "1E-2",
    "1_000.5",
    "\u0661",
    "true",
    "True",
    "TRUE",
    "1",
    "yes",
    "on",
    "t",
    "y",
    "false",
    "0",
    "no",
    "off",
    "f",
    "n",
    " true",
    "2",
    "tRuE",
    "OFF",
    "Y",
    "On",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775809",
    "\uff11",
]


def scalars() -> list[dict[str, Any]]:
    out = []
    for name, ta in (("int", TypeAdapter(int)), ("float", TypeAdapter(float)), ("bool", TypeAdapter(bool))):
        for s in SCALARS:
            try:
                value = ta.validate_python(s)
                entry: dict[str, Any] = {"kind": name, "input": s, "ok": True}
                if name == "int":
                    entry["value"] = str(value)
                elif name == "float":
                    entry["value"] = repr(value)
                else:
                    entry["value"] = value
            except ValidationError as exc:
                e = exc.errors()[0]
                entry = {"kind": name, "input": s, "ok": False, "type": e["type"], "msg": e["msg"]}
            out.append(entry)
    return out


def bound_messages() -> list[dict[str, Any]]:
    """The messages of the checks Query(...) adds, as pydantic words them."""
    out = []
    cases: list[tuple[Any, dict[str, Any], Any]] = [
        (int, {"ge": 1, "le": 200}, "0"),
        (int, {"ge": 1, "le": 200}, "201"),
        (int, {"gt": 0}, "0"),
        (int, {"lt": 10}, "10"),
        (float, {"ge": 0, "le": 1}, "1.5"),
        (float, {"gt": 0, "le": 5_000_000}, "0"),
        (float, {"ge": 0.5}, "0.25"),
        (str, {"min_length": 1}, ""),
        (str, {"min_length": 2}, "a"),
        (str, {"max_length": 1}, "ab"),
        (str, {"max_length": 500}, "x" * 501),
        (Literal["a"], {}, "b"),
        (Literal["a", "b"], {}, "c"),
        (Literal["entity", "note", "evidence"], {}, "person"),
    ]
    for typ, kw, value in cases:
        ta = TypeAdapter(Annotated[typ, Field(**kw)])
        try:
            ta.validate_python(value)
            raise AssertionError((typ, kw, value))
        except ValidationError as exc:
            e = exc.errors()[0]
            out.append(
                {
                    "type": getattr(typ, "__name__", "literal"),
                    "choices": list(typ.__args__) if not isinstance(typ, type) else None,
                    "bounds": kw,
                    "input": value,
                    "error": e["type"],
                    "msg": e["msg"],
                }
            )
    return out


def cursors() -> dict[str, Any]:
    """Cursors as the list routes write them (json.dumps, then URL-safe base64) and read them."""
    encode_values: list[Any] = [
        [0, "q"],
        [40, "volna"],
        [20, 'ünï “x” 😀 \u007f \x01 \\ " /'],
        ["2026-12-18T14:05:00.123456+00:00", "a" * 64],
        [1.5, None, True, False, -3],
        [1e16, 1e-05, 0.1],
        [],
        "plain",
    ]
    encoded = [
        {"value": v, "cursor": base64.urlsafe_b64encode(json.dumps(v).encode()).decode()}
        for v in encode_values
    ]

    def b64(raw: bytes) -> str:
        return base64.urlsafe_b64encode(raw).decode()

    decode_inputs = [e["cursor"] for e in encoded] + [
        b64(b"[1, 2]").rstrip("="),
        b64(b'[10, "q"]')[:-1],
        b64(b'[10, "q"]') + "garbage",
        b64(b'[10, "q"]') + "==",
        "WzEsMl0=",
        "W zEs Ml0=",
        "Wz!Es$Ml0=",
        "WzEsMl0",
        "W",
        "Wz",
        "WzE",
        "=WzEsMl0=",
        "Wz=EsMl0=",
        "WzEs=Ml0=",
        "WzEsM=l0",
        "",
        "====",
        "WzEsMl0=\u00e9",
        "Wz\u00e9EsMl0=",
        b64(b"\xef\xbb\xbf[1, 2]"),
        b64("[1, 2]".encode("utf-16")),
        b64("[1, 2]".encode("utf-16-le")),
        b64("[1, 2]".encode("utf-16-be")),
        b64("[1, 2]".encode("utf-32")),
        b64("[1, 2]".encode("utf-32-le")),
        b64("[1, 2]".encode("utf-32-be")),
        b64('"é"'.encode("utf-16-le")),
        b64(b"\xff\xfe\xfd"),
        b64(b"not json"),
        b64(b" [1 , 2] \n"),
        b64(b"[1, 2] x"),
        b64(b'{"a": 1, "a": 2}'),
        b64(b'{"b": 1, "a": [2, {"c": "d"}]}'),
        b64(b'["\\u00e9", "\\ud83d\\ude00"]'),
        b64(b"[1.0, -0.0, 1e400]"),
        b64(b'"tab\tinside"'),
        b64(b"12"),
        b64(b"null"),
        "-_-_",
        "+/+/",
        b64(b'["\xc3\xa9"]'),
        # Data after complete padding: Python 3.12 stops at the padding.
        "ADF=E1FW0E",
        "Ml==+B0- !",
        "QQ==QQ==",
        "QUJD=x",
    ]
    decoded = []
    for c in decode_inputs:
        try:
            value = json.loads(base64.urlsafe_b64decode(c.encode()))
            json.dumps(value, allow_nan=False)
            decoded.append({"cursor": c, "ok": True, "value": value})
        except (ValueError, TypeError, binascii.Error) as exc:
            decoded.append({"cursor": c, "ok": False, "error": type(exc).__name__})
    return {"encode": encoded, "decode": decoded}


def sse_lines() -> list[dict[str, Any]]:
    events = [
        {"id": 1, "type": "progress", "payload": {"pct": 50}},
        {"id": 2, "type": "log", "payload": {"msg": 'ünï “x” 😀 \u007f \x01 \\ " / \u2028'}},
        # Payload keys in sorted order: the Rust test reads them into a map, which sorts.
        {
            "id": 3,
            "type": "result",
            "payload": {"big": 1e16, "n": None, "ok": True, "score": 0.1, "small": 1e-05},
        },
    ]
    return [
        {
            "data": e,
            "wire": f"id: {e['id']}\nevent: run_event\ndata: {json.dumps(e, separators=(',', ':'))}\n\n",
        }
        for e in events
    ]


OPERATION_IDS = [
    "list_jobs",
    "job_events",
    "get_ai_status",
    "geo_2d_view",
    "put_anthropic_key",
    "map_fonts_pbf",
    "x",
    "already_Title_CASE",
    "a__b",
    "_private",
    "über_straße",
    "ﬁle_name",
]

FIELD_NAMES = [
    "case_id",
    "Last-Event-ID",
    "limit",
    "subject_sha256",
    "max_distance",
    "z",
    "x-csrf-token",
    "ID",
]


def openapi_names() -> dict[str, Any]:
    return {
        "summaries": [{"operation_id": o, "summary": o.replace("_", " ").title()} for o in OPERATION_IDS],
        "titles": [{"name": n, "title": n.replace("_", " ").title()} for n in FIELD_NAMES],
    }


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    files = {
        "exchanges.json": exchanges(),
        "problems.json": problems(),
        "query_strings.json": [
            {"query": q, "pairs": [list(p) for p in QueryParams(q).multi_items()]} for q in QUERY_STRINGS
        ],
        "cookies.json": [{"header": c, "cookies": cookie_parser(c)} for c in COOKIES],
        "scalars.json": scalars(),
        "bounds.json": bound_messages(),
        "cursors.json": cursors(),
        "sse.json": sse_lines(),
        "openapi_names.json": openapi_names(),
    }
    for name, value in files.items():
        (OUT / name).write_text(json.dumps(value, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
