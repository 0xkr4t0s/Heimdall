"""web_search tests (04 §8, 08 §2): parse tests on saved results pages, offline contract tests with
the saved pages answering the engine's and the result sites' URLs, and a live canary (marked `live`,
never in CI). See fixtures/README.md for where the saved pages come from."""

from __future__ import annotations

import asyncio
from collections.abc import Callable, Mapping
from pathlib import Path

import pytest
from playwright.async_api import Route
from pydantic import ValidationError

from heimdall.adapters.testing import FakeContext, fixture_browser, live_browser
from heimdall.adapters.web_search import ADAPTER
from heimdall.adapters.web_search.adapter import SEL, WebSearchInput
from heimdall.adapters.web_search.parse import (
    WebPageText,
    WebSearchHit,
    page_text,
    parse_results,
    search_url,
    target_url,
)
from heimdall.core.errors import Blocked

FIXTURES = Path(__file__).parent / "fixtures"
RESULTS = (FIXTURES / "2026-12-18_results_cafe_sperl.html").read_text()
NO_RESULTS = (FIXTURES / "2026-12-18_no_results.html").read_text()
ANOMALY = (FIXTURES / "2026-12-18_anomaly.html").read_text()
REFUSED = (FIXTURES / "2026-12-18_refused.html").read_text()
CAFE_PAGE = (FIXTURES / "page_cafe_sperl.html").read_text()
QUERY = '"Café Sperl" Gumpendorfer'
BASE = "https://html.duckduckgo.com/html/?q=x"
ENGINE = "https://html.duckduckgo.com/**"


# ---- parse.py on saved pages ----


def test_geo023_parses_ranked_results_with_title_address_and_snippet() -> None:
    hits = parse_results(RESULTS, SEL, query=QUERY, base_url=BASE, evidence_sha256="e" * 64)
    assert [h.rank for h in hits] == [1, 2, 3, 4, 5]
    first = hits[0]
    assert first.engine == "duckduckgo" and first.query == QUERY
    assert str(first.url) == "https://en.wikipedia.org/wiki/Caf%C3%A9_Sperl"  # out of the engine's redirect
    assert first.title == "Café Sperl - Wikipedia" and first.site_name == "en.wikipedia.org"
    assert first.snippet is not None and "Gumpendorfer Straße 11" in first.snippet
    assert first.evidence_sha256 == "e" * 64
    assert hits[1].canonical_url == "https://www.cafesperl.at/"  # 03 §3: tracking params dropped
    assert str(hits[3].url) == "https://www.openstreetmap.org/node/1234567890"  # a direct link
    assert hits[4].snippet is None  # a row without a snippet is still a result


def test_adverts_repeats_and_unusable_links_are_left_out() -> None:
    hits = parse_results(RESULTS, SEL, query=QUERY, base_url=BASE, max_results=30)
    urls = [str(h.url) for h in hits]
    assert not any("example.com" in u or "duckduckgo.com" in u for u in urls)  # the advert
    assert sum("cafesperl.at" in u for u in urls) == 1  # the same page listed twice
    assert all(u.startswith("https://") for u in urls)


def test_max_results_and_pages_without_results() -> None:
    assert len(parse_results(RESULTS, SEL, query=QUERY, base_url=BASE, max_results=2)) == 2
    assert parse_results(NO_RESULTS, SEL, query="zxqvjw", base_url=BASE) == []
    assert parse_results(ANOMALY, SEL, query="x", base_url=BASE) == []


def test_target_url_unwraps_the_redirect_and_drops_everything_else() -> None:
    wrapped = "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fa%3Fb%3D1%26c%3D2&rut=abc"
    assert target_url(wrapped) == "https://example.org/a?b=1&c=2"
    assert target_url("https://example.org/page") == "https://example.org/page"
    assert target_url("https://duckduckgo.com/y.js?ad_domain=example.com") is None
    assert target_url("https://duckduckgo.com/l/?uddg=javascript%3Aalert(1)") is None
    assert target_url("https://duckduckgo.com/l/?rut=abc") is None
    assert target_url("javascript:void(0)") is None and target_url(None) is None


def test_search_url_and_input_rules() -> None:
    assert search_url("https://html.duckduckgo.com/html/", "a b&c", "de-de") == (
        "https://html.duckduckgo.com/html/?q=a+b%26c&kl=de-de"
    )
    assert WebSearchInput(query="  Café \n Sperl ").query == "Café Sperl"
    for bad in ({"query": "   "}, {"query": "x", "read": 6}, {"query": "x", "max_results": 31}):
        with pytest.raises(ValidationError):
            WebSearchInput.model_validate(bad)
    with pytest.raises(ValidationError):
        WebSearchInput(query="x", region="Germany")


