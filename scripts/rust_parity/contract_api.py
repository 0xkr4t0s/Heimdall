"""Records the Python API for card R7 (`heimdall-contract`): every route, ids and timestamps masked.

    cd backend
    uv run --python 3.12 python ../scripts/rust_parity/contract_api.py record
    uv run --python 3.12 python ../scripts/rust_parity/contract_api.py serve --port 58080

`record` drives the scenario in `contract_scenario.py` through the real application twice, each
time on a database migrated from nothing, and writes `crates/heimdall-contract/recording/api.json`.
Whatever differs between the two runs is a variable (an id, a timestamp, a token) and is written
as `{{kind:n}}`; what is left must be equal in both runs, or the recording is refused. A rerun
writes the same file.

`serve` puts the same application, in the state the recording starts from, on a loopback port, and
prints the operator's TOTP secret. The Rust harness replays the recording against it
(`cargo test -p heimdall-contract -- --ignored`), which proves the harness against the reference.

Both need the services of `deploy/docker-compose.test.yml` (Postgres on 55432, Redis on 56379) and
no `HEIMDALL_` variable of the caller is used: the application runs on default settings plus the
few set in `environment()`. Adapters run inline in the API process, as in the integration tests;
only `demo_echo` is started, so nothing leaves the machine. Every value is made up.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import os
import re
import shutil
import sys
import tempfile
import time
from collections.abc import AsyncIterator, Callable
from contextlib import asynccontextmanager
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any
from urllib.parse import urlencode

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-contract" / "recording" / "api.json"
OPENAPI = ROOT / "frontend" / "src" / "api" / "openapi.json"

OWNER_URL = os.environ.get(
    "HEIMDALL_TEST_OWNER_URL", "postgresql+asyncpg://heimdall:test-owner@127.0.0.1:55432/heimdall"
)
APP_URL = os.environ.get(
    "HEIMDALL_TEST_APP_URL", "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:55432/heimdall"
)
REDIS_URL = os.environ.get("HEIMDALL_TEST_REDIS_URL", "redis://127.0.0.1:56379/0")

USERNAME = "operator"
PASSWORD = "correct horse battery staple"  # made up, as in the integration tests
# A made-up vault key: any 32 bytes do.
SECRETS_KEY = base64.b64encode(bytes(range(7, 39))).decode()

# Response headers that are left out: they belong to the server software or to file times, not to the API.
IGNORED_HEADERS = frozenset(
    {"content-length", "date", "server", "etag", "last-modified", "transfer-encoding"}
)

ULID = re.compile(r"(?<![0-9A-Za-z])[0-7][0-9A-HJKMNP-TV-Z]{25}(?![0-9A-Za-z])")
TIME = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)?")
HTTP_DATE = re.compile(r"[A-Z][a-z]{2}, \d\d [A-Z][a-z]{2} \d{4} \d\d:\d\d:\d\d GMT")
PLACEHOLDER = re.compile(r"\{\{[a-z-]+(?::\d+)?\}\}")
# An opaque variable shorter than this is only recognised as a whole value, never inside other text.
MIN_EMBEDDED = 16


class Num(str):
    """A JSON number kept as it was written (`1e-05` and `0.00001` are different answers)."""

    __slots__ = ()


class Totp:
    """Stands for the operator's current authenticator code in a request body."""


class IntId(int):
    """A database serial the scenario took from a response and sends back; `space` names its table."""

    space: str

    def __new__(cls, value: int, space: str) -> IntId:
        obj = super().__new__(cls, value)
        obj.space = space
        return obj


# Integer ids come from database sequences, so they are variables too. An object is recognised by its keys.
INT_ID_SPACES: tuple[tuple[str, frozenset[str]], ...] = (
    ("statement", frozenset({"id", "prop", "prop_type", "value"})),
    ("event", frozenset({"id", "type", "payload", "ts"})),
)


def int_space(obj: dict[str, Any]) -> str | None:
    for space, keys in INT_ID_SPACES:
        if keys <= obj.keys():
            return space
    return None


def parse_json(text: str) -> Any:
    return json.loads(text, parse_float=Num, parse_int=Num)


