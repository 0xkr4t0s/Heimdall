"""Parity fixtures for the `heimdall-adapter-revimg-google-lens` crate (card A25, ADR-0043), written by
the Python reference adapter `heimdall/adapters/revimg_google_lens/` run on its own test kit
(`FakeContext`) and a scripted page.

The Rust tests in `adapters/heimdall-adapter-revimg-google-lens/tests/parity.rs` read what this
writes and must agree with it. Run it from the repository root, on Python 3.12 as the backend image
runs:

    (cd backend && uv export --frozen --no-hashes --no-emit-project) > /tmp/backend-req.txt
    PYTHONPATH=backend uv run --no-project --python 3.12 --with-requirements /tmp/backend-req.txt \
        python scripts/rust_parity/revimg_google_lens_fixtures.py

The test kit imports most of the backend (the graph pulls `followthemoney`, whose `pyicu` builds
against ICU: `apt-get install libicu-dev pkg-config`; `python-magic` needs libmagic).

`--check` compares with the committed files instead of writing them. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point
`REVIMG_GOOGLE_LENS_PARITY_DIR` at DIR to run the Rust tests on them). Pages are the adapter's
recorded fixtures (copied into the crate) or made up here; the seed is fixed, so a rerun writes the
same files.

What it writes (`tests/fixtures/parity/`):
- `dates.json`: texts and `parse_date`'s verdict (an ISO date or null).
- `parse.json`: pages (a recorded fixture by name, or made-up HTML), the base URL and the limit, and
  `parse_exact`'s matches, or the exception it raised.
- `hits.json`: `to_hit` on made-up matches and page URLs: `model_dump(mode="json")` or the exception.
- `runs.json`: scripted runs. A scenario names the pages the browser can be on (URL, HTML, the
  selectors visible there, counts), what `goto`, clicks, the file chooser and the operator's hand-off
  lead to, and what each `/goto` request answers. Recorded: the page calls in order (not the
  `is_visible` polls, whose number depends on timing), results, progress calls, captures, log lines,
  hand-offs, rate tokens, and the summary or the exception. Time is virtual: sleeps advance a clock.
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import random
import sys
import tempfile
from contextlib import asynccontextmanager
from datetime import UTC, datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from playwright.async_api import Error as PlaywrightError
from playwright.async_api import TimeoutError as PlaywrightTimeout
from pydantic import ValidationError

import heimdall.adapters.browser_kit as browser_kit
import heimdall.adapters.revimg_google_lens.adapter as adapter_module
from heimdall.adapters.revimg_google_lens import ADAPTER
from heimdall.adapters.revimg_google_lens.adapter import SEL
from heimdall.adapters.revimg_google_lens.parse import ExactMatch, parse_date, parse_exact, to_hit
from heimdall.adapters.revimg_kit import RevImgInput
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "adapters" / "heimdall-adapter-revimg-google-lens"
OUT = CRATE / "tests" / "fixtures" / "parity"
PAGES = CRATE / "tests" / "fixtures" / "pages"
SOURCE = ROOT / "backend" / "heimdall" / "adapters" / "revimg_google_lens" / "fixtures"
FIXTURE_FILES = [
    "2026-10-04_exact_eiffel.html",
    "2026-10-04_exact_noise.html",
    "2026-10-04_unusual_traffic.html",
    "2026-10-04_query_eiffel.jpg",
]
QUERY = "2026-10-04_query_eiffel.jpg"
BASE = "https://www.google.com/search?udm=48&vsrid=x"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def exception(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, AdapterError):
        return {"class": type(exc).__name__, "message": str(exc)}
    return {"type": type(exc).__name__, "message": str(exc)}


def page_text(name_or_html: str) -> str:
    if name_or_html.startswith("@"):
        return (PAGES / name_or_html[1:]).read_text()
    return name_or_html


def iso(d: datetime | None) -> str | None:
    return None if d is None else d.isoformat()


def match_json(m: ExactMatch) -> dict[str, Any]:
    return {
        "goto": m.goto,
        "page_title": m.page_title,
        "site_name": m.site_name,
        "published": iso(m.published),
        "width": m.width,
        "height": m.height,
    }


# ---------- dates ----------

MONTH_WORDS = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Sept", "Oct", "Nov", "Dec",
    "January", "June", "July", "march", "DEC", "Ju", "Xyz", "Mayo", "Augustus", "Fe", "octo",
]  # fmt: skip
SPACES = [" ", "  ", "\t", "\u00a0", "\u2009", "\u3000", "\x1c", "\x85", "\n", ""]
DIGITS = ["0123456789", "٠١٢٣٤٥٦٧٨٩", "०१२३४५६७८९", "０１２３４５６７８９"]


def digits(n: int, rng: random.Random, width: int | None = None) -> str:
    text = str(n) if width is None else str(n).zfill(width)
    table = rng.choice(DIGITS) if rng.random() < 0.15 else DIGITS[0]
    return "".join(table[int(c)] for c in text)


def random_date(rng: random.Random) -> str:
    sp = lambda: rng.choice(SPACES) if rng.random() < 0.3 else " "  # noqa: E731
    day = digits(rng.choice([0, 1, 3, 9, 15, 28, 29, 30, 31, 32, 99, rng.randint(1, 31)]), rng,
                 rng.choice([None, None, 2]))  # fmt: skip
    year = digits(rng.choice([1, 999, 1900, 2000, 2024, 2025, 2026, 9999, rng.randint(1000, 9999)]), rng,
                  rng.choice([4, 4, 4, 3, 5]))  # fmt: skip
    month = rng.choice(MONTH_WORDS)
    dot = "." if rng.random() < 0.2 else ""
    pad = (rng.choice(SPACES) if rng.random() < 0.2 else "", rng.choice(SPACES) if rng.random() < 0.2 else "")
    if rng.random() < 0.5:
        core = f"{day}{sp()}{month}{dot}{sp()}{year}"
    else:
        comma = "," if rng.random() < 0.9 else ""
        core = f"{month}{dot}{sp()}{day}{comma}{sp()}{year}"
    return pad[0] + core + pad[1]


def dates(rng: random.Random, n: int) -> list[dict[str, Any]]:
    texts = [
        "3 Nov 2024", "15 Sept 2026", "26 June 2025", "Nov 3, 2024", "31 Feb 2024", "1,079x1,438",
        "2 days ago", "", " ", "29 Feb 2024", "29 Feb 2023", "0 Jan 2024", "1 Jan 0000", "1 Jan 0001",
        "Feb. 29, 2024", "Sept. 9, 2026", "9 Sept. 2026", "3 Nov 2024\n", "Nov 3 2024", "Nov 3,2024",
        "03 Nov 2024", "3 Nov 24", "3 Nov 20245", "3 November 2024 ", "\u00a03 Nov 2024", "3\u00a0Nov\u00a02024",
        "١ Nov ٢٠٢٤", "3 nov 2024", "3 NOV 2024", "3 Nóv 2024", "Mai 3, 2024", "3 May. 2024",
    ]  # fmt: skip
    texts += [random_date(rng) for _ in range(n)]
    return [{"text": t, "date": iso(parse_date(t))} for t in texts]


# ---------- pages for parse_exact ----------

WORDS = ["Eiffel", "Tower", "Paris", "photo", "·", "Wikipedia", "Trip.com", "Flickr", "news", "&amp;", "&lt;b&gt;",
         "Ünïcødé", "東京", "   ", "a  b", "x\u00a0y"]  # fmt: skip


def words(rng: random.Random, n: int = 3) -> str:
    return " ".join(rng.choice(WORDS) for _ in range(rng.randint(0, n)))


def meta_text(rng: random.Random) -> str:
    roll = rng.random()
    if roll < 0.35:
        return random_date(rng)
    if roll < 0.7:
        w, h = rng.randint(0, 5000), rng.randint(0, 5000)
        sep = rng.choice(["x", "X", "×", " x ", "\u00d7", "*"])
        fmt = (lambda v: f"{v:,}") if rng.random() < 0.5 else str
        return f"{fmt(w)}{sep}{fmt(h)}"
    return rng.choice(["", " ", "·", words(rng)])


def item_html(rng: random.Random) -> str:
    href = rng.choice([
        "/goto?url=CAES" + "".join(rng.choice("abcXYZ09-_") for _ in range(rng.randint(0, 30))),
        "/goto", "/goto?url=a&amp;b=c", "/goto?url=%20x", "/goto/../x", " /goto?url=lead",
        "/gotox?url=y", "/goto?url=[bad", "/goto?url=é",
    ])  # fmt: skip
    parts: list[str] = []
    if rng.random() < 0.85:
        style = rng.choice(["-webkit-line-clamp:2", "line-clamp: 3", "LINE-CLAMP:1", "display:block"])
        parts.append(f'<div style="{style}">{words(rng, 6)}</div>')
    for _ in range(rng.randint(0, 3)):
        style = rng.choice(["text-overflow:ellipsis", "overflow:hidden;text-overflow:clip", "color:red"])
        parts.append(f'<span style="{style}">{meta_text(rng)}</span>')
    if rng.random() < 0.3:
        parts.append(f"<b>{words(rng)}</b> tail {words(rng, 1)}")
    if rng.random() < 0.2:
        parts.append("<!-- comment --><template><span>hidden</span></template>")
    if rng.random() < 0.7:
        site = rng.choice(["Wikipedia", "Trip.com", "Flickr", "·", "", words(rng, 2)])
        parts.append(f"<div><div><span>{site}</span></div></div>")
    rng.shuffle(parts)
    lead = words(rng, 1) if rng.random() < 0.2 else ""
    return f'<a class="x" href="{href}">{lead}{"".join(parts)}</a>'


def made_up_page(rng: random.Random) -> str:
    items = [item_html(rng) for _ in range(rng.randint(0, 12))]
    outside = item_html(rng) if rng.random() < 0.3 else ""
    doctype = "<!doctype html>" if rng.random() < 0.7 else ""
    rso = rng.choice(['id="rso"', 'id="RSO"', 'id="rso" class="r"'])
    return f'{doctype}<html><body>{outside}<div id="search"><div {rso}>{"".join(items)}</div></div></body></html>'


def parse_case(html_ref: str, base_url: str, max_results: int) -> dict[str, Any]:
    case: dict[str, Any] = {"page": html_ref, "base_url": base_url, "max_results": max_results}
    try:
        case["matches"] = [match_json(m) for m in parse_exact(page_text(html_ref), SEL, base_url=base_url,
                                                               max_results=max_results)]  # fmt: skip
    except Exception as exc:  # noqa: BLE001 - recorded
        case["error"] = exception(exc)
    return case


def parse_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases = [
        parse_case("@2026-10-04_exact_eiffel.html", BASE, 100),
        parse_case("@2026-10-04_exact_eiffel.html", BASE, 50),
        parse_case("@2026-10-04_exact_eiffel.html", "https://www.google.com.au/search?q=1", 5),
        parse_case("@2026-10-04_exact_noise.html", BASE, 50),
        parse_case("@2026-10-04_exact_noise.html", BASE, 200),
        parse_case("@2026-10-04_unusual_traffic.html", BASE, 50),
        parse_case("<html><body><div id=rso></div></body></html>", BASE, 50),
    ]
    bases = [BASE, "https://www.google.com/", "https://www.google.de/search?udm=48#frag", "http://x/a/b/c"]
    for _ in range(n):
        cases.append(parse_case(made_up_page(rng), rng.choice(bases), rng.choice([1, 2, 3, 5, 50])))
    return cases


# ---------- to_hit ----------

PAGE_URLS = [
    "https://www.trip.com/moments/detail/x/?utm_source=g", "https://example.org/page-1", "http://",
    "https://", "http://[abc/", "https://exa mple.com/", "https://ex.com/a^b", "http://a" + "b" * 2100,
    "https://例え.テスト/パス?q=値#f", "http://user:pw@Host.COM:80/x/", "https://[::1]:443/", "http:/x",
    "https://host:99999/", "https://xn--zz/", "HTTPS://WWW.EXAMPLE.COM/?b=2&a=1&utm_medium=x",
]  # fmt: skip


VALID = [u for i, u in enumerate(PAGE_URLS) if i in (0, 1, 6, 8, 9, 10, 14)]


def hit_cases(rng: random.Random, n: int) -> list[dict[str, Any]]:
    cases = []
    for i in range(len(PAGE_URLS) + n):
        page_url = PAGE_URLS[i] if i < len(PAGE_URLS) else rng.choice(PAGE_URLS) + rng.choice(["", "/x", "?a=1"])
        published = rng.choice([None, datetime(2024, 11, 3, tzinfo=UTC), datetime(5, 1, 31, tzinfo=UTC)])
        match = ExactMatch(
            goto="https://www.google.com/goto?url=x",
            page_title=rng.choice([None, "Title", "", "Ünï"]),
            site_name=rng.choice([None, "Wikipedia"]),
            published=published,
            width=rng.choice([None, 0, 1079]),
            height=rng.choice([None, 1438]),
        )
        evidence = rng.choice([None, "", "e" * 64])
        rank = rng.choice([1, 2, 7])
        case: dict[str, Any] = {
            "match": match_json(match), "page_url": page_url, "rank": rank, "frame_sha256": "f" * 64,
            "evidence_sha256": evidence,
        }  # fmt: skip
        try:
            hit = to_hit(match, page_url=page_url, rank=rank, frame_sha256="f" * 64, evidence_sha256=evidence)
            case["hit"] = hit.model_dump(mode="json")
        except Exception as exc:  # noqa: BLE001 - recorded
            case["error"] = exception(exc)
        cases.append(case)
    return cases


# ---------- scripted runs ----------


class Clock:
    def __init__(self) -> None:
        self.now = 1000.0

    def monotonic(self) -> float:
        return self.now


class ScriptPage:
    """Playwright's `Page` as the adapter and `browser_kit` use it, answering from a scenario."""

    def __init__(self, scenario: dict[str, Any], ctx_ref: list[FakeContext]) -> None:
        self.s = scenario
        self.at = scenario.get("start", "blank")
        self.calls: list[list[Any]] = []
        self.requests = 0
        self.ctx_ref = ctx_ref
        self.context = self  # page.context.request.get
        self.request = self
        self._chooser: str | None = None

    def _page(self) -> dict[str, Any]:
        return self.s["pages"][self.at]

    @property
    def url(self) -> str:
        return self._page()["url"]

    def _error(self, key: str) -> None:
        message = self.s.get("errors", {}).get(key)
        if message is not None:
            if message.startswith("Timeout"):
                raise PlaywrightTimeout(message)
            raise PlaywrightError(message)

    async def goto(self, url: str, wait_until: str = "load") -> None:
        self.calls.append(["goto", url, wait_until])
        self._error(f"goto|{url}")
        target = self.s.get("goto", {}).get(url)
        if target is None:
            raise PlaywrightError(f"net::ERR_NAME_NOT_RESOLVED at {url}")
        self.at = target

    def locator(self, selector: str) -> Locator:
        return Locator(self, selector)

    @asynccontextmanager
    async def expect_file_chooser(self, timeout: float = 30_000) -> Any:
        self.calls.append(["expect_file_chooser", timeout])
        self._chooser = None
        box = Chooser(self)
        yield box
        if self._chooser is None:
            raise PlaywrightTimeout(f'Timeout {timeout:g}ms exceeded while waiting for event "filechooser"')
        box.key = self._chooser

    async def wait_for_load_state(self, state: str = "load") -> None:
        self.calls.append(["wait_for_load_state", state])
        self._error(f"load|{self.at}")

    async def screenshot(self, full_page: bool = False, type: str = "png") -> bytes:  # noqa: A002
        self.calls.append(["screenshot", full_page, type])
        return b"\x89PNG\r\n\x1a\n" + f"shot of {self.at}".encode()

    async def content(self) -> str:
        self.calls.append(["content"])
        return page_text(self._page()["html"])

    async def get(self, url: str, *, max_redirects: int = 20, timeout: float = 30_000) -> Answer:
        self.calls.append(["request", url, max_redirects, timeout])
        self.requests += 1
        answers = self.s.get("redirects", [])
        answer = answers[self.requests - 1] if self.requests <= len(answers) else None
        if self.requests == self.s.get("cancel_after_requests"):
            self.ctx_ref[0].cancelled.set()
        if answer is None:
            return Answer(302, {"location": f"https://example.org/page-{self.requests}"})
        if "error" in answer:
            raise PlaywrightError(answer["error"])
        headers = {} if answer.get("location") is None else {"location": answer["location"]}
        return Answer(answer["status"], headers)