def test_page_text_keeps_the_title_tidies_and_cuts() -> None:
    text, cut = page_text("A  title", "line one   \r\n\n\n\n\nline two\n", 1000)
    assert text == "A title\n\nline one\n\nline two\n" and not cut
    assert page_text("Same", "Same\nbody", 1000)[0] == "Same\nbody\n"  # no doubled heading
    assert page_text("T", "  \n ", 1000) == ("", False)
    text, cut = page_text(None, "x" * 50, 10)
    assert text == "x" * 10 + "\n" and cut


# ---- contract: the adapter against saved pages (offline) ----


def site_routes(pages: Mapping[str, str | Callable[[], str]]) -> Callable[[Route], object]:
    """Answers the engine and the result sites from saved pages, by URL prefix; anything else is
    left to the fixture browser, which aborts it."""

    async def handle(route: Route) -> None:
        url = route.request.url
        for prefix, body in pages.items():
            if url.startswith(prefix):
                html = body() if callable(body) else body
                await route.fulfill(status=200, content_type="text/html; charset=utf-8", body=html)
                return
        await route.fallback()

    return handle


def test_every_run_is_noisy_and_the_adapter_is_a_browser_adapter() -> None:
    assert ADAPTER.noisy(WebSearchInput(query="x")) is True  # the terms go to a third party (06 §4)
    assert ADAPTER.meta.kind == "browser" and ADAPTER.meta.source_key == "duckduckgo"
    limit = ADAPTER.meta.rate_limit
    assert (limit.rate, limit.per_seconds, limit.burst, limit.concurrency) == (1, 20, 1, 1)  # 11-data-sources


async def test_geo023_contract_search_capture_and_results() -> None:
    asked: list[str] = []

    def results() -> str:
        return RESULTS

    async with fixture_browser() as browser:
        page = browser.page
        page.on("request", lambda r: asked.append(r.url))
        await page.route("**/*", site_routes({"https://html.duckduckgo.com/": results}))
        ctx = FakeContext(ADAPTER, browser=browser)
        summary = await ADAPTER.run(ctx, WebSearchInput(query=QUERY, max_results=3, region="at-de"))
    assert asked[0] == "https://html.duckduckgo.com/html/?q=%22Caf%C3%A9+Sperl%22+Gumpendorfer&kl=at-de"
    assert summary.results == 3 and summary.evidence == 2
    assert all(isinstance(r, WebSearchHit) for r in ctx.results) and len(ctx.results) == 3
    shot, html = ctx.captures
    assert shot["mime"] == "image/png" and html["mime"] == "text/html"
    assert html["source_url"] == asked[0]
    assert all(r.evidence_sha256 == html["sha256"] for r in ctx.results)  # type: ignore[attr-defined]
    assert ctx.tokens == 1  # one search, one rate-limit token
    assert ctx.entities == {}  # listed results stay out of the graph
    assert ctx.progress_calls[-1][0] == 100
    # Nothing but the results page was opened: no result link is followed without read mode.
    assert all(".duckduckgo.com/" in u for u in asked if u.startswith("http"))


async def test_a_page_that_says_no_results_is_zero_results() -> None:
    async with fixture_browser() as browser:
        await browser.page.route(ENGINE, site_routes({"https://": NO_RESULTS}))
        ctx = FakeContext(ADAPTER, browser=browser)
        summary = await ADAPTER.run(ctx, WebSearchInput(query="zxqvjw kpfmhh 99817", read=3))
    assert summary.results == 0 and ctx.results == [] and len(ctx.captures) == 2


async def test_ui003_challenge_is_handed_to_the_operator() -> None:
    solved = False

    async with fixture_browser() as browser:
        await browser.page.route(ENGINE, site_routes({"https://": lambda: RESULTS if solved else ANOMALY}))

        async def operator(_reason: str) -> None:
            nonlocal solved
            solved = True
            await browser.page.reload()

        ctx = FakeContext(ADAPTER, browser=browser, on_handoff=operator)
        summary = await ADAPTER.run(ctx, WebSearchInput(query=QUERY, max_results=2))
    assert len(ctx.handoffs) == 1 and "Challenge" in ctx.handoffs[0]
    assert summary.results == 2
    assert len(ctx.captures) == 2  # only the real results page became evidence, not the challenge