def dump_json(value: Any, indent: int | None = None, level: int = 0) -> str:
    """JSON text with `Num` written back exactly. `indent` None is compact."""
    if isinstance(value, Num):
        return str(value)
    if isinstance(value, dict):
        if not value:
            return "{}"
        parts = [
            f"{json.dumps(k, ensure_ascii=False)}:{'' if indent is None else ' '}"
            f"{dump_json(v, indent, level + 1)}"
            for k, v in value.items()
        ]
        return _wrap("{", "}", parts, indent, level)
    if isinstance(value, list):
        if not value:
            return "[]"
        return _wrap("[", "]", [dump_json(v, indent, level + 1) for v in value], indent, level)
    return json.dumps(value, ensure_ascii=False)


def _wrap(open_: str, close: str, parts: list[str], indent: int | None, level: int) -> str:
    if indent is None:
        return open_ + ",".join(parts) + close
    pad, end = " " * (indent * (level + 1)), " " * (indent * level)
    return open_ + "\n" + ",\n".join(pad + p for p in parts) + "\n" + end + close


# ---------------------------------------------------------------------------------------------
# What one run captures


@dataclass
class Raw:
    name: str
    method: str
    path: str
    query: list[tuple[str, str]]
    headers: list[tuple[str, str]]
    body: Any  # {"kind": "none" | "json" | "text" | "base64", ...}
    poll: bool
    status: int = 0
    response_headers: list[tuple[str, str]] = field(default_factory=list)
    response_body: bytes = b""