class Answer:
    def __init__(self, status: int, headers: dict[str, str]) -> None:
        self.status = status
        self.headers = headers


class Chooser:
    def __init__(self, page: ScriptPage) -> None:
        self.page = page
        self.key: str | None = None

    @property
    async def value(self) -> Chooser:
        return self

    async def set_files(self, path: str) -> None:
        self.page.calls.append(["set_files", Path(path).name])
        self.page.at = self.page.s["chooser"][self.key]


class Locator:
    def __init__(self, page: ScriptPage, selector: str) -> None:
        self.page = page
        self.selector = selector

    @property
    def first(self) -> Locator:
        return self

    def _visible(self) -> bool:
        return self.selector in self.page._page().get("visible", [])

    async def is_visible(self) -> bool:
        return self._visible()

    async def count(self) -> int:
        self.page.calls.append(["count", self.selector])
        counts = self.page._page().get("counts", {})
        return counts.get(self.selector, 1 if self._visible() else 0)

    async def wait_for(self, timeout: float = 30_000) -> None:
        self.page.calls.append(["wait_for", self.selector, timeout])
        if not self._visible():
            raise PlaywrightTimeout(f"Timeout {timeout:g}ms exceeded.")

    async def click(self) -> None:
        page = self.page
        page.calls.append(["click", self.selector])
        page._error(f"click|{page.at}|{self.selector}")
        if not self._visible():
            raise PlaywrightTimeout("Timeout 30000ms exceeded.")
        key = f"{page.at}|{self.selector}"
        if key in page.s.get("chooser", {}):
            page._chooser = key
            return
        target = page.s.get("clicks", {}).get(key)
        if target is not None:
            page.at = target