async def test_an_outright_refusal_is_blocked_not_zero_results() -> None:
    """Seen live from a datacenter exit: a bare "If this persists, please email us" page."""
    async with fixture_browser() as browser:
        await browser.page.route(ENGINE, site_routes({"https://": REFUSED}))
        ctx = FakeContext(ADAPTER, browser=browser)
        with pytest.raises(Blocked, match="refused this exit"):
            await ADAPTER.run(ctx, WebSearchInput(query=QUERY))
    assert ctx.results == [] and ctx.captures == [] and ctx.handoffs == []


async def test_read_mode_keeps_the_visible_text_of_result_pages_as_text_evidence() -> None:
    sub_requests: list[str] = []
    pages = {
        "https://html.duckduckgo.com/": RESULTS,
        "https://en.wikipedia.org/": "<title>Café Sperl - Wikipedia</title><p>A café in Vienna.</p>",
        "https://www.cafesperl.at/": CAFE_PAGE,
    }
    async with fixture_browser() as browser:
        page = browser.page
        page.on("request", lambda r: sub_requests.append(r.url))
        await page.route("**/*", site_routes(pages))
        ctx = FakeContext(ADAPTER, browser=browser)
        summary = await ADAPTER.run(ctx, WebSearchInput(query=QUERY, max_results=5, read=2))
        assert page.url == "about:blank"  # the profile isn't left on a result site
    hits = [r for r in ctx.results if isinstance(r, WebSearchHit)]
    read = [r for r in ctx.results if isinstance(r, WebPageText)]
    assert len(hits) == 5 and [r.rank for r in read] == [1, 2]
    assert summary.results == 7 and summary.evidence == 4 and "read 2 of 2" in summary.message
    assert ctx.tokens == 1  # reading takes no search token

    cafe = read[1]
    assert (
        cafe.error is None and cafe.final_url == "https://www.cafesperl.at/?utm_source=ddg&utm_medium=organic"
    )
    assert cafe.title == "Café Sperl | Wiener Kaffeehaus seit 1880" and not cafe.truncated
    captured = next(c for c in ctx.captures if c["sha256"] == cafe.text_sha256)
    assert captured["mime"] == "text/plain" and captured["source_url"] == cafe.final_url
    assert captured["original_name"] == "02-www.cafesperl.at.txt"
    text = ctx.blobs[cafe.text_sha256 or ""].decode()
    assert text.startswith("Café Sperl | Wiener Kaffeehaus seit 1880\n\n")
    assert "Gumpendorfer Straße 11, 1060 Wien" in text and "Öffnungszeiten" in text
    assert "hidden promotional" not in text and "not visible text" not in text  # only what the page shows
    assert "\n\n\n" not in text and cafe.chars == len(text)

    # The read page is in the graph with its text as proof (GRAPH-001); listed-only results are not.
    web = [e for e in ctx.entities.values() if e.schema == "HdWebResult"]
    docs = {e.id: e for e in ctx.entities.values() if e.schema == "HyperText"}
    assert len(web) == 2 and len(docs) == 2
    sperl = next(e for e in web if e.props["canonicalUrl"] == ["https://www.cafesperl.at/"])
    assert sperl.props["engines"] == ["duckduckgo"]
    assert docs[sperl.props["proof"][0]].props["contentHash"] == [cafe.text_sha256]
    # The page's sub-resource on an internal host was refused before it left the browser.
    assert "https://tiles.internal/pixel.gif" in sub_requests


