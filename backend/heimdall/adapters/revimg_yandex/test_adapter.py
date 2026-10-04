"""revimg_yandex tests (04 §8, 08 §2): parse tests on recorded pages, offline contract tests with
the saved pages answering Yandex's URLs, and a live canary (marked `live`, never in CI)."""

from __future__ import annotations

import hashlib
import re
from collections.abc import Callable
from pathlib import Path

import pytest
from playwright.async_api import Route

from heimdall.adapters.revimg_kit import RevImgInput
from heimdall.adapters.revimg_yandex import ADAPTER, adapter
from heimdall.adapters.revimg_yandex.adapter import SEL
from heimdall.adapters.revimg_yandex.parse import parse_sites, sites_url
from heimdall.adapters.testing import FakeContext, fixture_browser, live_browser
from heimdall.core.errors import InvalidInput, SourceUnavailable
from heimdall.fusion.hits import RevImgHit

FIXTURES = Path(__file__).parent / "fixtures"
QUERY = FIXTURES / "2026-10-04_query_eiffel.jpg"
SITES = (FIXTURES / "2026-10-04_sites_eiffel.html").read_text()
NOISE = (FIXTURES / "2026-10-04_sites_noise.html").read_text()
RESULTS = (FIXTURES / "2026-10-04_results_eiffel.html").read_text()
STILL_LOADING = (FIXTURES / "2026-10-04_sites_still_loading.html").read_text()
FRAME = hashlib.sha256(QUERY.read_bytes()).hexdigest()
BASE = "https://yandex.com/images/search?cbir_id=1&cbir_page=sites"


# ---- parse.py on recorded pages ----


def test_mv003_parses_the_pages_that_contain_the_image() -> None:
    hits = parse_sites(SITES, SEL, frame_sha256=FRAME, base_url=BASE, evidence_sha256="e" * 64)
    assert len(hits) == 20
    first = hits[0]
    assert first.engine == "yandex" and first.rank == 1 and first.frame_sha256 == FRAME
    assert first.site_name == "pinterest.com" and first.page_title
    assert str(first.page_url).startswith("https://www.pinterest.com/")
    assert "utm_" not in first.canonical_url  # 03 §3: tracking params dropped
    assert first.image_url is not None and first.image_url.host == "i.pinimg.com"
    assert first.thumb_url is not None and str(first.thumb_url).startswith("https://avatars.mds.yandex.net/")
    assert (first.width, first.height) == (474, 877)
    assert first.extra["evidence_sha256"] == "e" * 64
    assert [h.rank for h in hits] == list(range(1, 21))


def test_noise_query_still_parses_lazy_rows() -> None:
    """Yandex answers a random-noise image with visually similar noise pages, some rows lacking
    thumbnails that hadn't loaded yet."""
    hits = parse_sites(NOISE, SEL, frame_sha256=FRAME, base_url=BASE)
    assert len(hits) == 20
    assert {h.match_type for h in hits} == {"unknown"}
    assert any(h.site_name == "dreamstime.com" for h in hits)


def test_max_results_and_empty_pages() -> None:
    assert len(parse_sites(SITES, SEL, frame_sha256=FRAME, base_url=BASE, max_results=5)) == 5
    assert parse_sites("<html><body></body></html>", SEL, frame_sha256=FRAME, base_url=BASE) == []


def test_sites_url_from_the_results_url() -> None:
    url = "https://yandex.com/images/search?rpt=imageview&cbir_id=4716859%2Fabc&cbir_page=search-by-image"
    assert (
        sites_url(url)
        == "https://yandex.com/images/search?rpt=imageview&cbir_id=4716859%2Fabc&cbir_page=sites"
    )
    assert sites_url("https://yandex.com/images/") is None


# ---- contract: the adapter against saved pages (offline) ----

START = """<!doctype html><title>Yandex Images</title>
<button aria-label="Image search">Image search</button>
<input type="file"
  onchange="location.href='/images/search?rpt=imageview&cbir_id=1%2Fx&cbir_page=search-by-image'">"""
CAPTCHA = (
    """<!doctype html><title>Are you not a robot?</title><div class="CheckboxCaptcha">I'm not a robot</div>"""
)


def _late_list(html: str, delay_ms: int) -> str:
    """The live Sites page draws its frame and loading placeholders first and adds the list items
    later. Here they replace a placeholder after `delay_ms`, longer than the scroll loop's patience,
    so only the explicit wait for the list finds them."""
    start = html.index('<ul class="CbirSites-Items"')
    end = html.index("</ul>", start) + len("</ul>")
    script = (
        "<script>setTimeout(() => { document.getElementById('placeholder').remove();"
        " const t = document.getElementById('late'); t.replaceWith(t.content.cloneNode(true));"
        f" }}, {delay_ms})</script>"
    )
    placeholder = '<div id="placeholder" class="CbirSitesSkeleton">loading</div>'
    return f'{html[:start]}{placeholder}<template id="late">{html[start:end]}</template>{script}{html[end:]}'


SLOW_SITES = _late_list(SITES, 5000)


def yandex_routes(results_page: Callable[[], str], sites: str = SITES) -> Callable[[Route], object]:
    async def handle(route: Route) -> None:
        url = route.request.url
        if "cbir_page=sites" in url:
            body = sites
        elif "cbir_page=" in url:
            body = results_page()
        else:
            body = START
        await route.fulfill(status=200, content_type="text/html", body=body)

    return handle


def context(browser: object, **kw: object) -> FakeContext:
    ctx = FakeContext(ADAPTER, browser=browser, **kw)  # type: ignore[arg-type]
    ctx.add_evidence(QUERY, mime="image/jpeg")
    return ctx