class Session:
    def __init__(self, page: ScriptPage) -> None:
        self.page = page
        self.profile = "fixture/0"
        self.browser_version = None


def jsonable(value: Any) -> Any:
    return json.loads(json.dumps(value, default=str))


async def run_scenario(scenario: dict[str, Any], query: Path) -> dict[str, Any]:
    clock = Clock()
    real_sleep = asyncio.sleep

    async def sleep(seconds: float, *_a: Any) -> None:
        clock.now += seconds
        await real_sleep(0)

    ctx_ref: list[FakeContext] = []
    page = ScriptPage(scenario, ctx_ref)

    async def operator(_reason: str) -> None:
        target = scenario.get("handoff", {}).get(page.at)
        if target is not None:
            page.at = target

    ctx = FakeContext(ADAPTER, browser=Session(page), on_handoff=operator,  # type: ignore[arg-type]
                      config=scenario.get("config"))  # fmt: skip
    ctx_ref.append(ctx)
    if scenario.get("evidence_mime"):
        ctx.add_evidence(query, mime=scenario["evidence_mime"])
    record: dict[str, Any] = {}
    saved = (browser_kit.asyncio, browser_kit.time)
    browser_kit.asyncio = SimpleNamespace(sleep=sleep, CancelledError=asyncio.CancelledError)  # type: ignore[assignment]
    browser_kit.time = SimpleNamespace(monotonic=clock.monotonic)  # type: ignore[assignment]
    try:
        try:
            inp = RevImgInput.model_validate(scenario["input"])
        except ValidationError as exc:
            record["input_errors"] = [{"loc": list(e["loc"]), "msg": e["msg"]} for e in exc.errors()]
            return record
        try:
            summary = await ADAPTER.run(ctx, inp)
            record["summary"] = summary.model_dump(mode="json")
        except Exception as exc:  # noqa: BLE001 - recorded
            record["error"] = exception(exc)
    finally:
        browser_kit.asyncio, browser_kit.time = saved  # type: ignore[assignment]
    record.update(
        calls=page.calls,
        results=[r.model_dump(mode="json") for r in ctx.results],
        progress=[list(p) for p in ctx.progress_calls],
        captures=[
            {"sha256": c["sha256"], "mime": c.get("mime"), "source_url": c.get("source_url"),
             "original_name": c.get("original_name")}
            for c in ctx.captures
        ],  # fmt: skip
        logs=jsonable([list(line) for line in ctx.log.lines]),
        handoffs=ctx.handoffs,
        tokens=ctx.tokens,
    )
    return record