async def test_internal_addresses_are_never_opened() -> None:
    """06 §8: a result link, a redirect or a script's navigation that points into the platform's own
    network is refused before the request is sent; the run goes on with the other pages. A local
    server stands in for an internal service and must never be reached."""
    reached: list[bytes] = []

    async def internal_service(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        reached.append(await reader.read(200))
        writer.write(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<p>internal secret</p>"
        )
        await writer.drain()
        writer.close()

    server = await asyncio.start_server(internal_service, "127.0.0.1", 0)
    local = f"http://127.0.0.1:{server.sockets[0].getsockname()[1]}"
    results = RESULTS.replace("https://www.openstreetmap.org/node/1234567890", f"{local}/admin")
    assert f"{local}/admin" in results

    async def handle(route: Route) -> None:
        url = route.request.url
        if url.startswith("https://html.duckduckgo.com/html/"):
            await route.fulfill(status=200, content_type="text/html", body=results)
        elif url.startswith("https://en.wikipedia.org/"):  # redirects into the internal network
            await route.fulfill(status=302, headers={"location": f"{local}/redirected"})
        elif url.startswith("https://www.cafesperl.at/"):  # a script moves the page there
            body = f"<title>t</title><p>moving</p><script>location.href = '{local}/scripted'</script>"
            await route.fulfill(status=200, content_type="text/html", body=body)
        elif url.startswith("https://www.wien.info/"):
            body = f'<title>ok</title><p>public page</p><img src="{local}/pixel.gif"><iframe src="http://redis:6379/"></iframe>'
            await route.fulfill(status=200, content_type="text/html", body=body)
        else:
            await route.fallback()

    async with server, fixture_browser() as browser:
        await browser.page.route("**/*", handle)
        ctx = FakeContext(ADAPTER, browser=browser)
        summary = await ADAPTER.run(ctx, WebSearchInput(query=QUERY, max_results=5, read=4))
    read = {r.rank: r for r in ctx.results if isinstance(r, WebPageText)}
    assert sorted(read) == [1, 2, 3, 4]
    assert read[1].text_sha256 is None and "internal address (127.0.0.1)" in (read[1].error or "")  # redirect
    assert read[2].text_sha256 is None and "internal address" in (read[2].error or "")  # script
    assert read[3].error is None and read[3].text_sha256  # the public page is read, minus its internal parts
    assert read[4].url == f"{local}/admin" and "non-public address" in (
        read[4].error or ""
    )  # the link itself
    assert reached == []  # no request got as far as the internal service
    assert not any(b"internal secret" in blob for blob in ctx.blobs.values())
    assert "read 1 of 4" in summary.message and summary.evidence == 3


async def test_pages_that_cannot_be_read_are_reported_and_skipped() -> None:
    async def handle(route: Route) -> None:
        url = route.request.url
        if url.startswith("https://html.duckduckgo.com/"):
            await route.fulfill(status=200, content_type="text/html", body=RESULTS)
        elif url.startswith("https://en.wikipedia.org/"):
            await route.fulfill(status=403, content_type="text/html", body="<p>Forbidden</p>")
        elif url.startswith("https://www.cafesperl.at/"):
            await route.fulfill(
                status=200, content_type="text/html", body='<div id="challenge-form">Verify</div>'
            )
        elif url.startswith("https://www.wien.info/"):
            await route.fulfill(
                status=200, content_type="text/html", body="<title>Empty</title><body></body>"
            )
        elif url.startswith("https://www.openstreetmap.org/"):
            await route.fulfill(status=200, content_type="text/html", body="<p>" + "word " * 100 + "</p>")
        else:
            await route.abort("connectionrefused")

    async with fixture_browser() as browser:
        await browser.page.route("**/*", handle)
        ctx = FakeContext(ADAPTER, browser=browser, config={**ADAPTER.meta.config, "read_max_chars": 40})
        summary = await ADAPTER.run(ctx, WebSearchInput(query=QUERY, max_results=5, read=5))
    read = {r.rank: r for r in ctx.results if isinstance(r, WebPageText)}
    assert read[1].error == "HTTP 403"
    assert "challenge page" in (read[2].error or "") and ctx.handoffs == []  # skipped, not handed over
    assert read[3].error == "the page shows no text"
    assert read[4].error is None and read[4].truncated and read[4].chars <= 41  # cut at the cap
    assert (read[5].error or "").startswith("could not open")
    assert "read 1 of 5" in summary.message and summary.results == 10


# ---- live canary (08 §5): run by hand or nightly, never in CI ----


@pytest.mark.live
async def test_canary_a_well_known_place(tmp_path: Path) -> None:
    """≥3 results for a famous landmark, one of them on Wikipedia, and one page read. On failure
    the captured page (or a screenshot of where the run stopped) is kept in tmp_path (10 §5)."""
    async with live_browser(tmp_path / "profile") as browser:
        ctx = FakeContext(ADAPTER, browser=browser)
        try:
            summary = await ADAPTER.run(ctx, WebSearchInput(query='"Eiffel Tower" Paris', read=1))
        except Exception:
            await browser.page.screenshot(path=str(tmp_path / "stopped.png"), full_page=True)
            raise
    hits = [r for r in ctx.results if isinstance(r, WebSearchHit)]
    if len(hits) < 3:
        for captured in ctx.captures[:2]:
            suffix = ".png" if captured["mime"] == "image/png" else ".html"
            (tmp_path / f"captured{suffix}").write_bytes(ctx.blobs[captured["sha256"]])
    assert len(hits) >= 3, f"{summary.message}; captured page in {tmp_path}"
    assert any((h.site_name or "").endswith("wikipedia.org") for h in hits)
    assert any(isinstance(r, WebPageText) for r in ctx.results)