class Response:
    def __init__(self, raw: Raw) -> None:
        self.raw = raw
        self.status = raw.status

    def json(self) -> Any:
        def hook(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
            obj = dict(pairs)
            space = int_space(obj)
            if space and isinstance(obj.get("id"), int):
                obj["id"] = IntId(obj["id"], space)
            return obj

        return json.loads(self.raw.response_body, object_pairs_hook=hook)

    def events(self) -> list[dict[str, Any]]:
        return [json.loads(e["data"]) for e in parse_sse(self.raw.response_body.decode())]

    @property
    def text(self) -> str:
        return self.raw.response_body.decode()


def parse_sse(text: str) -> list[dict[str, str]]:
    """Events of a server-sent stream; comment lines (keep-alives) are dropped."""
    events = []
    for block in text.split("\n\n"):
        ev: dict[str, str] = {}
        for line in block.split("\n"):
            if not line or line.startswith(":"):
                continue
            key, _, value = line.partition(":")
            ev[key] = value.removeprefix(" ")
        if ev:
            events.append(ev)
    return events


def _wire(value: Any, totp: Callable[[], str]) -> Any:
    """The request body as sent."""
    if isinstance(value, Totp):
        return totp()
    if isinstance(value, dict):
        return {k: _wire(v, totp) for k, v in value.items()}
    if isinstance(value, list):
        return [_wire(v, totp) for v in value]
    return value


class Client:
    """The scenario's HTTP client: keeps the session cookies and the CSRF token, records every call."""

    def __init__(self, http: Any, totp_secret: str, verbose: bool) -> None:
        import pyotp

        self.http = http
        self.totp = pyotp.TOTP(totp_secret)
        self.totp_step = 0
        self.cookies: dict[str, str] = {}
        self.csrf: str | None = None
        self.raws: list[Raw] = []
        self.names: set[str] = set()
        self.verbose = verbose

    def _totp_now(self) -> str:
        """A code that was not used yet: a step is accepted once, and one step ahead is accepted."""
        step = max(int(time.time() // 30), self.totp_step + 1)
        self.totp_step = step
        return self.totp.at(step * 30)

    async def call(
        self,
        name: str,
        method: str,
        path: str,
        *,
        query: list[tuple[str, Any]] | None = None,
        json_body: Any = None,
        text: str | None = None,
        data: bytes | None = None,
        content_type: str | None = None,
        headers: dict[str, str] | None = None,
        cookies: bool = True,
        csrf: bool = True,
        until: Callable[[Response], bool] | None = None,
        expect: int | None = None,
    ) -> Response:
        if name in self.names:
            raise SystemExit(f"two exchanges are named {name!r}")
        self.names.add(name)
        sent: list[tuple[str, str]] = []
        body: dict[str, Any] = {"kind": "none"}
        content: bytes | None = None
        if json_body is not None:
            body = {"kind": "json", "json": json_body}
            content_type = content_type or "application/json"
        elif text is not None:
            body = {"kind": "text", "text": text}
            content = text.encode()
        elif data is not None:
            body = {"kind": "base64", "base64": base64.b64encode(data).decode()}
            content = data
        if content_type:
            sent.append(("content-type", content_type))
        if cookies and self.cookies:
            sent.append(("cookie", "; ".join(f"{k}={v}" for k, v in self.cookies.items())))
        if csrf and self.csrf and method not in ("GET", "HEAD"):
            sent.append(("x-csrf-token", self.csrf))
        for k, v in (headers or {}).items():
            sent.append((k.lower(), v))
        pairs = [(k, str(v)) for k, v in (query or [])]
        url = path + ("?" + urlencode(pairs) if pairs else "")
        deadline = time.monotonic() + 30
        while True:
            if json_body is not None:
                wire = _wire(json_body, self._totp_now)
                content = json.dumps(wire, separators=(",", ":"), ensure_ascii=False).encode()
            r = await self.http.request(method, url, content=content, headers=sent)
            raw = Raw(name, method, path, pairs, sent, body, until is not None)
            raw.status = r.status_code
            raw.response_headers = [(k.lower(), v) for k, v in r.headers.multi_items()]
            raw.response_body = r.content
            resp = Response(raw)
            if until is None or until(resp):
                break
            if time.monotonic() > deadline:
                raise SystemExit(f"{name}: the answer waited for never came: {r.status_code} {r.text[:500]}")
            await asyncio.sleep(0.05)
        for k, v in raw.response_headers:
            if k == "set-cookie":
                cookie_name, _, rest = v.partition("=")
                value = rest.split(";", 1)[0].strip('"')
                if value and "max-age=0" not in v.lower():
                    self.cookies[cookie_name] = value
                else:
                    self.cookies.pop(cookie_name, None)
        self.raws.append(raw)
        if self.verbose:
            shown = raw.response_body[:300].decode("utf-8", "replace")
            print(f"{raw.status} {method} {url}  [{name}]\n    {shown}", file=sys.stderr)
        if expect is not None and raw.status != expect:
            raise SystemExit(f"{name}: expected {expect}, got {raw.status}: {raw.response_body[:800]!r}")
        return resp

    async def get(self, name: str, path: str, **kw: Any) -> Response:
        return await self.call(name, "GET", path, **kw)

    async def post(self, name: str, path: str, json_body: Any = None, **kw: Any) -> Response:
        return await self.call(name, "POST", path, json_body=json_body, **kw)

    async def patch(self, name: str, path: str, json_body: Any = None, **kw: Any) -> Response:
        return await self.call(name, "PATCH", path, json_body=json_body, **kw)

    async def put(self, name: str, path: str, json_body: Any = None, **kw: Any) -> Response:
        return await self.call(name, "PUT", path, json_body=json_body, **kw)

    async def delete(self, name: str, path: str, **kw: Any) -> Response:
        return await self.call(name, "DELETE", path, **kw)

    async def login(self, name: str, **kw: Any) -> Response:
        r = await self.post(
            name, "/api/auth/login", {"username": USERNAME, "password": PASSWORD, "totp": Totp()}, **kw
        )
        if r.status == 200:
            self.csrf = r.json()["csrf_token"]
        return r

    async def upload(
        self, name: str, path: str, filename: str, mime: str, content: bytes, **kw: Any
    ) -> Response:
        """A multipart upload with a fixed boundary, so the request is the same bytes every time."""
        boundary = "heimdall-contract-boundary"
        data = (
            (
                f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="{filename}"\r\n'
                f"Content-Type: {mime}\r\n\r\n"
            ).encode()
            + content
            + f"\r\n--{boundary}--\r\n".encode()
        )
        return await self.call(
            name, "POST", path, data=data, content_type=f"multipart/form-data; boundary={boundary}", **kw
        )


# ---------------------------------------------------------------------------------------------
# The application, in the state the recording starts from


def environment(work: Path) -> dict[str, str]:
    """The only settings that differ from the defaults. A replay target is set up the same way."""
    return {
        "HEIMDALL_DB__URL": APP_URL,
        "HEIMDALL_REDIS_URL": REDIS_URL,
        "HEIMDALL_EVIDENCE_DIR": str(work / "evidence"),
        "HEIMDALL_MAP__DIR": str(work / "map"),
        "HEIMDALL_SECRETS_KEY": SECRETS_KEY,
        "HEIMDALL_LOG_LEVEL": "WARNING",
        "HEIMDALL_LOG_JSON": "false",
    }


def fresh_database() -> None:
    from alembic.config import Config

    from alembic import command

    cfg = Config(str(ROOT / "backend" / "alembic.ini"))
    cfg.attributes["url"] = OWNER_URL
    command.downgrade(cfg, "base")
    command.upgrade(cfg, "head")


@asynccontextmanager
async def application(work: Path) -> AsyncIterator[tuple[Any, str]]:
    """Yields the ASGI app and the operator's TOTP secret, on an empty database and Redis."""
    for key in [k for k in os.environ if k.startswith("HEIMDALL_")]:
        del os.environ[key]
    os.environ.update(environment(work))
    sys.path.insert(0, str(ROOT / "backend"))

    from redis.asyncio import Redis

    from heimdall.adapters.registry import Registry
    from heimdall.api.app import create_app
    from heimdall.auth.service import create_operator
    from heimdall.core.config import get_settings
    from heimdall.core.db import Database
    from heimdall.jobs.runner import Deps
    from tests.integration.helpers import InlineEnqueuer

    await asyncio.to_thread(fresh_database)
    redis: Redis = Redis.from_url(REDIS_URL)
    await redis.flushdb()
    await redis.aclose()
    get_settings.cache_clear()
    settings = get_settings()
    db = Database(settings.db.url.get_secret_value(), pool_size=5)
    async with db.session() as s, s.begin():
        new = await create_operator(s, username=USERNAME, password=PASSWORD)
    await db.dispose()
    enqueuer = InlineEnqueuer()
    app = create_app(settings, registry=Registry.discover(environ={}), enqueuer=enqueuer)
    async with app.router.lifespan_context(app):
        state = app.state.heimdall
        enqueuer.deps = Deps(state.db, state.redis, state.store, state.registry, settings, enqueuer)
        try:
            yield app, new.totp_secret
        finally:
            await enqueuer.drain()


async def run_once(verbose: bool) -> list[Raw]:
    import httpx
    from contract_scenario import scenario

    work = Path(tempfile.mkdtemp(prefix="heimdall-contract-"))
    try:
        async with application(work) as (app, secret):
            transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
            async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as http:
                client = Client(http, secret, verbose)
                await scenario(client)
                return client.raws
    finally:
        shutil.rmtree(work, ignore_errors=True)


# ---------------------------------------------------------------------------------------------
# From two runs to one masked recording


class Refused(Exception):
    pass


def time_kind(value: str) -> str:
    if value.endswith("Z"):
        return "timez"
    return "timeo" if re.search(r"[+-]\d\d:\d\d$", value) else "timen"


@dataclass
class Atoms:
    """The variable values of one run."""

    kinds: dict[str, str] = field(default_factory=dict)  # value -> id | timez | timeo | timen | str
    ints: set[tuple[str, int]] = field(default_factory=set)
    any_number: set[tuple[int, str]] = field(default_factory=set)  # (exchange, path) of a number that varies
    numbers: dict[str, int] = field(default_factory=dict)  # variable -> its number, by first sight
    today: frozenset[str] = frozenset()  # the dates around the recording, as YYYY-MM-DD

    def add(self, value: str, kind: str) -> None:
        self.kinds.setdefault(value, kind)

    def name(self, kind: str, key: str) -> str:
        n = self.numbers.setdefault(f"{kind}\0{key}", len(self.numbers) + 1)
        return f"{{{{{kind}:{n}}}}}"


def body_tree(raw: Raw) -> Any:
    """The response body as something two runs can be compared on."""
    ctype = next((v for k, v in raw.response_headers if k == "content-type"), "")
    data = raw.response_body
    if not data:
        return {"kind": "none"}
    if "json" in ctype:
        return {"kind": "json", "json": parse_json(data.decode())}
    if ctype.startswith("text/event-stream"):
        events = []
        for ev in parse_sse(data.decode()):
            item: dict[str, Any] = dict(ev)
            if "data" in item:
                item["data"] = parse_json(item["data"])
            if "id" in item:
                item["id"] = Num(item["id"])
            events.append(item)
        return {"kind": "sse", "events": events}
    if ctype.startswith("text/"):
        return {"kind": "text", "text": data.decode()}
    return {"kind": "bytes", "sha256": hashlib.sha256(data).hexdigest(), "size": Num(str(len(data)))}


def find_atoms(a: Any, b: Any, atoms_a: Atoms, atoms_b: Atoms, where: tuple[int, str]) -> None:
    """Walks the same place of both runs; where they differ, the values are variables."""
    index, path = where
    if isinstance(a, dict) and isinstance(b, dict):
        if a.keys() != b.keys():
            only_a, only_b = sorted(a.keys() - b.keys()), sorted(b.keys() - a.keys())
            if len(only_a) != len(only_b):
                raise Refused(f"{path}: the two runs have different keys: {only_a} / {only_b}")
            for ka, kb in zip(only_a, only_b, strict=True):  # keys that hold ids
                find_atoms(ka, kb, atoms_a, atoms_b, (index, f"{path}.<key>"))
        for (ka, va), (_, vb) in zip(sorted(a.items()), sorted(b.items()), strict=True):
            find_atoms(va, vb, atoms_a, atoms_b, (index, f"{path}.{ka}"))
        return
    if isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            raise Refused(f"{path}: a list has {len(a)} items in one run and {len(b)} in the other")
        for i, (va, vb) in enumerate(zip(a, b, strict=True)):
            find_atoms(va, vb, atoms_a, atoms_b, (index, f"{path}[{i}]"))
        return
    if a == b:
        return
    if isinstance(a, Num) and isinstance(b, Num):
        atoms_a.any_number.add(where)
        atoms_b.any_number.add(where)
        return
    if not (isinstance(a, str) and isinstance(b, str)):
        raise Refused(f"{path}: {a!r} in one run, {b!r} in the other")
    for pattern, kind in ((ULID, "id"), (TIME, None)):
        found_a, found_b = pattern.findall(a), pattern.findall(b)
        if len(found_a) == len(found_b) and found_a:
            for x, y in zip(found_a, found_b, strict=True):
                if x != y:
                    atoms_a.add(x, kind or time_kind(x))
                    atoms_b.add(y, kind or time_kind(y))
    if _mask_text(a, atoms_a, None) == _mask_text(b, atoms_b, None):
        return
    atoms_a.add(a, "str")  # a token, a hash of something variable, a cursor: the whole value
    atoms_b.add(b, "str")


def _mask_text(text: str, atoms: Atoms, name: Callable[[str, str], str] | None) -> str:
    """`text` with every variable value replaced. With `name` None the placeholders are anonymous."""

    def ph(kind: str, value: str) -> str:
        return name(kind, value) if name else f"{{{{{kind}}}}}"

    if atoms.kinds.get(text) == "str":
        return ph("str", text)

    def sub(m: re.Match[str]) -> str:
        value = m.group(0)
        kind = atoms.kinds.get(value)
        if kind and kind != "str":
            return ph(kind, value)
        if value[:10] in atoms.today:
            # Equal in both runs only because they ran on the same day (the start of today, say).
            return f"{{{{any-{time_kind(value)}}}}}"
        return value

    # Leftmost first, so numbering follows the order a reader (and the replay) meets the values in.
    both = re.compile(f"{ULID.pattern}|{TIME.pattern}")
    out = both.sub(sub, text)
    out = HTTP_DATE.sub("{{http-date}}", out)  # a cookie's expiry: the time of the answer, to the second
    embedded = [v for v, k in atoms.kinds.items() if k == "str" and len(v) >= MIN_EMBEDDED and v in out]
    for value in sorted(embedded, key=lambda v: (out.find(v), -len(v))):
        out = out.replace(value, ph("str", value))
    return out


class Masker:
    def __init__(self, atoms: Atoms) -> None:
        self.atoms = atoms
        self.index = 0

    def text(self, value: str) -> str:
        if PLACEHOLDER.search(value):
            raise Refused(f"a real value looks like a placeholder: {value!r}")
        return _mask_text(value, self.atoms, self.atoms.name)

    def tree(self, value: Any, path: str = "$") -> Any:
        if isinstance(value, Totp):
            return "{{totp}}"
        if isinstance(value, IntId):
            return self.atoms.name("int", f"{value.space}:{int(value)}")
        if isinstance(value, Num):
            if (self.index, path) in self.atoms.any_number:
                return "{{any-int}}" if re.fullmatch(r"-?\d+", value) else "{{any-float}}"
            return value
        if isinstance(value, bool) or value is None:
            return value
        if isinstance(value, int | float):  # a request body the scenario wrote
            return Num(json.dumps(value))
        if isinstance(value, str):
            return self.text(value)
        if isinstance(value, list):
            return [self.tree(v, f"{path}[{i}]") for i, v in enumerate(value)]
        space = int_space(value)
        out = {}
        for k, v in value.items():
            if k == "id" and space and isinstance(v, Num):
                out[k] = self.atoms.name("int", f"{space}:{int(v)}")
            else:
                out[self.text(k)] = self.tree(v, f"{path}.{k}")
        return out


def headers_out(headers: list[tuple[str, str]], masker: Masker) -> list[list[str]]:
    return [[k, masker.text(v)] for k, v in headers if k not in IGNORED_HEADERS]


def cookie_atoms(a: Raw, b: Raw, atoms_a: Atoms, atoms_b: Atoms) -> None:
    """Session cookies appear nowhere in a body, so their values are compared here."""
    ca = [v for k, v in a.response_headers if k == "set-cookie"]
    cb = [v for k, v in b.response_headers if k == "set-cookie"]
    for va, vb in zip(ca, cb, strict=True):
        xa, xb = va.partition("=")[2].split(";", 1)[0], vb.partition("=")[2].split(";", 1)[0]
        if xa != xb:
            atoms_a.add(xa, "str")
            atoms_b.add(xb, "str")


def masked(raws: list[Raw], atoms: Atoms) -> list[dict[str, Any]]:
    masker = Masker(atoms)
    out = []
    for index, raw in enumerate(raws):
        masker.index = index
        # Requests only repeat values an earlier answer gave (`check_bound_before_use`).
        request: dict[str, Any] = {"method": raw.method, "path": masker.text(raw.path)}
        if raw.query:
            request["query"] = [[k, masker.text(v)] for k, v in raw.query]
        request["headers"] = headers_out(raw.headers, masker)
        body = dict(raw.body)
        if body["kind"] == "json":
            body["json"] = masker.tree(body["json"], "$request")
        elif body["kind"] == "text":
            body["text"] = masker.text(body["text"])
        request["body"] = body
        tree = body_tree(raw)
        if tree["kind"] == "json":
            tree["json"] = masker.tree(tree["json"], "$.json")
        elif tree["kind"] == "sse":
            events = []
            for i, ev in enumerate(tree["events"]):
                item = dict(ev)
                if "id" in item:
                    item["id"] = atoms.name("int", f"event:{int(item['id'])}")
                if "data" in item:
                    item["data"] = masker.tree(item["data"], f"$.events[{i}].data")
                events.append(item)
            tree["events"] = events
        elif tree["kind"] == "text":
            tree["text"] = masker.text(tree["text"])
        exchange: dict[str, Any] = {"name": raw.name}
        if raw.poll:
            exchange["poll"] = True
        exchange["request"] = request
        exchange["response"] = {
            "status": Num(str(raw.status)),
            "headers": headers_out(raw.response_headers, masker),
            "body": tree,
        }
        out.append(exchange)
    return out


def check_bound_before_use(exchanges: list[dict[str, Any]]) -> None:
    """A replay learns a variable from an answer; a request can only use what an answer gave."""
    seen: set[str] = set()
    var = re.compile(r"\{\{(?:id|str|int|timez|timeo|timen):\d+\}\}")
    for ex in exchanges:
        used = set(var.findall(dump_json(ex["request"])))
        if used - seen:
            raise Refused(f"{ex['name']}: the request uses {sorted(used - seen)} before any answer gave it")
        seen |= set(var.findall(dump_json(ex["response"])))


def route_of(method: str, path: str, templates: list[tuple[str, str, str, re.Pattern[str]]]) -> str | None:
    """The operation a request reaches. Fixed paths win over parameters, as in the router."""
    best: tuple[int, str] | None = None
    for m, template, op, pattern in templates:
        if m == method and pattern.fullmatch(path):
            score = template.count("{")
            if best is None or score < best[0]:
                best = (score, op)
    return best[1] if best else None


def coverage(exchanges: list[dict[str, Any]]) -> dict[str, Any]:
    spec = json.loads(OPENAPI.read_text())
    templates = []
    for template, ops in spec["paths"].items():
        pattern = re.compile(re.sub(r"\{[^}]+\}", "[^/]+", template))
        for method, op in ops.items():
            templates.append((method.upper(), template, op["operationId"], pattern))
    by_op: dict[str, set[int]] = {op: set() for _, _, op, _ in templates}
    for ex in exchanges:
        path = PLACEHOLDER.sub("x", ex["request"]["path"])
        op = route_of(ex["request"]["method"], path, templates)
        if op:
            by_op[op].add(int(ex["response"]["status"]))
    missing = sorted(op for op, statuses in by_op.items() if not statuses)
    if missing:
        raise Refused(f"routes with no exchange: {missing}")
    return {op: [Num(str(s)) for s in sorted(statuses)] for op, statuses in sorted(by_op.items())}


def build(a: list[Raw], b: list[Raw]) -> dict[str, Any]:
    if [r.name for r in a] != [r.name for r in b]:
        raise Refused("the two runs made different calls")
    now = datetime.now(UTC)
    today = frozenset((now + timedelta(days=d)).strftime("%Y-%m-%d") for d in (-1, 0, 1))
    atoms_a, atoms_b = Atoms(today=today), Atoms(today=today)
    for index, (ra, rb) in enumerate(zip(a, b, strict=True)):
        if ra.status != rb.status:
            raise Refused(f"{ra.name}: status {ra.status} in one run, {rb.status} in the other")
        cookie_atoms(ra, rb, atoms_a, atoms_b)
        find_atoms(body_tree(ra), body_tree(rb), atoms_a, atoms_b, (index, "$"))
    out_a, out_b = masked(a, atoms_a), masked(b, atoms_b)
    for ea, eb in zip(out_a, out_b, strict=True):
        ta, tb = dump_json(ea, 1), dump_json(eb, 1)
        if ta != tb:
            la, lb = ta.splitlines(), tb.splitlines()
            diff = next((f"{x}\n      / {y}" for x, y in zip(la, lb, strict=False) if x != y), "length")
            raise Refused(f"{ea['name']}: still differs between two runs after masking:\n      {diff}")
    check_bound_before_use(out_a)
    return {
        "version": Num("1"),
        "about": "Recorded from the Python API by scripts/rust_parity/contract_api.py. Rerun it; don't edit.",
        "operator": {"username": USERNAME, "password": PASSWORD},
        "coverage": coverage(out_a),
        "exchanges": out_a,
    }


def record(verbose: bool) -> None:
    a = asyncio.run(run_once(verbose))
    b = asyncio.run(run_once(False))
    try:
        recording = build(a, b)
    except Refused as exc:
        raise SystemExit(f"refused: {exc}") from exc
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(dump_json(recording, 1) + "\n")
    statuses = sorted({int(e["response"]["status"]) for e in recording["exchanges"]})
    print(
        f"{len(recording['exchanges'])} exchanges over {len(recording['coverage'])} routes,"
        f" statuses {statuses}"
    )
    print(f"wrote {OUT.relative_to(ROOT)}")


def serve(port: int) -> None:
    import uvicorn

    work = Path(tempfile.mkdtemp(prefix="heimdall-contract-"))

    async def go() -> None:
        async with application(work) as (app, secret):
            print(f"HEIMDALL_CONTRACT_BASE_URL=http://127.0.0.1:{port}", flush=True)
            print(f"HEIMDALL_CONTRACT_TOTP_SECRET={secret}", flush=True)
            config = uvicorn.Config(app, host="127.0.0.1", port=port, log_level="warning", lifespan="off")
            await uvicorn.Server(config).serve()

    try:
        asyncio.run(go())
    finally:
        shutil.rmtree(work, ignore_errors=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    rec = sub.add_parser("record")
    rec.add_argument("-v", "--verbose", action="store_true", help="print each exchange of the first run")
    srv = sub.add_parser("serve")
    srv.add_argument("--port", type=int, default=58080)
    args = parser.parse_args()
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    if args.command == "record":
        record(args.verbose)
    else:
        serve(args.port)


if __name__ == "__main__":
    main()