START = "https://images.google.com/"
LENS_URL = "https://www.google.com/search?vsrid=x&udm=26"
EXACT_URL = "https://www.google.com/search?udm=48&vsrid=x"
READY = '[aria-label="Search by image"]'
UPLOAD = "text=/upload a file/i"
RESULTS = "#search, #rso"
EXACT_TAB = 'a:has-text("Exact matches")'
ITEM = '#rso a[href^="/goto"]'
CHALLENGE = "text=/detected unusual traffic/i"
CONSENT = 'button:has-text("Reject all")'


def base_scenario(name: str, sha: str, **over: Any) -> dict[str, Any]:
    s: dict[str, Any] = {
        "name": name,
        "input": {"image_sha256": sha, "max_results": 8},
        "evidence_mime": "image/jpeg",
        "start": "blank",
        "pages": {
            "blank": {"url": "about:blank", "html": "<html></html>"},
            "start": {"url": START, "html": "<html>start</html>", "visible": [READY]},
            "menu": {"url": START, "html": "<html>menu</html>", "visible": [READY, UPLOAD]},
            "lens": {"url": LENS_URL, "html": "<html>lens</html>", "visible": [RESULTS, EXACT_TAB]},
            "exact": {"url": EXACT_URL, "html": "@2026-10-04_exact_eiffel.html", "visible": [RESULTS, ITEM, EXACT_TAB]},
        },  # fmt: skip
        "goto": {START: "start"},
        "clicks": {f"start|{READY}": "menu", f"lens|{EXACT_TAB}": "exact"},
        "chooser": {f"menu|{UPLOAD}": "lens"},
    }
    for k, v in over.items():
        if k == "pages":
            s["pages"] = {**s["pages"], **v}
        else:
            s[k] = v
    return s


