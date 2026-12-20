"""Parity fixtures for the Rust `capture_page` adapter crate (card A23).

Writes `adapters/heimdall-adapter-capture-page/tests/fixtures/parity/{pure,warc,runs}.json` from the
Python reference (`backend/heimdall/adapters/capture_page/`):

- pure.json: the input model, the archive services' parsers, the TLS summary and the bundle's JSON.
- warc.json: `write_warc` on made-up exchanges, each record decompressed (the record ids and the
  warcinfo date come from counters, as the Rust tests set them).
- runs.json: whole runs of the adapter on a scripted page (no browser): the page's state changes
  only with the adapter's calls, time is a virtual clock, `utcnow`, `uuid4` and warcio's clock are
  counters. Each record holds the page calls, progress, captures, results, entities and logs.

Run from `backend/` (Python 3.12, the backend's locked environment):

    uv run python ../scripts/rust_parity/capture_page_fixtures.py            # rewrite the fixtures
    uv run python ../scripts/rust_parity/capture_page_fixtures.py --check    # fail if they differ
    uv run python ../scripts/rust_parity/capture_page_fixtures.py --fuzz 40 --seed 7 --out /tmp/cp

then `CAPTURE_PAGE_PARITY_DIR=/tmp/cp cargo test -p heimdall-adapter-capture-page --test parity`.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import copy
import json
import random
import sys
import tempfile
import zlib
from datetime import UTC, datetime, timedelta
from fractions import Fraction
from pathlib import Path
from typing import Any

import httpx
import warcio.recordbuilder
import warcio.statusandheaders
from playwright.async_api import Error as PlaywrightError
from playwright.async_api import TimeoutError as PlaywrightTimeout
from pydantic import ValidationError

from heimdall.adapters.capture_page import ADAPTER, adapter
from heimdall.adapters.capture_page.adapter import SEL, CaptureInput
from heimdall.adapters.capture_page.parse import (
    Exchange,
    Snapshot,
    archive_today_snapshot,
    parse_spn_status,
    parse_spn_submit,
    tls_summary,
    to_json,
    warc_request_headers,
    warc_response_headers,
    wayback_snapshot,
    wayback_time,
    write_warc,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "adapters/heimdall-adapter-capture-page/tests/fixtures/parity"
SITE = ROOT / "backend/heimdall/adapters/capture_page/fixtures/site"
PNG = (SITE / "static/photo.png").read_bytes()
ARTICLE = (SITE / "news/index.html").read_text()
CSS = (SITE / "static/style.css").read_text()
CHALLENGE = SEL.challenge[0]


def b64(raw: bytes | None) -> str | None:
    return None if raw is None else base64.b64encode(raw).decode()


def unb64(text: str | None) -> bytes | None:
    return None if text is None else base64.b64decode(text)


def raised(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, AdapterError):
        return {"class": type(exc).__name__, "message": exc.message}
    return {"type": type(exc).__name__, "message": str(exc)}


# ---------- counters standing in for clocks and ids ----------


class Counter:
    """`start + n * step` for the n-th call."""

    def __init__(self, spec: dict[str, Any]) -> None:
        self.start = datetime.fromisoformat(spec["start"])
        self.step = timedelta(microseconds=spec["step_us"])
        self.n = 0

    def __call__(self) -> datetime:
        at = self.start + self.n * self.step
        self.n += 1
        return at


class WarcClock:
    """Stands in for `datetime` in warcio.recordbuilder."""

    def __init__(self, counter: Counter) -> None:
        self.counter = counter

    def now(self, tz: Any = None) -> datetime:
        return self.counter()


class Uuids:
    """Stands in for `uuid` in warcio.statusandheaders."""

    def __init__(self) -> None:
        self.n = 0

    def uuid4(self) -> str:
        self.n += 1
        return f"{self.n:08x}-1111-4111-8111-111111111111"


def patch_warcio(warc_clock: dict[str, Any]) -> None:
    warcio.recordbuilder.datetime = WarcClock(Counter(warc_clock))  # type: ignore[attr-defined]
    warcio.statusandheaders.uuid = Uuids()  # type: ignore[attr-defined]


WARC_CLOCK = {"start": "2026-10-10T17:00:00.250000+00:00", "step_us": 1_000_001}

# ---------- pure helpers ----------

FINAL = "https://example.org/news/harbour-fire"
SPN = "https://web.archive.org"


def call(fn: Any, *args: Any) -> dict[str, Any]:
    try:
        out = fn(*args)
    except Exception as exc:  # noqa: BLE001 - recorded
        return {"error": raised(exc)}
    if isinstance(out, Snapshot):
        out = {"snapshot": {"url": out.url, "archived_at": out.archived_at}}
    return {"value": out}


def input_case(raw: Any) -> dict[str, Any]:
    try:
        inp = CaptureInput.model_validate(raw)
    except ValidationError as exc:
        return {"raw": raw, "errors": [{"loc": list(e["loc"]), "msg": e["msg"]} for e in exc.errors()]}
    return {"raw": raw, "dump": inp.model_dump(mode="json"), "noisy": ADAPTER.noisy(inp)}


def pure_cases(rng: random.Random | None) -> dict[str, Any]:
    times = [
        "20261010171900", "20260229000000", "20240229235959", "00010101000000", "00000101000000",
        "20261310000000", "2026101017190", "202610101719000", "20261010171960", "20261010246000",
        "", "abc", "2026101017190x", "20261032000000", "20260431000000", "９９９９1231235959",
        "2026 1 1 1 1 1", "202611 1010101", "20261 010101", "99991231235959", "2026010100000",
        "20260101000", "2026010100", "20261231240000", "٢٠٢٦١٠١٠١٧١٩٠٠", "2026101017190٠",
    ]  # fmt: skip
    urls = [
        f"{SPN}/web/20261010171000/{FINAL}", f"/web/20261010171001/{FINAL}", f"{SPN}/save/{FINAL}",
        f"{SPN}/web/20261010171000id_/{FINAL}?a=1&b=2", "/web/2026101017100/x", "/web/20261010171000/",
        "/web/20261010171000X/x", f"/x/web/20261010171000im_/{FINAL}#frag", "web/20261010171000/x",
        "/web/20261010171000/a/web/20261010171001/b", "/web/99999999999999/x", "//host/web/20261010171000/x",
        "http://[::1/web/20261010171000/x", "/web/٢٠٢٦١٠١٠١٧١٩٠٠/x", "", "/web/20261010171000_/x?",
    ]  # fmt: skip
    bodies = [
        "", "<html>Sorry</html>", '<script>spn.watchJob("spn2-0a1b2c3d", "/_static/",6000);</script>',
        "watchJob( 'spn2-ff' )", "watchJob(\n\t\"spn2-abc\"", "watchJob(spn2-abc)", "watchJob('spn2-')",
        "watchJob('spn2-XYZ') watchJob('spn2-12')", "watchJob(\x1c\u2003'spn2-9')", "watchJob('spn2-9g')",
        "watchJob('spn2-9", 'x watchJob("spn2-0a\' y',
    ]  # fmt: skip
    statuses: list[Any] = [
        {"status": "pending"}, {"status": "success", "timestamp": "20261010171500", "original_url": FINAL},
        {"status": "error", "message": "Too many captures"}, {}, {"status": "success"},
        {"status": "success", "timestamp": 20261010171500, "original_url": FINAL},
        {"status": "success", "timestamp": "2026", "original_url": FINAL},
        {"status": "success", "timestamp": "20261010171500", "original_url": ""},
        {"status": "success", "timestamp": ["x"], "original_url": {"a": 1}},
        {"status": "success", "timestamp": 1.5, "original_url": True},
        {"status": "PENDING"}, {"status": None, "timestamp": "20261010171500", "original_url": FINAL},
        {"status": "success", "timestamp": 0, "original_url": FINAL},
    ]  # fmt: skip
    today = [
        ("https://archive.ph/AbCd1", "https://archive.ph"), ("https://archive.is/AbCd1", "https://archive.ph"),
        ("https://archive.ph/wip/AbCd1", "https://archive.ph"), ("https://archive.ph/submit/?url=x", "https://archive.ph"),
        ("https://example.org/AbCd1", "https://archive.ph"), ("https://example.org/AbCd1", "https://example.org/"),
        ("https://ARCHIVE.today/abc", "x"), ("https://archive.today/abcd?x=1", "x"),
        ("https://archive.today/abcdefghijkl", ""), ("https://archive.today/abcdefghijklm", ""),
        ("https://archive.fo:8080/Zz09", ""), ("https://archive.org/Zz09", ""), ("https://archive.md/Zz_9", ""),
        ("/AbCd1", "/x"), ("http://[::1/AbCd1", "https://archive.ph"), ("https://archive.ph/AbCd1", "http://[bad"),
        ("https://user@archive.li/AbCd", ""), ("https://archive.vn/AbCd/", ""), ("https://xarchive.ph/AbCd", ""),
    ]  # fmt: skip
    tls: list[Any] = [
        None, {}, {"protocol": "TLS 1.3", "issuer": "R11", "subjectName": "example.org", "validFrom": 1.76e9},
        {"validFrom": 1760000000, "validTo": 1767775999.9999995, "extra": 1},
        {"validFrom": -0.5, "validTo": 0}, {"validFrom": 253402300799, "validTo": -62135596800},
        {"validFrom": 253402300800}, {"validTo": "1.5e9"}, {"validTo": "soon"}, {"validFrom": True},
        {"validFrom": 1760000000.4999995, "validTo": 1760000000.9999996, "issuer": None, "protocol": 7},
        {"validFrom": [1]}, {"validTo": -62135596801},
    ]  # fmt: skip
    docs: list[Any] = [
        {}, {"b": 1, "a": [1, 2.5, None, True], "é": "ü\n\"", "nested": {"z": {}, "y": []}},
        {"title": "Harbour fire — what we know 🔥", "n": 10**20, "f": 1e22, "g": 1e-7, "neg": -0.0},
    ]  # fmt: skip
    inputs: list[Any] = [
        {"url": FINAL}, {"url": FINAL, "archive": True}, {}, [], "x", {"url": 5}, {"url": ""},
        {"url": "http://10.0.0.5/", "archive": "maybe"}, {"url": "http://redis:6379/"},
        {"url": "http://127.0.0.1:8080/api"}, {"url": "ftp://example.org/x"}, {"url": "https://Example.ORG"},
        {"url": "https://example.org/a b?q=ü#f", "archive": "yes", "more": 1}, {"url": FINAL, "archive": 1.5},
        {"url": FINAL, "archive": None}, {"url": "http://printer.local/"}, {"url": "https://example.org/a^b"},
        {"url": FINAL, "archive": 0}, {"url": "http://[::1]/"}, {"url": "https://bücher.example/"},
        {"url": "x" * 2090}, {"archive": "on"}, {"url": "http://192.0.2.1/"}, {"url": "//example.org"},
    ]  # fmt: skip
    if rng is not None:
        digits = "0123456789"
        for _ in range(300):
            times.append("".join(rng.choice(digits + " ٣x") for _ in range(rng.choice([12, 13, 14, 14, 14, 15]))))
            ts = "".join(rng.choice(digits) for _ in range(14))
            times.append(ts)
            tail = rng.choice(["", "id_", "im_", "X", "_", "js_"])
            urls.append(rng.choice(["", SPN, "//h"]) + f"/web/{ts}{tail}/" + rng.choice(["", "x", FINAL, "a?b=1"]))
            job = "".join(rng.choice("0123456789abcdefg") for _ in range(rng.randint(0, 6)))
            bodies.append(rng.choice(["watchJob(", "watchjob(", "xwatchJob( "]) + rng.choice("\"' ") + f"spn2-{job}" + rng.choice("\"' ;"))
            statuses.append({"status": rng.choice(["success", "pending", "error", 1]), "timestamp": rng.choice([ts, int(ts), "", None, ts[:13]]), "original_url": rng.choice([FINAL, "", None, 3])})
            tls.append({"validFrom": rng.uniform(-1e10, 3e11), "validTo": rng.randint(-10**10, 3 * 10**11)})
            host = rng.choice(["archive.ph", "archive.today", "archive.xx", "example.org", "archive.is"])
            path = "/" + "".join(rng.choice("AbC09_/") for _ in range(rng.randint(0, 14)))
            today.append((f"https://{host}{path}", rng.choice(["https://archive.ph", "https://example.org", ""])))
    headers = [None, "", f"/web/20261010171001/{FINAL}", "/nothing"]
    return {
        "schema": CaptureInput.model_json_schema(),
        "inputs": [input_case(raw) for raw in inputs],
        "wayback_time": [{"ts": ts, **call(wayback_time, ts)} for ts in times],
        "wayback_snapshot": [{"url": u, "base": base, **call(wayback_snapshot, u, base)} for u in urls for base in (SPN, SPN + "//")],
        "spn_submit": [
            {"final_url": u, "location": loc, "body": body, **_submit(u, loc, body)}
            for u in urls[:6] + urls[12:13]
            for loc in headers
            for body in bodies
        ],
        "spn_status": [{"doc": doc, **call(parse_spn_status, doc, SPN)} for doc in statuses],
        "archive_today": [{"url": u, "base": base, **call(archive_today_snapshot, u, base)} for u, base in today],
        "tls": [{"details": d, **_tls(d)} for d in tls],
        "to_json": [{"doc": doc, "text": to_json(doc).decode()} for doc in docs],
    }  # fmt: skip


def _submit(final_url: str, location: str | None, body: str) -> dict[str, Any]:
    headers = {} if location is None else {"content-location": location}
    out = call(parse_spn_submit, final_url, headers, body, SPN)
    if "value" in out and isinstance(out["value"], str):
        out["value"] = {"job": out["value"]}
    return out


def _tls(details: Any) -> dict[str, Any]:
    out = call(tls_summary, details)
    return out


# ---------- the WARC ----------


def exchange_from(spec: dict[str, Any]) -> Exchange:
    return Exchange(
        url=spec["url"],
        method=spec["method"],
        request_headers=[(k, v) for k, v in spec["request_headers"]],
        status=spec["status"],
        status_text=spec["status_text"],
        response_headers=[(k, v) for k, v in spec["response_headers"]],
        body=unb64(spec["body"]),
        seen_at=datetime.fromisoformat(spec["seen_at"]),
        post_data=unb64(spec["post_data"]),
    )


def members(raw: bytes) -> list[str]:
    """Each gzip member of a WARC file, decompressed."""
    out = []
    while raw:
        d = zlib.decompressobj(31)
        out.append(b64(d.decompress(raw)))
        raw = d.unused_data
    return out  # type: ignore[return-value]


def exchange_spec(**kw: Any) -> dict[str, Any]:
    spec = {
        "url": FINAL, "method": "GET", "request_headers": [["accept", "*/*"]], "status": 200,
        "status_text": "OK", "response_headers": [["content-type", "text/html"]], "body": b64(b"<p>hi</p>"),
        "seen_at": "2026-10-10T17:00:01.500000+00:00", "post_data": None,
    }  # fmt: skip
    spec.update(kw)
    return spec


def warc_cases(rng: random.Random | None) -> list[dict[str, Any]]:
    info = {"software": "heimdall capture_page 1.1.0", "browser": "chromium 140.0", "format": "WARC File Format 1.1", "isPartOf": "run"}  # fmt: skip
    cases: list[tuple[list[dict[str, Any]], dict[str, Any]]] = [
        ([exchange_spec()], info),
        ([], {**info, "isPartOf": ""}),
        (
            [
                exchange_spec(
                    url=f"{FINAL}?a=1",
                    request_headers=[[":authority", "example.org"], ["Cookie", "sid=secret"], ["Accept", "*/*"], ["AUTHORIZATION", "x"], ["proxy-authorization", "y"]],
                    response_headers=[["Content-Encoding", "gzip"], ["Content-Length", "10"], ["Set-Cookie", "a=1"], ["Transfer-Encoding", "chunked"], ["X-A", "1"], ["x-a", "2"]],
                    body=b64(b"decoded body"),
                ),
                exchange_spec(url="https://example.org", status=301, status_text="Moved Permanently", body=None, response_headers=[["location", "/news/"]]),
                exchange_spec(url="data:text/plain,hi"),
                exchange_spec(url="https://cdn.example.net:8443/a.png", body=b64(PNG), response_headers=[["content-type", "image/png"]], request_headers=[["host", "cdn.example.net:8443"], ["referer", FINAL]]),
                exchange_spec(url="http://example.org/big", body=None, status=200, status_text=""),
                exchange_spec(url="https://example.org/post", method="POST", post_data=b64(b"a=1&b=2"), status=204, status_text="No Content", body=b64(b"")),
                exchange_spec(url="HTTPS://User:pw@Example.ORG/Path;x?q#frag", seen_at="2026-10-10T19:00:01+02:00"),
                exchange_spec(url="https://example.org/empty-method", method="", status=0),
            ],
            info,
        ),
        ([exchange_spec(response_headers=[["content-disposition", 'attachment; filename="bücher.pdf"; x=1'], ["x-plain", "naïve"], ["x-semi", "é;"], ["x-ok", "ok"]])], info),
        ([exchange_spec(request_headers=[["x-ü", "1"]])], info),
        ([exchange_spec(), exchange_spec(url="https://example.org/pfad/ü")], info),
        ([exchange_spec(status_text="Ünauthorized")], info),
        ([exchange_spec(url="https://example.org/ü/äöü")], info),
        ([exchange_spec(url="http://[::1/x")], info),
        ([exchange_spec(url="https://bücher.example/")], info),
        ([exchange_spec(method="GET IT", status_text="  spaced  ")], {"software": "s", "browser": "", "x": "ü"}),
    ]  # fmt: skip
    if rng is not None:
        for _ in range(60):
            exs = []
            for _ in range(rng.randint(0, 5)):
                name = rng.choice(["a", "ü", "x y", ""])
                exs.append(
                    exchange_spec(
                        url=rng.choice(["https://example.org/", "http://h/x?y=1", "blob:x", "https://example.org/" + name, "https://a.b.c/"]),
                        method=rng.choice(["GET", "POST", "HEAD"]),
                        status=rng.choice([200, 204, 301, 302, 404, 399, 300]),
                        status_text=rng.choice(["OK", "", "Not Found", "é"]),
                        body=rng.choice([None, b64(b""), b64(bytes(rng.randrange(256) for _ in range(rng.randint(0, 40))))]),
                        post_data=rng.choice([None, b64(b"x=1")]),
                        request_headers=[[rng.choice(["Host", "cookie", ":path", "accept", "X-É"]), rng.choice(["v", "é", "a;b=é"])] for _ in range(rng.randint(0, 4))],
                        response_headers=[[rng.choice(["Content-Length", "content-type", "Set-Cookie", "x"]), rng.choice(["1", "é", 'a; n="é"', "t;"])] for _ in range(rng.randint(0, 4))],
                        seen_at=(datetime(2026, 10, 10, 17, tzinfo=UTC) + timedelta(microseconds=rng.randrange(10**9))).isoformat(),
                    )
                )
            cases.append((exs, info))
    out = []
    with tempfile.TemporaryDirectory() as tmp:
        for exs, inf in cases:
            patch_warcio(WARC_CLOCK)
            path = Path(tmp) / "capture.warc.gz"
            case: dict[str, Any] = {"exchanges": exs, "info": inf}
            try:
                stats = write_warc(path, [exchange_from(e) for e in exs], info=inf)
            except Exception as exc:  # noqa: BLE001 - recorded
                case["error"] = raised(exc)
            else:
                case["records"] = members(path.read_bytes())
                case["stats"] = {"records": stats.records, "responses": stats.responses, "bodies_left_out": stats.bodies_left_out, "hosts": sorted(stats.hosts)}  # fmt: skip
            heads = []
            for e in exs:
                try:
                    ex = exchange_from(e)
                    heads.append({"response": warc_response_headers(ex).to_str(), "request": warc_request_headers(ex).to_str()})
                except Exception as exc:  # noqa: BLE001 - recorded
                    heads.append({"error": raised(exc)})
            case["heads"] = heads
            out.append(case)
    return out


# ---------- the scripted page ----------


class Instant:
    """A point on the virtual clock, exact."""

    def __init__(self, at: Fraction) -> None:
        self.at = at

    def __add__(self, seconds: float) -> Instant:
        return Instant(self.at + Fraction(seconds))

    def _other(self, other: Any) -> Fraction:
        return other.at if isinstance(other, Instant) else Fraction(other)

    def __lt__(self, other: Any) -> bool:
        return self.at < self._other(other)

    def __le__(self, other: Any) -> bool:
        return self.at <= self._other(other)

    def __gt__(self, other: Any) -> bool:
        return self.at > self._other(other)

    def __ge__(self, other: Any) -> bool:
        return self.at >= self._other(other)


class VirtualTime:
    """Stands in for `time` and `asyncio` in the adapter module."""

    CancelledError = asyncio.CancelledError

    def __init__(self) -> None:
        self.now = Fraction(1000)

    def monotonic(self) -> Instant:
        return Instant(self.now)

    async def sleep(self, seconds: float) -> None:
        self.now += Fraction(seconds)
        await asyncio.sleep(0)

    def get_running_loop(self) -> asyncio.AbstractEventLoop:
        return asyncio.get_running_loop()

    async def wait(self, tasks: set[asyncio.Task[None]], timeout: float) -> tuple[set[Any], set[Any]]:
        for _ in range(3):
            await asyncio.sleep(0)
        done = {t for t in tasks if t.done()}
        still = set(tasks) - done
        if still:
            self.now += Fraction(timeout)
        return done, still

    async def to_thread(self, fn: Any, *args: Any, **kw: Any) -> Any:
        return fn(*args, **kw)


def playwright_error(spec: dict[str, Any]) -> PlaywrightError:
    cls = PlaywrightTimeout if spec["type"] == "TimeoutError" else PlaywrightError
    return cls(spec["message"])


class HopResponse:
    def __init__(self, hop: dict[str, Any]) -> None:
        self.status = hop["status"]
        self._location = hop["location"]

    async def header_value(self, name: str) -> str | None:
        assert name == "location"
        return self._location


class RedirectedRequest:
    def __init__(self, hops: list[dict[str, Any]]) -> None:
        self.url = hops[0]["url"]
        self._hop = hops[0]
        self.redirected_from = RedirectedRequest(hops[1:]) if len(hops) > 1 else None

    async def response(self) -> HopResponse | None:
        return None if self._hop["status"] is None else HopResponse(self._hop)


class ScriptRequest:
    def __init__(self, page: ScriptPage, spec: dict[str, Any]) -> None:
        self._page, self._spec = page, spec
        self.method = spec["method"]
        self.post_data_buffer = unb64(spec["post_data"])
        self.frame = page.main_frame
        self.redirected_from = RedirectedRequest(spec["redirects"]) if spec["redirects"] else None

    def is_navigation_request(self) -> bool:
        if self._spec["is_main"] == "error":
            raise PlaywrightError("Frame for this navigation request is not available")
        return bool(self._spec["is_main"])

    async def headers_array(self) -> list[dict[str, str]]:
        if self._spec["request_headers"] == "error":
            raise PlaywrightError("Target page, context or browser has been closed")
        return [{"name": k, "value": v} for k, v in self._spec["request_headers"]]


class ScriptResponse:
    def __init__(self, page: ScriptPage, spec: dict[str, Any]) -> None:
        self._spec = spec
        self.request = ScriptRequest(page, spec)
        self.url, self.status, self.status_text = spec["url"], spec["status"], spec["status_text"]

    async def headers_array(self) -> list[dict[str, str]]:
        if self._spec["headers"] == "error":
            raise PlaywrightError("Target page, context or browser has been closed")
        return [{"name": k, "value": v} for k, v in self._spec["headers"]]

    async def body(self) -> bytes:
        body = self._spec["body"]
        if body == "error":
            raise PlaywrightError("Response body is unavailable for redirect responses")
        if body == "hang":
            await asyncio.Event().wait()
        return base64.b64decode(body["b64"])

    async def security_details(self) -> dict[str, Any] | None:
        if self._spec["security"] == "error":
            raise PlaywrightError("Target page, context or browser has been closed")
        return self._spec["security"]


class ScriptCdp:
    def __init__(self, page: ScriptPage) -> None:
        self.page = page

    async def send(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        self.page.called(f"cdp.{method}", ["cdp.send", method, params])
        if method == "Page.captureSnapshot":
            return self.page.sc["mhtml"]
        return {}

    async def detach(self) -> None:
        self.page.called("cdp.detach", ["cdp.detach"])


class ScriptLocator:
    def __init__(self, page: ScriptPage, selector: str) -> None:
        self.page, self.selector = page, selector
        self.first = self

    async def is_visible(self) -> bool:
        page = self.page
        if self.selector == CHALLENGE:
            page.polls += 1
        page.called("is_visible", ["is_visible", self.selector])
        return self.selector in page.state()["visible"]

    async def get_attribute(self, name: str, timeout: float | None = None) -> str | None:
        self.page.called("get_attribute", ["get_attribute", self.selector, name, timeout])
        return self.page.state().get("attr")


class ScriptPage:
    """The page the adapter drives. Its state is a track of pages; each look for a challenge (the
    first challenge selector) after the first moves one page on, a hand-off changes the track."""

    def __init__(self, sc: dict[str, Any]) -> None:
        self.sc = sc
        self.calls: list[Any] = []
        self.track, self.polls = "blank", 0
        self.listener: Any = None
        self.main_frame = object()
        self.context = self
        self.ctx: FakeContext | None = None
        self.cancelled_on: set[str] = set()

    def state(self) -> dict[str, Any]:
        track = self.sc["tracks"][self.track]
        return track[min(max(self.polls - 1, 0), len(track) - 1)]

    @property
    def url(self) -> str:
        return self.state()["url"]

    @property
    def viewport_size(self) -> dict[str, int] | None:
        v = self.sc["viewport"]
        return None if v is None else {"width": v[0], "height": v[1]}

    def called(self, name: str, entry: list[Any]) -> None:
        self.calls.append(entry)
        if self.sc.get("cancel_on") == name and name not in self.cancelled_on:
            self.cancelled_on.add(name)
            assert self.ctx is not None
            self.ctx.cancelled.set()
        fail = self.sc["fail"].get(name)
        if fail is not None:
            raise playwright_error(fail)

    def fire(self, key: str) -> None:
        for index in self.sc["events"].get(key, []):
            if self.listener is not None:
                self.listener(ScriptResponse(self, self.sc["responses"][index]))

    def switch(self, track: str) -> None:
        if track in self.sc["tracks"]:
            self.track, self.polls = track, 0

    async def new_cdp_session(self, page: Any) -> ScriptCdp:
        self.called("cdp.new", ["new_cdp_session"])
        return ScriptCdp(self)

    def on(self, event: str, listener: Any) -> None:
        assert event == "response"
        self.calls.append(["on_response"])
        self.listener = listener

    def remove_listener(self, event: str, listener: Any) -> None:
        assert event == "response" and listener == self.listener
        self.calls.append(["remove_response_listener"])
        self.listener = None

    async def goto(self, url: str, wait_until: str = "load", timeout: float | None = None) -> ScriptResponse | None:
        archive = "/submit/" in url
        self.calls.append(["goto", url, wait_until, timeout])
        self.switch("archive" if archive else "main")
        self.fire("archive_goto" if archive else "goto")
        outcome = self.sc["archive_goto" if archive else "goto"]
        self.called("goto_archive" if archive else "goto", ["goto.done"])
        if "error" in outcome:
            raise playwright_error(outcome["error"])
        index = outcome["response"]
        return None if index is None else ScriptResponse(self, self.sc["responses"][index])

    def locator(self, selector: str) -> ScriptLocator:
        return ScriptLocator(self, selector)

    async def wait_for_load_state(self, state: str, timeout: float | None = None) -> None:
        self.called("wait_for_load_state", ["wait_for_load_state", state, timeout])

    async def evaluate(self, script: str, arg: Any = None) -> Any:
        if script == "navigator.userAgent":
            self.called("evaluate_ua", ["evaluate", "navigator.userAgent", arg])
            return self.sc["user_agent"]
        assert script == adapter._SCROLL_JS  # noqa: SLF001
        self.fire("scroll")
        self.called("evaluate_scroll", ["evaluate", "scroll", arg])
        return None

    async def screenshot(self, full_page: bool, type: str) -> bytes:  # noqa: A002
        assert full_page and type == "png"
        self.called("screenshot", ["screenshot"])
        return base64.b64decode(self.sc["png"])

    async def content(self) -> str:
        self.called("content", ["content"])
        return self.state()["html"]

    async def title(self) -> str:
        self.called("title", ["title"])
        return self.state()["title"]


class ScriptBrowser:
    profile = "fixture/0"

    def __init__(self, page: ScriptPage, version: str | None) -> None:
        self.page, self.browser_version = page, version


# ---------- scenarios ----------

BASE_CLOCK = {"start": "2026-10-10T17:00:00+00:00", "step_us": 1_500_000}
SPN_TEST = "http://web.archive.test"


def response_spec(**kw: Any) -> dict[str, Any]:
    spec = {
        "url": FINAL, "status": 200, "status_text": "OK", "method": "GET", "post_data": None, "is_main": False,
        "request_headers": [["accept", "*/*"], ["cookie", "sid=research"]],
        "headers": [["content-type", "text/html; charset=utf-8"], ["x-served-by", "fixture"]],
        "body": {"b64": b64(ARTICLE.encode())}, "redirects": [], "security": None,
    }  # fmt: skip
    spec.update(kw)
    return spec


def page_state(**kw: Any) -> dict[str, Any]:
    state = {"url": FINAL, "title": "Harbour fire: what we know", "html": ARTICLE, "visible": [], "attr": None}
    state.update(kw)
    return state


def scenario(name: str, **kw: Any) -> dict[str, Any]:
    sc: dict[str, Any] = {
        "name": name,
        "mode": "virtual",
        "input": {"url": FINAL},
        "config": {},
        "config_remove": [],
        "route": "direct",
        "browser_version": "chromium 140.0.7339.16",
        "viewport": [1366, 900],
        "user_agent": "Mozilla/5.0 (X11; Linux x86_64) Chrome/140.0.0.0",
        "clock": BASE_CLOCK,
        "warc_clock": WARC_CLOCK,
        "png": b64(PNG),
        "mhtml": {"data": "MIME-Version: 1.0\r\nSnapshot-Content-Location: " + FINAL + "\r\n"},
        "responses": [
            response_spec(is_main=True),
            response_spec(url="https://example.org/static/style.css", headers=[["content-type", "text/css"]], body={"b64": b64(CSS.encode())}),
            response_spec(url="https://example.org/static/photo.png", headers=[["content-type", "image/png"], ["content-encoding", "gzip"]], body={"b64": b64(PNG)}),
            response_spec(url="https://example.org/static/footer.png", headers=[["content-type", "image/png"]], body={"b64": b64(PNG[:200])}),
        ],
        "events": {"goto": [0, 1, 2], "scroll": [3]},
        "goto": {"response": 0},
        "archive_goto": {"response": None},
        "tracks": {"blank": [page_state(url="about:blank", title="", html="<html></html>")], "main": [page_state()]},
        "fail": {},
        "handoff": {},
        "scratch_blocked": False,
        "http": {},
        "http_down": False,
    }  # fmt: skip
    sc.update(kw)
    return sc


def no_spn(**kw: Any) -> dict[str, Any]:
    """Archive runs on the virtual clock: Save Page Now fails without a request (no `spn_url`)."""
    return {"input": {"url": FINAL, "archive": True}, "config_remove": ["spn_url"], **kw}


def scenarios() -> list[dict[str, Any]]:
    challenge = page_state(title="Just a moment...", html="<html><body>Verify you are human</body></html>", visible=[SEL.challenge[1]])
    snapshot = page_state(url="https://archive.ph/AbCd1", title="archive.ph", html="<html></html>", attr="2026-10-10T17:20:00Z")
    wip = page_state(url="https://archive.ph/wip/AbCd1", title="wip", html="")
    submit = page_state(url="https://archive.ph/submit/?anyway=1&url=x", title="submit", html="")
    captcha = page_state(url="https://archive.ph/submit/", title="captcha", html="", visible=[SEL.challenge[3]])
    spn_save = f"{SPN_TEST}/save/{FINAL}"
    job_page = '<script>spn.watchJob("spn2-0a1b2c3d", "/_static/",6000);</script>'
    status_url = f"{SPN_TEST}/save/status/spn2-0a1b2c3d"
    http = {"mode": "http", "input": {"url": FINAL, "archive": True}, "config": {"spn_url": SPN_TEST + "/"}}
    done = {"tracks": {"blank": [page_state(url="about:blank", title="", html="")], "main": [page_state()], "archive": [snapshot]}}
    out = [
        scenario("a page with its resources"),
        scenario("invalid input", input={"url": "http://10.0.0.5/", "archive": "maybe"}),
        scenario("no document response", goto={"response": None}, events={}, tracks={"blank": [page_state()], "main": [page_state(url="about:blank", title="", html="<html></html>")]}),
        scenario(
            "a redirect chain, TLS details and a body over the cap",
            config={"warc_max_mb": 0.0004},
            responses=[
                response_spec(url="http://example.org/news", status=301, status_text="Moved Permanently", is_main=True, body="error", headers=[["location", "/news/"]]),
                response_spec(
                    is_main=True,
                    redirects=[{"url": "https://example.org/news", "status": 302, "location": "/news/harbour-fire"}, {"url": "http://example.org/news", "status": 301, "location": "https://example.org/news"}, {"url": "http://example.org/gone", "status": None, "location": None}],
                    security={"protocol": "TLS 1.3", "issuer": "R11", "subjectName": "example.org", "validFrom": 1760000000, "validTo": 1767775999.5},
                    body={"b64": b64(b"x" * 300)},
                ),
                response_spec(url="https://example.org/big.bin", body={"b64": b64(b"y" * 200)}),
                response_spec(url="https://example.org/small.txt", body={"b64": b64(b"z" * 100)}),
            ],
            events={"goto": [0, 1, 2, 3]},
            goto={"response": 1},
            input={"url": "http://example.org/news"},
        ),
        scenario("the load times out", goto={"error": {"type": "TimeoutError", "message": "Timeout 45000ms exceeded."}}, config={"load_timeout_s": 2.5}),
        scenario("the load fails", goto={"error": {"type": "Error", "message": "Page.goto: net::ERR_NAME_NOT_RESOLVED at https://example.org/news/harbour-fire\nCall log:\n  - navigating"}}),
        scenario("the URL is a download", goto={"error": {"type": "Error", "message": "Page.goto: Download is starting"}}),
        scenario(
            "a challenge solved by the operator",
            tracks={"blank": [page_state(url="about:blank")], "main": [challenge], "after_handoff": [challenge, challenge, page_state()]},
            events={"goto": [1], "handoff": [0, 2], "scroll": [3]},
            responses=scenario("x")["responses"],
        ),
        scenario("a challenge that stays", tracks={"blank": [page_state()], "main": [challenge]}),
        scenario("cancelled during the hand-off", tracks={"blank": [page_state()], "main": [challenge]}, handoff={"cancel": True}),
        scenario("cancelled while settling", cancel_on="wait_for_load_state"),
        scenario("cancelled at the screenshot", cancel_on="evaluate_scroll"),
        scenario("settling and scrolling fail quietly", fail={"wait_for_load_state": {"type": "TimeoutError", "message": "Timeout 8000ms exceeded."}, "evaluate_scroll": {"type": "Error", "message": "Execution context was destroyed"}, "evaluate_ua": {"type": "Error", "message": "boom"}, "cdp.detach": {"type": "Error", "message": "Target closed"}}),
        scenario("the screenshot fails", fail={"screenshot": {"type": "Error", "message": "Page.screenshot: Target crashed"}}),
        scenario("the title times out", fail={"title": {"type": "TimeoutError", "message": "Timeout 30000ms exceeded."}}),
        scenario("no DevTools session", fail={"cdp.new": {"type": "Error", "message": "Target closed"}}),
        scenario("Network.enable fails", fail={"cdp.Network.enable": {"type": "Error", "message": "Protocol error (Network.enable): Target closed"}}),
        scenario("no bodies: MHTML instead", events={"goto": [0]}, responses=[response_spec(is_main=True, body="error")]),
        scenario("no responses at all: MHTML without data", events={}, mhtml={}, browser_version=None, viewport=None, user_agent=None),
        scenario("neither WARC nor MHTML", events={}, fail={"cdp.Page.captureSnapshot": {"type": "Error", "message": "Protocol error (Page.captureSnapshot): Failed"}}),
        scenario("the scratch file can't be written", scratch_blocked=True),
        scenario("a header that can't be written falls back to MHTML", responses=[response_spec(is_main=True, status_text="Ünbekannt")], events={"goto": [0]}),
        scenario(
            "bodies that never end, headers that fail, a frame error",
            responses=[
                response_spec(is_main=True),
                response_spec(url="https://example.org/stream", body="hang"),
                response_spec(url="https://example.org/gone-1", request_headers="error"),
                response_spec(url="https://example.org/gone-2", headers="error"),
                response_spec(url="https://example.org/worker.js", is_main="error", body={"b64": b64(b"js")}),
                response_spec(url="https://example.org/poll", body="hang"),
                response_spec(url="https://example.org/frame", is_main=False, status=304, status_text="Not Modified", body="error"),
            ],
            events={"goto": [0, 1, 2, 3, 4], "scroll": [5, 6]},
        ),
        scenario("the document's headers fail", responses=[response_spec(is_main=True, headers="error", security="error")], events={}, goto={"response": 0}),
        scenario("TLS details can't be read", responses=[response_spec(is_main=True, security="error")], events={"goto": [0]}),
        scenario("same instant for every response", clock={"start": "2026-10-10T17:00:00.000001+00:00", "step_us": 0}, events={"goto": [2, 1, 0], "scroll": [3]}),
        scenario("an empty title and odd settings", tracks={"blank": [page_state()], "main": [page_state(title="", url="https://example.org/news/harbour-fire?x=1#top")]}, config={"warc_max_mb": "200", "max_scrolls": 3.9, "settle_s": "0.5", "load_timeout_s": 1e3}, route="vpn", browser_version=""),
        scenario("a missing setting", config_remove=["settle_s"]),
        scenario("a setting that is no number", config={"warc_max_mb": "lots"}),
        scenario("archive.today straight to a snapshot", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [snapshot]})),
        scenario("archive.today after a few looks", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [submit, wip, wip, page_state(url="https://archive.is/AbCd1", attr=None)]}, events={"goto": [0], "archive_goto": [1]})),
        scenario("archive.today never finishes", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [submit, wip]}, config={"archive_timeout_s": 3})),
        scenario("archive.today CAPTCHA solved", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [captcha], "archive_after_handoff": [captcha, captcha, wip, snapshot]})),
        scenario("archive.today CAPTCHA stays", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [captcha]}, config={"archive_timeout_s": 30})),
        scenario("archive.today can't be opened", **no_spn(archive_goto={"error": {"type": "Error", "message": "Page.goto: net::ERR_CONNECTION_RESET at https://archive.ph/submit/\nCall log:"}})),
        scenario("archive.today times out opening", **no_spn(archive_goto={"error": {"type": "TimeoutError", "message": "Page.goto: Timeout 30000ms exceeded."}})),
        scenario("archive.today snapshot time can't be read", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [snapshot]}, fail={"get_attribute": {"type": "TimeoutError", "message": "Timeout 2000ms exceeded."}})),
        scenario("cancelled before archive.today", **no_spn(cancel_on="title")),
        scenario("cancelled while archive.today works", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [submit, wip]}, cancel_on="goto_archive")),
        scenario("cancelled in the archive.today hand-off", **no_spn(tracks={"blank": [page_state()], "main": [page_state()], "archive": [captcha]}, handoff={"cancel": True})),
        scenario("no archive.today address", input={"url": FINAL, "archive": True}, config_remove=["spn_url", "archive_today_url"]),
        scenario("an archive timeout that is no number", **no_spn(config={"archive_timeout_s": "soon"})),
        scenario("Save Page Now redirects to the snapshot", **http, **done, http={spn_save: [{"status": 302, "headers": {"location": f"/web/20261010171000/{FINAL}"}, "body": ""}], f"{SPN_TEST}/web/20261010171000/{FINAL}": [{"status": 200, "headers": {}, "body": "<html>archived</html>"}]}),
        scenario("Save Page Now names the snapshot in Content-Location", **http, **done, http={spn_save: [{"status": 200, "headers": {"content-location": f"/web/20261010171001/{FINAL}"}, "body": ""}]}),
        scenario(
            "Save Page Now queues a job",
            **http,
            **done,
            http={
                spn_save: [{"status": 200, "headers": {"content-type": "text/html; charset=utf-8"}, "body": job_page}],
                status_url: [
                    {"status": 200, "headers": {}, "body": '{"status": "pending"}'},
                    {"status": 200, "headers": {}, "body": json.dumps({"status": "success", "timestamp": "20261010171900", "original_url": FINAL})},
                ],
            },
        ),
        scenario("Save Page Now job fails", **http, **done, http={spn_save: [{"status": 200, "headers": {}, "body": job_page}], status_url: [{"status": 200, "headers": {}, "body": '{"status": "error", "message": "Too many captures\\nof this URL"}'}]}),
        scenario("Save Page Now job fails without a reason", **http, **done, http={spn_save: [{"status": 200, "headers": {}, "body": job_page}], status_url: [{"status": 200, "headers": {}, "body": "[1, 2]"}]}),
        scenario("Save Page Now status is not JSON", **http, **done, http={spn_save: [{"status": 200, "headers": {}, "body": job_page}], status_url: [{"status": 200, "headers": {}, "body": "<html>"}]}),
        scenario("Save Page Now status is refused", **http, **done, http={spn_save: [{"status": 200, "headers": {}, "body": job_page}], status_url: [{"status": 503, "headers": {}, "body": ""}]}),
        scenario("Save Page Now has no time for the job", **{**http, "config": {"spn_url": SPN_TEST, "archive_timeout_s": 0}}, **done, http={spn_save: [{"status": 200, "headers": {}, "body": job_page}]}),
        scenario("Save Page Now answers nothing useful", **http, **done, http={spn_save: [{"status": 200, "headers": {}, "body": "<html>Sorry</html>"}]}),
        scenario("Save Page Now is rate limited", **http, **done, http={spn_save: [{"status": 429, "headers": {}, "body": ""}]}),
        scenario("Save Page Now is down", **http, **done, http={spn_save: [{"status": 502, "headers": {}, "body": "bad gateway"}]}),
        scenario("Save Page Now can't be reached", **http, **done, http_down=True),
    ]  # fmt: skip
    return out


def fuzz_scenarios(rng: random.Random, n: int) -> list[dict[str, Any]]:
    out = []
    errors = [{"type": "Error", "message": "boom\nmore"}, {"type": "TimeoutError", "message": "Timeout 1ms exceeded."}]
    for i in range(n):
        responses = []
        for j in range(rng.randint(0, 6)):
            responses.append(
                response_spec(
                    url=rng.choice([FINAL, f"https://example.org/r{j}", f"http://cdn.example.net/{j}?v=1", "data:text/plain,x", "https://example.org/ü"]),
                    status=rng.choice([200, 200, 204, 301, 302, 404, 500]),
                    status_text=rng.choice(["OK", "", "Not Found"]),
                    method=rng.choice(["GET", "GET", "POST"]),
                    post_data=rng.choice([None, b64(b"a=1")]),
                    is_main=rng.choice([True, False, False, "error"]),
                    request_headers=rng.choice(["error", [["accept", "*/*"]], [[":method", "GET"], ["Cookie", "s=1"], ["host", "h"]]]),
                    headers=rng.choice(["error", [["content-type", "text/plain"]], [["Content-Length", "5"], ["set-cookie", "a=1"], ["set-cookie", "b=2"]]]),
                    body=rng.choice(["error", "hang", {"b64": b64(b"")}, {"b64": b64(bytes(rng.randrange(256) for _ in range(rng.randint(1, 600))))}]),
                    redirects=rng.choice([[], [{"url": "http://example.org/a", "status": rng.choice([301, None]), "location": rng.choice(["/b", None])}]]),
                    security=rng.choice([None, "error", {}, {"protocol": "TLS 1.2", "validFrom": rng.randint(0, 2 * 10**9), "validTo": rng.uniform(0, 2e9)}]),
                )
            )
        idx = list(range(len(responses)))
        pick = lambda: [rng.choice(idx) for _ in range(rng.randint(0, len(idx)))] if idx else []  # noqa: E731
        challenge = page_state(title="wait", html="<body>c</body>", visible=[rng.choice(SEL.challenge)])
        final = page_state(url=rng.choice([FINAL, "https://example.org/other?x=1", "https://www.example.org/"]), title=rng.choice(["", "T", "Ü t"]))
        main = rng.choice([[final], [challenge], [challenge, final]])
        tracks: dict[str, Any] = {"blank": [page_state(url="about:blank", title="", html="")], "main": main}
        if rng.random() < 0.5:
            tracks["after_handoff"] = [challenge] * rng.randint(0, 24) + [final]
        archive_pool = [
            page_state(url="https://archive.ph/submit/", title="s", html=""),
            page_state(url="https://archive.ph/wip/Ab12", title="w", html=""),
            page_state(url="https://archive.ph/Ab12", title="a", html="", attr=rng.choice([None, "2026-10-10T17:20:00Z"])),
            page_state(url="https://archive.ph/submit/", title="c", html="", visible=[rng.choice(SEL.challenge)]),
        ]
        tracks["archive"] = [rng.choice(archive_pool) for _ in range(rng.randint(1, 5))]
        if rng.random() < 0.5:
            tracks["archive_after_handoff"] = [rng.choice(archive_pool) for _ in range(rng.randint(1, 14))]
        fail = {}
        for name in ["wait_for_load_state", "evaluate_scroll", "evaluate_ua", "screenshot", "content", "title", "cdp.new", "cdp.Network.enable", "cdp.Network.setCacheDisabled", "cdp.Page.captureSnapshot", "cdp.detach", "is_visible", "get_attribute", "goto_archive"]:
            if rng.random() < 0.04:
                fail[name] = rng.choice(errors)
        archive = rng.random() < 0.5
        config: dict[str, Any] = {}
        if rng.random() < 0.3:
            config["warc_max_mb"] = rng.choice([0, 0.0001, 0.0005, "1"])
        if rng.random() < 0.3:
            config["archive_timeout_s"] = rng.choice([0, 1, 2.5, 12, 180])
        if rng.random() < 0.2:
            config["max_scrolls"] = rng.choice([0, 1.5, "7"])
        sc = scenario(
            f"fuzz {i}",
            input={"url": rng.choice([FINAL, "http://example.org/news", "https://example.org/a b"]), "archive": archive},
            config=config,
            config_remove=["spn_url"] + (["archive_today_url"] if rng.random() < 0.05 else []),
            responses=responses,
            events={"goto": pick(), "handoff": pick(), "scroll": pick(), "archive_goto": pick()},
            goto=rng.choice([{"response": rng.choice(idx) if idx else None}] * 6 + [{"response": None}, {"error": rng.choice(errors)}]),
            tracks=tracks,
            fail=fail,
            handoff={"cancel": rng.random() < 0.05},
            clock={"start": "2026-10-10T17:00:00+00:00", "step_us": rng.choice([0, 1, 250_000, 1_500_000])},
            browser_version=rng.choice(["chromium 140.0.7339.16", None, ""]),
            viewport=rng.choice([[1366, 900], None]),
            user_agent=rng.choice(["UA/1.0", None, 5]),
            mhtml=rng.choice([{"data": "MIME-Version: 1.0\r\n"}, {}, {"data": ["MIME-Version: 1.0", 7]}]),
            scratch_blocked=rng.random() < 0.05,
        )
        if rng.random() < 0.1:
            sc["cancel_on"] = rng.choice(["wait_for_load_state", "evaluate_scroll", "title", "goto_archive", "is_visible", "cdp.detach"])
        out.append(sc)
    return out


# ---------- a run ----------


def mask(text: str, manifest: str | None, warc: dict[str, Any] | None, scratch: str) -> str:
    if warc is not None:
        text = text.replace(warc["sha256"], "<warc>").replace(f'"size": {warc["size"]}', '"size": "<warc>"')
    if manifest is not None:
        text = text.replace(manifest, "<manifest>")
    return text.replace(scratch, "<scratch>")


async def run(sc: dict[str, Any], tmp: Path) -> dict[str, Any]:
    try:
        inp = CaptureInput.model_validate(sc["input"])
    except ValidationError as exc:
        return {"input_errors": [{"loc": list(e["loc"]), "msg": e["msg"]} for e in exc.errors()]}
    scratch = tmp / "scratch"
    scratch.mkdir()
    if sc["scratch_blocked"]:
        (scratch / "capture.warc.gz").mkdir()
    clock = VirtualTime()
    adapter.time = clock  # type: ignore[attr-defined]
    adapter.asyncio = clock  # type: ignore[attr-defined]
    adapter.utcnow = Counter(sc["clock"])  # type: ignore[attr-defined]
    adapter.SPN_POLL_S = 0.0 if sc["mode"] == "http" else 5.0
    patch_warcio(sc["warc_clock"])
    page = ScriptPage(sc)
    config = {**ADAPTER.meta.config, **sc["config"]}
    for key in sc["config_remove"]:
        del config[key]
    requests: list[Any] = []
    replies = copy.deepcopy(sc["http"])

    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        requests.append([request.method, url, request.headers.get("accept") == "application/json"])
        if sc["http_down"]:
            raise httpx.ConnectError("All connection attempts failed", request=request)
        queue = replies.get(url)
        if not queue:
            return httpx.Response(404)
        reply = queue.pop(0) if len(queue) > 1 else queue[0]
        return httpx.Response(reply["status"], headers=reply["headers"], content=reply["body"].encode())

    async def take_token(_request: httpx.Request) -> None:
        await ctx.rate.acquire()

    async def operator(_reason: str) -> None:
        page.switch("archive_after_handoff" if page.track.startswith("archive") else "after_handoff")
        page.fire("handoff")
        if sc["handoff"].get("cancel"):
            ctx.cancelled.set()

    client = httpx.AsyncClient(transport=httpx.MockTransport(handler), follow_redirects=True, event_hooks={"request": [take_token]})
    ctx = FakeContext(
        ADAPTER,
        browser=ScriptBrowser(page, sc["browser_version"]),  # type: ignore[arg-type]
        scratch=scratch,
        config=config,
        http=client if sc["mode"] == "http" else None,
        route=ResolvedRoute(label=sc["route"], proxy=None),
        on_handoff=operator,
    )
    page.ctx = ctx
    record: dict[str, Any] = {}
    try:
        summary = await ADAPTER.run(ctx, inp)
    except asyncio.CancelledError:
        record["cancelled"] = True
    except Exception as exc:  # noqa: BLE001 - recorded
        record["error"] = raised(exc)
    else:
        record["summary"] = summary.model_dump(mode="json")
    await client.aclose()
    for task in asyncio.all_tasks() - {asyncio.current_task()}:
        task.cancel()
    by_name = {c["original_name"]: c for c in ctx.captures}
    warc = by_name.get("capture.warc.gz")
    warc_mask = None if warc is None else {"sha256": warc["sha256"], "size": len(ctx.blobs[warc["sha256"]])}
    manifest = by_name["capture.json"]["sha256"] if "capture.json" in by_name else None
    # The captured document's entity id is random (a ULID).
    page_id = next((e["id"] for e in ctx.emits if e["schema"] == "HyperText"), "<no page>")
    m = lambda value: json.loads(mask(json.dumps(value), manifest, warc_mask, str(scratch)).replace(page_id, "<page>"))  # noqa: E731
    captures = []
    for c in ctx.captures:
        raw = ctx.blobs[c["sha256"]]
        entry: dict[str, Any] = {"name": c["original_name"], "mime": c["mime"], "source_url": c["source_url"]}
        if c["original_name"] == "capture.warc.gz":
            entry["warc"] = members(raw)
        elif c["original_name"] == "capture.json":
            entry["text"] = mask(raw.decode(), None, warc_mask, str(scratch))
        else:
            entry["b64"] = b64(raw)
        captures.append(entry)
    record["calls"] = page.calls
    record["progress"] = [[pct, msg] for pct, msg in ctx.progress_calls]
    record["captures"] = captures
    record["results"] = m([r.model_dump(mode="json") for r in ctx.results])
    record["emits"] = m([{"id": e["id"], "schema": e["schema"], "evidence": e["evidence"].sha256} for e in ctx.emits])
    record["entities"] = m({k: {"schema": v.schema, "props": v.props} for k, v in ctx.entities.items()})
    record["archives"] = m(ctx.archives)
    record["logs"] = m([[level, event, fields] for level, event, fields in ctx.log.lines])
    record["handoffs"] = ctx.handoffs
    record["tokens"] = ctx.tokens
    record["http"] = requests
    return record


def run_cases(rng: random.Random | None, fuzz: int) -> list[dict[str, Any]]:
    scs = scenarios() if rng is None else scenarios() + fuzz_scenarios(rng, fuzz)
    out = []
    for sc in scs:
        with tempfile.TemporaryDirectory() as tmp:
            record = asyncio.run(run(sc, Path(tmp)))
        out.append({"scenario": sc, "record": record})
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--fuzz", type=int, default=0)
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    rng = random.Random(args.seed) if args.fuzz else None
    files = {
        "pure.json": pure_cases(rng),
        "warc.json": warc_cases(rng),
        "runs.json": run_cases(rng, args.fuzz),
    }
    args.out.mkdir(parents=True, exist_ok=True)
    stale = []
    for name, data in files.items():
        text = json.dumps(data, indent=1, ensure_ascii=False, sort_keys=True) + "\n"
        path = args.out / name
        if args.check:
            if not path.exists() or path.read_text() != text:
                stale.append(name)
        else:
            path.write_text(text)
    if stale:
        print(f"stale capture_page parity fixtures: {', '.join(stale)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
