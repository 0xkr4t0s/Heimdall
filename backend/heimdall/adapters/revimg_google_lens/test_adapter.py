"""revimg_google_lens tests (04 §8, 08 §2): parse tests on recorded pages, offline contract tests
with saved pages answering Google's URLs, `/goto` resolution against a local redirect, and a live
canary (marked `live`, never in CI)."""

from __future__ import annotations

import hashlib
import http.server
import threading
from collections.abc import Iterator
from datetime import UTC, datetime
from pathlib import Path

import pytest
from playwright.async_api import Route

from heimdall.adapters.revimg_google_lens import ADAPTER, adapter
from heimdall.adapters.revimg_google_lens.adapter import SEL, resolve
from heimdall.adapters.revimg_google_lens.parse import parse_date, parse_exact, to_hit
from heimdall.adapters.revimg_kit import RevImgInput
from heimdall.adapters.testing import FakeContext, fixture_browser, live_browser
from heimdall.fusion.hits import RevImgHit

FIXTURES = Path(__file__).parent / "fixtures"
QUERY = FIXTURES / "2026-10-04_query_eiffel.jpg"
EXACT = (FIXTURES / "2026-10-04_exact_eiffel.html").read_text()
NOISE = (FIXTURES / "2026-10-04_exact_noise.html").read_text()
SORRY = (FIXTURES / "2026-10-04_unusual_traffic.html").read_text()
FRAME = hashlib.sha256(QUERY.read_bytes()).hexdigest()
BASE = "https://www.google.com/search?udm=48&vsrid=x"


# ---- parse.py on recorded pages ----


def test_mv003_parses_exact_matches() -> None:
    matches = parse_exact(EXACT, SEL, base_url=BASE, max_results=100)
    assert len(matches) == 60
    first = matches[0]
    assert first.goto.startswith("https://www.google.com/goto?url=")
    assert first.page_title is not None and first.page_title.startswith("The Eiffel Tower: An Iconic Symbol")
    assert first.site_name == "Trip.com"
    assert first.published == datetime(2024, 11, 3, tzinfo=UTC)
    assert (first.width, first.height) == (1079, 1438)
    wiki = matches[1]
    assert (
        wiki.site_name == "Wikipedia" and wiki.published is None and (wiki.width, wiki.height) == (330, 550)
    )


def test_noise_query_and_limits() -> None:
    matches = parse_exact(NOISE, SEL, base_url=BASE)
    assert len(matches) == 50  # default max_results
    assert any(m.site_name == "Flickr" for m in matches)
    assert parse_exact("<html><body><div id=rso></div></body></html>", SEL, base_url=BASE) == []


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("3 Nov 2024", datetime(2024, 11, 3, tzinfo=UTC)),
        ("15 Sept 2026", datetime(2026, 9, 15, tzinfo=UTC)),
        ("26 June 2025", datetime(2025, 6, 26, tzinfo=UTC)),
        ("Nov 3, 2024", datetime(2024, 11, 3, tzinfo=UTC)),
        ("31 Feb 2024", None),
        ("1,079x1,438", None),
        ("2 days ago", None),
    ],
)
def test_dates_google_shows(text: str, expected: datetime | None) -> None:
    assert parse_date(text) == expected


def test_hits_are_exact_matches_with_first_seen() -> None:
    match = parse_exact(EXACT, SEL, base_url=BASE)[0]
    hit = to_hit(match, page_url="https://www.trip.com/moments/detail/x/?utm_source=g", rank=1,
                 frame_sha256=FRAME, evidence_sha256="e" * 64)  # fmt: skip
    assert hit.engine == "google_lens" and hit.match_type == "exact"
    assert hit.first_seen == datetime(2024, 11, 3, tzinfo=UTC)
    assert hit.canonical_url == "https://www.trip.com/moments/detail/x"
    assert hit.extra == {"evidence_sha256": "e" * 64}


# ---- /goto resolution: reads the redirect, never follows it ----


class _Redirects(http.server.BaseHTTPRequestHandler):
    def do_GET(self) -> None:
        if self.path.startswith("/goto"):
            self.send_response(302)
            self.send_header("Location", "https://destination.example/page")
        else:
            self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, format: str, *args: object) -> None:
        pass


@pytest.fixture
def redirects() -> Iterator[str]:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _Redirects)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()


async def test_goto_links_resolve_from_the_redirect(redirects: str) -> None:
    async with fixture_browser() as browser:
        assert await resolve(browser.page, f"{redirects}/goto?url=abc") == "https://destination.example/page"
        assert await resolve(browser.page, f"{redirects}/plain") is None


# ---- contract: the adapter against saved pages (offline) ----