def scenarios(sha: str, rng: random.Random, n: int) -> list[dict[str, Any]]:
    other = hashlib.sha256(b"other").hexdigest()
    no_exact = {"lens": {"url": LENS_URL, "html": "<html>no exact</html>", "visible": [RESULTS]}}
    out = [
        base_scenario("happy", sha),
        base_scenario("all sixty", sha, input={"image_sha256": sha, "max_results": 200}),
        base_scenario("default limit", sha, input={"image_sha256": sha}),
        base_scenario("noise page", sha, pages={
            "exact": {"url": EXACT_URL, "html": "@2026-10-04_exact_noise.html", "visible": [RESULTS, ITEM]}}),  # fmt: skip
        base_scenario("no exact tab", sha, pages=no_exact),
        base_scenario("exact tab counted twice", sha, pages={
            "lens": {"url": LENS_URL, "html": "x", "visible": [RESULTS, EXACT_TAB], "counts": {EXACT_TAB: 2}}}),  # fmt: skip
        base_scenario("tab there but count zero", sha, pages={
            "lens": {"url": LENS_URL, "html": "x", "visible": [RESULTS, EXACT_TAB], "counts": {EXACT_TAB: 0}}}),  # fmt: skip
        base_scenario("no evidence", sha, evidence_mime=None),
        base_scenario("not an image", sha, evidence_mime="video/mp4"),
        base_scenario("png is fine", sha, evidence_mime="image/png", input={"image_sha256": sha, "max_results": 2}),
        base_scenario("bad input", sha, input={"image_sha256": "nope", "max_results": 0}),
        base_scenario("other sha", other),
        base_scenario("start never ready", sha, goto={START: "blank"}),
        base_scenario("results never ready", sha, chooser={f"menu|{UPLOAD}": "blank"}),
        base_scenario("no chooser", sha, chooser={}, clicks={f"start|{READY}": "menu"}),
        base_scenario("upload link missing", sha, pages={
            "menu": {"url": START, "html": "m", "visible": [READY]}}),  # fmt: skip
        base_scenario("goto fails", sha, goto={}),
        base_scenario("items never appear", sha, pages={
            "exact": {"url": EXACT_URL, "html": "<html></html>", "visible": [RESULTS]}}),  # fmt: skip
        base_scenario("items but empty page", sha, pages={
            "exact": {"url": EXACT_URL, "html": "<html><div id=rso></div></html>", "visible": [ITEM]}}),  # fmt: skip
        base_scenario("consent first", sha, goto={START: "consent"}, pages={
            "consent": {"url": "https://consent.google.com/m", "html": "c", "visible": [CONSENT]}},
            clicks={f"consent|{CONSENT}": "start", f"start|{READY}": "menu", f"lens|{EXACT_TAB}": "exact"}),  # fmt: skip
        base_scenario("challenge solved", sha, chooser={f"menu|{UPLOAD}": "sorry"}, pages={
            "sorry": {"url": "https://www.google.com/sorry/index?continue=x", "html": "@2026-10-04_unusual_traffic.html",
                      "visible": [CHALLENGE]}}, handoff={"sorry": "lens"}),  # fmt: skip
        base_scenario("challenge never solved", sha, chooser={f"menu|{UPLOAD}": "sorry"}, pages={
            "sorry": {"url": "https://www.google.com/sorry/index", "html": "s", "visible": [CHALLENGE]}}),  # fmt: skip
        base_scenario("redirect statuses", sha, input={"image_sha256": sha, "max_results": 12}, redirects=[
            {"status": 301, "location": "https://a.example/1"}, {"status": 200, "location": "https://b.example/"},
            {"status": 302, "location": None}, {"status": 303, "location": "ftp://c.example/"},
            {"status": 307, "location": "/relative"}, {"status": 308, "location": "http://d.example/x?utm_source=y"},
            {"status": 304, "location": "https://e.example/"}, {"status": 302, "location": "HTTPS://upper.example/"},
            {"status": 302, "location": "https://f.example/a^b"}, {"status": 302, "location": ""},
            {"status": 302, "location": "http://google.com/sorry/not-really"}, {"status": 302, "location": "https://x.example/"},
        ]),  # fmt: skip
        base_scenario("challenge while resolving", sha, redirects=[
            {"status": 302, "location": "https://a.example/1"},
            {"status": 302, "location": "https://www.google.com/sorry/index?continue=x"}]),  # fmt: skip
        base_scenario("bad page url crashes", sha, redirects=[
            {"status": 302, "location": "https://a.example/1"}, {"status": 302, "location": "http://"}]),  # fmt: skip
        base_scenario("ipv6 page url crashes", sha, redirects=[{"status": 302, "location": "http://[abc/"}]),
        base_scenario("request error", sha, redirects=[
            {"status": 302, "location": "https://a.example/1"}, {"error": "net::ERR_CONNECTION_RESET"}]),  # fmt: skip
        base_scenario("cancelled while resolving", sha, cancel_after_requests=3),
        base_scenario("click error", sha, errors={f"click|lens|{EXACT_TAB}": "Element is not attached to the DOM"}),
        base_scenario("load state timeout", sha, errors={"load|exact": "Timeout 30000ms exceeded."}),
        base_scenario("custom start url", sha, config={"start_url": "https://images.google.de/"},
                      goto={"https://images.google.de/": "start"}),  # fmt: skip
    ]
    for i in range(n):
        redirects = []
        for _ in range(rng.randint(0, 10)):
            roll = rng.random()
            if roll < 0.65:
                redirects.append({"status": rng.choice([301, 302, 303, 307, 308]), "location": rng.choice(VALID)})
            elif roll < 0.72:
                redirects.append({"status": 302, "location": rng.choice(PAGE_URLS)})
            elif roll < 0.92:
                redirects.append({"status": rng.choice([200, 302, 404]), "location": rng.choice([None, "x"])})
            else:
                redirects.append({"status": 302, "location": "https://www.google.com/sorry/x"})
        page = rng.choice(["@2026-10-04_exact_eiffel.html", "@2026-10-04_exact_noise.html", made_up_page(rng)])
        out.append(base_scenario(
            f"random {i}", sha, input={"image_sha256": sha, "max_results": rng.choice([1, 3, 10, 70])},
            redirects=redirects, pages={"exact": {"url": rng.choice([EXACT_URL, "https://www.google.fr/search?udm=48"]),
                                                  "html": page, "visible": [RESULTS, ITEM]}},
        ))  # fmt: skip
    return out