async def test_mv003_contract_upload_sites_capture_and_results() -> None:
    async with fixture_browser() as browser:
        await browser.page.route("https://yandex.com/**", yandex_routes(lambda: RESULTS))
        ctx = context(browser)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=10))
    assert summary.results == 10 and len(ctx.results) == 10
    assert all(isinstance(r, RevImgHit) and r.engine == "yandex" for r in ctx.results)
    shot, page = ctx.captures
    assert shot["mime"] == "image/png" and page["mime"] == "text/html"
    assert "cbir_page=sites" in page["source_url"]
    html_sha = page["sha256"]
    assert all(r.extra["evidence_sha256"] == html_sha for r in ctx.results)  # type: ignore[attr-defined]
    assert ctx.tokens == 1  # one search, one rate-limit token
    assert ctx.progress_calls[-1][0] == 100


async def test_waits_for_a_sites_list_that_renders_late() -> None:
    """Regression: the live canary once captured the Sites page before its list appeared (0 hits)."""
    async with fixture_browser() as browser:
        await browser.page.route("https://yandex.com/**", yandex_routes(lambda: RESULTS, SLOW_SITES))
        ctx = context(browser)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=5))
    assert summary.results == 5


def _frame_then_placeholders(html: str) -> str:
    """Recorded live: the Sites page appeared, then re-rendered into loading placeholders that
    stayed (2026-10-04_sites_still_loading.html). The frame here disappears after 1 s."""
    frame = '<div id="frame" class="CbirSitesPage">Sites</div>'
    script = "<script>setTimeout(() => document.getElementById('frame').remove(), 1000)</script>"
    return re.sub(r"(<body[^>]*>)", lambda m: m.group(1) + frame + script, html, count=1)


async def test_placeholders_that_never_clear_fail_as_unavailable_not_as_no_results(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Regression (live canary, 2026-10-04): stuck placeholders were reported as "0 pages"."""
    monkeypatch.setattr(adapter, "LIST_TIMEOUT_S", 1.0)
    stuck = _frame_then_placeholders(STILL_LOADING)
    assert 'id="frame"' in stuck
    loads = 0

    def count_sites() -> str:
        nonlocal loads
        loads += 1
        return stuck

    async with fixture_browser() as browser:
        routes = yandex_routes(lambda: RESULTS)

        async def handle(route: Route) -> None:
            if "cbir_page=sites" in route.request.url:
                await route.fulfill(status=200, content_type="text/html", body=count_sites())
            else:
                await routes(route)  # type: ignore[misc]

        await browser.page.route("https://yandex.com/**", handle)
        ctx = context(browser)
        with pytest.raises(SourceUnavailable, match="loading placeholders"):
            await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME))
    assert loads == 2  # one reload before giving up
    assert ctx.results == []


async def test_a_loaded_page_without_matches_is_zero_results() -> None:
    start = SITES.index('<ul class="CbirSites-Items"')
    empty = SITES[:start] + SITES[SITES.index("</ul>", start) + len("</ul>") :]
    async with fixture_browser() as browser:
        await browser.page.route("https://yandex.com/**", yandex_routes(lambda: RESULTS, empty))
        ctx = context(browser)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME))
    assert summary.results == 0 and len(ctx.captures) == 2


async def test_ui003_captcha_is_handed_to_the_operator() -> None:
    solved = False

    async with fixture_browser() as browser:
        await browser.page.route(
            "https://yandex.com/**", yandex_routes(lambda: RESULTS if solved else CAPTCHA)
        )

        async def operator(_reason: str) -> None:
            nonlocal solved
            solved = True
            await browser.page.reload()

        ctx = context(browser, on_handoff=operator)
        summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=3))
    assert len(ctx.handoffs) == 1 and summary.results == 3


async def test_rejects_queries_that_are_not_image_evidence_of_the_case(tmp_path: Path) -> None:
    async with fixture_browser() as browser:
        ctx = FakeContext(ADAPTER, browser=browser)
        with pytest.raises(InvalidInput, match="no evidence"):
            await ADAPTER.run(ctx, RevImgInput(image_sha256="0" * 64))
        text = tmp_path / "note.txt"
        text.write_text("not an image")
        item = ctx.add_evidence(text, mime="text/plain")
        with pytest.raises(InvalidInput, match="not an image"):
            await ADAPTER.run(ctx, RevImgInput(image_sha256=item.ref.sha256))
    assert ctx.tokens == 0  # rejected before any request


# ---- live canary (08 §5): run by hand or nightly, never in CI ----


@pytest.mark.live
async def test_canary_famous_public_domain_photo(tmp_path: Path) -> None:
    """≥3 pages for a famous public-domain photo. On failure, the captured page (or a screenshot of
    where the run stopped) is kept in tmp_path for the broken-adapter runbook (10 §5)."""
    async with live_browser(tmp_path / "profile") as browser:
        ctx = context(browser)
        try:
            summary = await ADAPTER.run(ctx, RevImgInput(image_sha256=FRAME, max_results=20))
        except Exception:
            await browser.page.screenshot(path=str(tmp_path / "stopped.png"), full_page=True)
            raise
    if summary.results < 3:
        for captured in ctx.captures:
            suffix = ".png" if captured["mime"] == "image/png" else ".html"
            (tmp_path / f"captured{suffix}").write_bytes(ctx.blobs[captured["sha256"]])
    assert summary.results >= 3, f"{summary.message}; captured page in {tmp_path}"