START = """<!doctype html><title>Google Images</title>
<div aria-label="Search by image" role="button"
  onclick="document.getElementById('up').hidden = false">camera</div>
<div id="up" hidden><span onclick="document.getElementById('file').click()">upload a file</span>
<input id="file" type="file" hidden onchange="location.href='https://www.google.com/search?vsrid=x&udm=26'"></div>"""
LENS = """<!doctype html><title>Google Search</title><div id="search"><div id="rso">
<a href="/search?udm=48&vsrid=x">Exact matches</a></div></div>"""
LENS_NO_EXACT = """<!doctype html><title>Google Search</title><div id="search"><div id="rso">
<a href="/search?udm=44">Visual matches</a></div></div>"""


def google_routes(lens: str = LENS, first_results: str | None = None) -> object:
    served = {"results": 0}

    async def handle(route: Route) -> None:
        url = route.request.url
        if url.startswith("https://images.google.com/"):
            body = START
        elif "udm=48" in url:
            body = EXACT
        else:
            served["results"] += 1
            body = first_results if first_results and served["results"] == 1 else lens
        await route.fulfill(status=200, content_type="text/html", body=body)

    return handle


@pytest.fixture
def resolved(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """Stands in for Google's redirects: /goto link n → https://example.org/page-n."""
    seen: list[str] = []

    async def fake(_page: object, goto: str) -> str:
        seen.append(goto)
        return f"https://example.org/page-{len(seen)}"

    monkeypatch.setattr(adapter, "resolve", fake)
    monkeypatch.setattr(adapter, "pause", _no_pause)
    return seen


async def _no_pause(*_args: float) -> None:
    return None


def context(browser: object, **kw: object) -> FakeContext:
    ctx = FakeContext(ADAPTER, browser=browser, **kw)  # type: ignore[arg-type]
    ctx.add_evidence(QUERY, mime="image/jpeg")
    return ctx


async def test_mv003_contract_upload_exact_matches_capture_and_results(resolved: list[str]) -> None:
    async with fixture_browser() as browser:
        await browser.page.route("https://*.google.com/**", google_routes())  # type: ignore[arg-type]
        ctx = context(browser)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=8))
    assert summary.results == 8 and len(resolved) == 8
    hits = [r for r in ctx.results if isinstance(r, RevImgHit)]
    assert [str(h.page_url) for h in hits][:2] == ["https://example.org/page-1", "https://example.org/page-2"]
    assert all(h.match_type == "exact" and h.engine == "google_lens" for h in hits)
    assert hits[0].site_name == "Trip.com" and hits[0].first_seen == datetime(2024, 11, 3, tzinfo=UTC)
    _shot, page = ctx.captures
    assert "udm=48" in page["source_url"] and all(h.extra["evidence_sha256"] == page["sha256"] for h in hits)
    assert ctx.tokens == 1


async def test_no_exact_matches_tab_means_zero_results(
    resolved: list[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(adapter, "EXACT_TAB_WAIT_S", 1)
    async with fixture_browser() as browser:
        await browser.page.route("https://*.google.com/**", google_routes(LENS_NO_EXACT))  # type: ignore[arg-type]
        ctx = context(browser)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME))
    assert summary.results == 0 and len(ctx.captures) == 2 and resolved == []


async def test_ui003_unusual_traffic_page_is_handed_to_the_operator(resolved: list[str]) -> None:
    async with fixture_browser() as browser:
        await browser.page.route("https://*.google.com/**", google_routes(first_results=SORRY))  # type: ignore[arg-type]

        async def operator(_reason: str) -> None:
            await browser.page.reload()  # solved: Google sends the browser on to the results

        ctx = context(browser, on_handoff=operator)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=3))
    assert len(ctx.handoffs) == 1 and summary.results == 3


# ---- live canary (08 §5): run by hand or nightly, never in CI ----


@pytest.mark.live
async def test_canary_famous_public_domain_photo(tmp_path: Path) -> None:
    """≥3 resolved pages for a famous public-domain photo. A fresh profile usually meets Google's
    reCAPTCHA first: run it headed and tick it (the hand-off is the operator's job)."""
    async with live_browser(tmp_path / "profile") as browser:

        async def operator(reason: str) -> None:
            print(f"\n>>> {reason}\n>>> Solve it in the browser window; continuing in 60 s.")  # noqa: T201 - manual canary
            await browser.page.wait_for_timeout(60_000)

        ctx = context(browser, on_handoff=operator)
        try:
            summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=10))
        except Exception:
            await browser.page.screenshot(path=str(tmp_path / "stopped.png"), full_page=True)
            raise
    assert summary.results >= 3, f"{summary.message}; see {tmp_path}"