# ---------- resolve, alone ----------


async def resolve_cases() -> list[dict[str, Any]]:
    cases = []
    for status in (200, 300, 301, 302, 303, 304, 305, 307, 308, 404, 500):
        for location in (None, "", "https://a/", "http://b", "HTTP://c/", "ftp://d/", "/rel", " https://e/"):
            page = ScriptPage({"pages": {"blank": {"url": "about:blank"}},
                               "redirects": [{"status": status, "location": location}]}, [])  # fmt: skip
            url = await adapter_module.resolve(page, "https://www.google.com/goto?url=x")  # type: ignore[arg-type]
            cases.append({"status": status, "location": location, "url": url})
    return cases


async def build(rng: random.Random, scale: int) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as tmp:
        query = Path(tmp) / QUERY
        query.write_bytes((PAGES / QUERY).read_bytes())
        sha = hashlib.sha256(query.read_bytes()).hexdigest()
        runs = []
        for scenario in scenarios(sha, rng, 12 * scale):
            runs.append({"scenario": scenario, "record": await run_scenario(scenario, query)})
    return {
        "dates.json": dates(rng, 300 * scale),
        "parse.json": parse_cases(rng, 60 * scale),
        "hits.json": hit_cases(rng, 40 * scale),
        "resolve.json": await resolve_cases(),
        "runs.json": runs,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--fuzz", type=int, default=0)
    parser.add_argument("--seed", type=int, default=25)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    PAGES.mkdir(parents=True, exist_ok=True)
    for name in FIXTURE_FILES:  # the recorded pages, copied beside the crate's tests
        if not args.check and (SOURCE / name).read_bytes() != ((PAGES / name).read_bytes() if (PAGES / name).exists() else b""):
            (PAGES / name).write_bytes((SOURCE / name).read_bytes())
    adapter_module.pause = _no_pause  # type: ignore[assignment]
    files = asyncio.run(build(random.Random(args.seed), max(args.fuzz, 1)))
    out = args.out if args.fuzz else OUT
    if args.check:
        stale = [name for name, data in files.items() if (OUT / name).read_text() != dump(data)]
        stale += [n for n in FIXTURE_FILES if (SOURCE / n).read_bytes() != (PAGES / n).read_bytes()]
        if stale:
            print(f"stale fixtures: {', '.join(stale)}; rerun scripts/rust_parity/revimg_google_lens_fixtures.py")
            return 1
        return 0
    out.mkdir(parents=True, exist_ok=True)
    for name, data in files.items():
        (out / name).write_text(dump(data))
    return 0


async def _no_pause(*_args: float) -> None:
    return None


if __name__ == "__main__":
    sys.exit(main())
