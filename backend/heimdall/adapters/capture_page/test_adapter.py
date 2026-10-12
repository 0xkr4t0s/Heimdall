"""capture_page tests (04 §8, 08 §2): pure helpers, offline contract tests with a synthetic site
answering https://example.org through the browser, and a live canary (marked `live`, never in CI)."""

from __future__ import annotations

import gzip
import hashlib
import json
from collections.abc import Callable
from datetime import UTC, datetime
from io import BytesIO
from pathlib import Path
from typing import Any

import httpx
import pytest
import respx
from playwright.async_api import Route
from pydantic import ValidationError
from warcio.archiveiterator import ArchiveIterator

from heimdall.adapters.capture_page import ADAPTER, adapter
from heimdall.adapters.capture_page.adapter import ArchiveSubmission, CaptureInput, PageCaptureResult
from heimdall.adapters.capture_page.parse import (
    Exchange,
    Snapshot,
    archive_today_snapshot,
    parse_spn_status,
    parse_spn_submit,
    tls_summary,
    warc_request_headers,
    warc_response_headers,
)
from heimdall.adapters.testing import FakeContext, fixture_browser, live_browser, serve_fixtures

FIXTURES = Path(__file__).parent / "fixtures"
SITE_DIR = FIXTURES / "site"  # synthetic, no real site
ARTICLE = (SITE_DIR / "news" / "index.html").read_text()
CHALLENGE = (FIXTURES / "challenge.html").read_text()
SITE = "https://example.org"
FINAL = f"{SITE}/news/harbour-fire"
SPN = "https://web.archive.org"
BUNDLE = ["screenshot.png", "page.html", "capture.warc.gz", "headers.json", "capture.json"]


# ---- pure helpers ----


def test_spn_submit_answers() -> None:
    redirected = parse_spn_submit(f"{SPN}/web/20261010171000/{FINAL}", {}, "", SPN)
    assert redirected == Snapshot(f"{SPN}/web/20261010171000/{FINAL}", "2026-10-10T17:10:00Z")
    located = parse_spn_submit(
        f"{SPN}/save/{FINAL}", {"content-location": f"/web/20261010171001/{FINAL}"}, "", SPN
    )
    assert isinstance(located, Snapshot) and located.archived_at == "2026-10-10T17:10:01Z"
    queued = parse_spn_submit(
        f"{SPN}/save/{FINAL}", {}, '<script>spn.watchJob("spn2-0a1b2c3d", "/_static/",6000);</script>', SPN
    )
    assert queued == "spn2-0a1b2c3d"
    assert parse_spn_submit(f"{SPN}/save/{FINAL}", {}, "<html>Sorry</html>", SPN) is None


def test_spn_status_answers() -> None:
    assert parse_spn_status({"status": "pending"}, SPN) == "pending"
    done = parse_spn_status({"status": "success", "timestamp": "20261010171500", "original_url": FINAL}, SPN)
    assert done == Snapshot(f"{SPN}/web/20261010171500/{FINAL}", "2026-10-10T17:15:00Z")
    assert parse_spn_status({"status": "error", "message": "Too many captures"}, SPN) is None


def test_archive_today_snapshot_urls() -> None:
    base = "https://archive.ph"
    assert archive_today_snapshot("https://archive.ph/AbCd1", base)
    assert archive_today_snapshot("https://archive.is/AbCd1", base)  # mirror domains
    assert not archive_today_snapshot("https://archive.ph/wip/AbCd1", base)
    assert not archive_today_snapshot("https://archive.ph/submit/?url=x", base)
    assert not archive_today_snapshot("https://example.org/AbCd1", base)


def test_tls_summary() -> None:
    details = {"protocol": "TLS 1.3", "issuer": "R11", "subjectName": "example.org", "validFrom": 1.76e9}
    summary = tls_summary(details)
    assert summary is not None and summary["issuer"] == "R11" and summary["valid_to"] is None
    assert summary["valid_from"] == datetime.fromtimestamp(1.76e9, UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
    assert tls_summary(None) is None


def test_warc_headers_describe_the_stored_body_and_drop_session_material() -> None:
    ex = Exchange(
        url=f"{FINAL}?a=1",
        method="GET",
        request_headers=[(":authority", "example.org"), ("Cookie", "sid=secret"), ("Accept", "*/*")],
        status=200,
        status_text="OK",
        response_headers=[("Content-Encoding", "gzip"), ("Content-Length", "10"), ("Set-Cookie", "a=1")],
        body=b"decoded body",
        seen_at=datetime(2026, 10, 10, tzinfo=UTC),
    )
    resp = warc_response_headers(ex)
    assert resp.get_header("Content-Encoding") is None
    assert resp.get_header("Content-Length") == str(len(b"decoded body"))
    assert resp.get_header("Set-Cookie") == "a=1"  # what the server sent stays
    req = warc_request_headers(ex)
    assert req.to_str().startswith("GET /news/harbour-fire?a=1 HTTP/1.1\r\n")
    assert req.get_header("Cookie") is None and req.get_header(":authority") is None
    assert req.get_header("Host") == "example.org"


def test_input_refuses_internal_hosts_and_archive_is_noisy() -> None:
    for url in ("http://redis:6379/", "http://10.0.0.5/", "http://127.0.0.1:8080/api"):
        with pytest.raises(ValidationError, match="refusing"):
            CaptureInput.model_validate({"url": url})
    assert not ADAPTER.noisy(CaptureInput.model_validate({"url": FINAL}))
    assert ADAPTER.noisy(CaptureInput.model_validate({"url": FINAL, "archive": True}))


# ---- contract: the adapter against a synthetic site (offline) ----


def site(*, article: Callable[[], str] = lambda: ARTICLE, seen: list[str] | None = None) -> Any:
    async def handle(route: Route) -> None:
        url = route.request.url
        if seen is not None:
            seen.append(url)
        if url == FINAL:
            await route.fulfill(
                status=200,
                content_type="text/html; charset=utf-8",
                headers={"X-Served-By": "fixture", "Set-Cookie": "seen=1; Path=/"},
                body=article(),
            )
        elif url.endswith("/static/style.css"):
            await route.fulfill(
                status=200, content_type="text/css", body=(SITE_DIR / "static/style.css").read_text()
            )
        elif url.endswith(".png"):
            name = url.rsplit("/", 1)[1]
            await route.fulfill(
                status=200, content_type="image/png", body=(SITE_DIR / "static" / name).read_bytes()
            )
        else:
            await route.fulfill(status=404, body="not found")

    return handle


def bundle(ctx: FakeContext) -> dict[str, dict[str, Any]]:
    return {c["original_name"]: c for c in ctx.captures}


def manifest_of(ctx: FakeContext) -> dict[str, Any]:
    return json.loads(ctx.blobs[bundle(ctx)["capture.json"]["sha256"]])


async def capture(browser: Any, inp: dict[str, Any], **kw: Any) -> tuple[FakeContext, Any]:
    ctx = FakeContext(ADAPTER, browser=browser, **kw)
    summary = await ADAPTER.run(ctx, CaptureInput.model_validate(inp))
    return ctx, summary


async def test_evd003_bundle_with_manifest_warc_and_headers(tmp_path: Path) -> None:
    async with fixture_browser() as browser:
        await browser.page.context.add_cookies([{"name": "sid", "value": "research-session", "url": SITE}])
        await browser.page.route(f"{SITE}/**", site())
        ctx, summary = await capture(browser, {"url": FINAL}, scratch=tmp_path)

    files = bundle(ctx)
    assert list(files) == BUNDLE
    assert summary.evidence == 5 and summary.results == 1
    assert ctx.tokens == 1  # one page load
    assert all(c["source_url"] == FINAL for c in ctx.captures)

    # The manifest lists every other file with the hash of the stored bytes (bundle integrity).
    manifest = manifest_of(ctx)
    assert manifest["format"] == "heimdall.page_capture/1"
    assert manifest["requested_url"] == manifest["final_url"] == FINAL
    assert manifest["title"] == "Harbour fire: what we know" and manifest["status"] == 200
    assert set(manifest["files"]) == set(BUNDLE) - {"capture.json"}
    for name, entry in manifest["files"].items():
        stored = ctx.blobs[entry["sha256"]]
        assert hashlib.sha256(stored).hexdigest() == entry["sha256"] == files[name]["sha256"]
        assert entry["size"] == len(stored)
    assert manifest["archive_format"] == "warc"
    assert manifest["egress_route"] == "direct" and manifest["run_id"] == "run"
    assert manifest["browser"]["version"].startswith("chromium ")
    assert manifest["browser"]["viewport"]["width"] > 0
    stamps = manifest["timestamps"]
    assert stamps["started_at"] <= stamps["loaded_at"] <= stamps["captured_at"]

    (result,) = ctx.results
    assert isinstance(result, PageCaptureResult)
    assert result.manifest_sha256 == files["capture.json"]["sha256"]
    assert result.files == {n: files[n]["sha256"] for n in BUNDLE if n != "capture.json"}

    # GRAPH-001 (M2.13): the captured document and the web result it documents, citing the manifest.
    page_emit, result_emit = ctx.emits
    assert page_emit["schema"] == "HyperText" and result_emit["schema"] == "HdWebResult"
    assert {e["evidence"].sha256 for e in ctx.emits} == {result.manifest_sha256}
    page_entity = ctx.entities[page_emit["id"]]
    assert page_entity.props["title"] == ["Harbour fire: what we know"]
    assert page_entity.props["sourceUrl"] == [FINAL]
    assert page_entity.props["contentHash"] == [files["page.html"]["sha256"]]
    web = ctx.entities[result_emit["id"]]
    assert web.props["canonicalUrl"] == [FINAL] and web.props["domain"] == ["example.org"]
    assert web.props["proof"] == [page_emit["id"]]

    # Screenshot is a full-page PNG, page.html the rendered DOM.
    assert ctx.blobs[files["screenshot.png"]["sha256"]].startswith(b"\x89PNG")
    assert b'id="end"' in ctx.blobs[files["page.html"]["sha256"]]

    headers = json.loads(ctx.blobs[files["headers.json"]["sha256"]])
    assert headers["final_url"] == FINAL and headers["status"] == 200
    assert headers["redirect_chain"] == []
    assert ["x-served-by", "fixture"] in [[k.lower(), v] for k, v in headers["response_headers"]]
    assert headers["tls"] is None  # served by the test, not over TLS

    # The WARC holds what the browser fetched, request and response, without the profile's cookies.
    warc = ctx.blobs[files["capture.warc.gz"]["sha256"]]
    assert gzip.decompress(warc).startswith(b"WARC/1.1")
    records, bodies = [], {}
    for record in ArchiveIterator(BytesIO(warc)):  # read bodies while iterating; the stream moves on
        records.append(record)
        if record.rec_type == "response":
            bodies[record.rec_headers.get_header("WARC-Target-URI")] = record.content_stream().read()
    assert records[0].rec_type == "warcinfo"
    responses = {r.rec_headers.get_header("WARC-Target-URI"): r for r in records if r.rec_type == "response"}
    assert {FINAL, f"{SITE}/static/style.css", f"{SITE}/static/photo.png"} <= set(responses)
    assert f"{SITE}/static/footer.png" in responses  # lazy image, loaded by the scroll pass
    page = responses[FINAL]
    assert page.http_headers.get_statuscode() == "200"
    assert bodies[FINAL].decode() == ARTICLE
    requests = [r for r in records if r.rec_type == "request"]
    assert requests and all(r.http_headers.get_header("Cookie") is None for r in requests)
    assert manifest["warc"]["responses"] == len(responses) and manifest["warc"]["bodies_left_out"] == 0


async def test_redirect_chain_in_headers_and_warc(tmp_path: Path) -> None:
    """A real HTTP redirect from a local server (a directory without its slash answers 301). The
    input is built without validation, which would refuse the loopback address."""
    with serve_fixtures(SITE_DIR) as base:
        async with fixture_browser() as browser:
            ctx = FakeContext(ADAPTER, browser=browser, scratch=tmp_path)
            await ADAPTER.run(ctx, CaptureInput.model_construct(url=f"{base}/news", archive=False))
    files = bundle(ctx)
    headers = json.loads(ctx.blobs[files["headers.json"]["sha256"]])
    assert headers["final_url"] == f"{base}/news/" and headers["status"] == 200
    web = next(e for e in ctx.entities.values() if e.schema == "HdWebResult")
    assert web.props["url"] == [f"{base}/news", f"{base}/news/"]  # requested, then where it ended
    assert headers["redirect_chain"] == [{"url": f"{base}/news", "status": 301, "location": "/news/"}]
    warc = ctx.blobs[files["capture.warc.gz"]["sha256"]]
    statuses = {
        r.rec_headers.get_header("WARC-Target-URI"): r.http_headers.get_statuscode()
        for r in ArchiveIterator(BytesIO(warc))
        if r.rec_type == "response"
    }
    assert statuses[f"{base}/news"] == "301" and statuses[f"{base}/news/"] == "200"


async def test_warc_failure_falls_back_to_mhtml(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def broken(*_a: Any, **_kw: Any) -> None:
        raise OSError("disk full")

    monkeypatch.setattr(adapter, "write_warc", broken)
    async with fixture_browser() as browser:
        await browser.page.route(f"{SITE}/**", site())
        ctx, _ = await capture(browser, {"url": FINAL}, scratch=tmp_path)
    files = bundle(ctx)
    assert list(files) == ["screenshot.png", "page.html", "capture.mhtml", "headers.json", "capture.json"]
    mhtml = ctx.blobs[files["capture.mhtml"]["sha256"]]
    assert b"Snapshot-Content-Location: " + FINAL.encode() in mhtml
    manifest = manifest_of(ctx)
    assert manifest["archive_format"] == "mhtml" and manifest["warc"] is None
    assert any(event == "capture.warc_failed" for _, event, _ in ctx.log.lines)


async def test_ui003_challenge_is_handed_to_the_operator_before_the_capture(tmp_path: Path) -> None:
    solved = False

    async with fixture_browser() as browser:
        await browser.page.route(f"{SITE}/**", site(article=lambda: ARTICLE if solved else CHALLENGE))

        async def operator(_reason: str) -> None:
            nonlocal solved
            solved = True
            await browser.page.reload()

        ctx, _ = await capture(browser, {"url": FINAL}, scratch=tmp_path, on_handoff=operator)
    assert len(ctx.handoffs) == 1
    assert manifest_of(ctx)["title"] == "Harbour fire: what we know"
    assert b"Verify you are human" not in ctx.blobs[bundle(ctx)["page.html"]["sha256"]]


def archive_today(*, fail: bool = False) -> Any:
    async def handle(route: Route) -> None:
        url = route.request.url
        if fail:
            await route.fulfill(status=503, body="busy")
        elif "/submit/" in url:
            assert "anyway=1" in url and "url=https%3A%2F%2Fexample.org%2Fnews%2Fharbour-fire" in url
            await route.fulfill(
                status=200,
                content_type="text/html",
                body="<script>location.href = '/wip/AbCd1'</script>",
            )
        elif "/wip/" in url:
            await route.fulfill(
                status=200,
                content_type="text/html",
                body="<p>Archiving…</p><script>setTimeout(() => location.href = '/AbCd1', 300)</script>",
            )
        else:
            await route.fulfill(
                status=200,
                content_type="text/html",
                body='<title>archive.ph</title><time itemprop="pubdate" datetime="2026-10-10T17:20:00Z">'
                "10 Oct</time>",
            )

    return handle


async def test_evd004_archive_urls_recorded_on_the_manifest(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(adapter, "SPN_POLL_S", 0.0)
    polls = iter(
        [
            {"status": "pending"},
            {"status": "success", "timestamp": "20261010171900", "original_url": FINAL},
        ]
    )
    async with httpx.AsyncClient() as client, fixture_browser() as browser:
        await browser.page.route(f"{SITE}/**", site())
        await browser.page.route("https://archive.ph/**", archive_today())
        with respx.mock:
            respx.get(f"{SPN}/save/{FINAL}").respond(
                200, text='<script>spn.watchJob("spn2-0a1b2c3d", "/_static/",6000);</script>'
            )
            respx.get(f"{SPN}/save/status/spn2-0a1b2c3d").mock(
                side_effect=lambda _req: httpx.Response(200, json=next(polls))
            )
            ctx, summary = await capture(
                browser, {"url": FINAL, "archive": True}, scratch=tmp_path, http=client
            )

    manifest_sha = bundle(ctx)["capture.json"]["sha256"]
    archives = ctx.archives[manifest_sha]
    assert archives["internet_archive"]["url"] == f"{SPN}/web/20261010171900/{FINAL}"
    assert archives["internet_archive"]["archived_at"] == "2026-10-10T17:19:00Z"
    assert archives["archive_today"]["url"] == "https://archive.ph/AbCd1"
    assert archives["archive_today"]["archived_at"] == "2026-10-10T17:20:00Z"
    submissions = [r for r in ctx.results if isinstance(r, ArchiveSubmission)]
    assert [s.service for s in submissions] == ["internet_archive", "archive_today"]
    assert all(s.error is None and s.manifest_sha256 == manifest_sha for s in submissions)
    assert "archived by 2 of 2" in summary.message


async def test_archive_failures_never_fail_the_capture(tmp_path: Path) -> None:
    async with httpx.AsyncClient() as client, fixture_browser() as browser:
        await browser.page.route(f"{SITE}/**", site())
        await browser.page.route("https://archive.ph/**", archive_today(fail=True))
        ctx = FakeContext(
            ADAPTER,
            browser=browser,
            scratch=tmp_path,
            http=client,
            config={**ADAPTER.meta.config, "archive_timeout_s": 2},
        )
        with respx.mock:
            respx.get(f"{SPN}/save/{FINAL}").respond(429)
            summary = await ADAPTER.run(ctx, CaptureInput.model_validate({"url": FINAL, "archive": True}))
    assert ctx.archives == {}
    errors = {r.service: r.error for r in ctx.results if isinstance(r, ArchiveSubmission)}
    assert errors["internet_archive"] == "Save Page Now: HTTP 429"
    assert errors["archive_today"] is not None and "did not finish" in errors["archive_today"]
    assert list(bundle(ctx)) == BUNDLE and "archived by 0 of 2" in summary.message


# ---- live canary (08 §5): run by hand or nightly, never in CI ----


@pytest.mark.live
async def test_canary_example_dot_com(tmp_path: Path) -> None:
    """A stable public page gives a complete bundle with TLS details. On failure, the screenshot
    of where the run stopped is kept in tmp_path (10 §5)."""
    async with live_browser(tmp_path / "profile", headless=True) as browser:
        ctx = FakeContext(ADAPTER, browser=browser, scratch=tmp_path / "scratch")
        try:
            await ADAPTER.run(ctx, CaptureInput.model_validate({"url": "https://example.com/"}))
        except Exception:
            await browser.page.screenshot(path=str(tmp_path / "stopped.png"), full_page=True)
            raise
    files = bundle(ctx)
    assert list(files) == BUNDLE
    manifest = manifest_of(ctx)
    assert manifest["title"] == "Example Domain" and manifest["archive_format"] == "warc"
    headers = json.loads(ctx.blobs[files["headers.json"]["sha256"]])
    assert headers["tls"] and headers["tls"]["subject_name"]


@pytest.mark.live
async def test_canary_archive_services(tmp_path: Path) -> None:
    """Both archive services take a submission of a stable public page (EVD-004). archive.today may
    ask for a CAPTCHA; run headed and solve it when this canary is run by hand."""
    async with httpx.AsyncClient(timeout=120) as client, live_browser(tmp_path / "profile") as browser:

        async def by_hand(_reason: str) -> None:
            await browser.page.wait_for_timeout(120_000)  # solve it in the headed window

        ctx = FakeContext(
            ADAPTER, browser=browser, scratch=tmp_path / "scratch", http=client, on_handoff=by_hand
        )
        await ADAPTER.run(ctx, CaptureInput.model_validate({"url": "https://example.com/", "archive": True}))
    errors = {r.service: r.error for r in ctx.results if isinstance(r, ArchiveSubmission)}
    assert errors == {"internet_archive": None, "archive_today": None}, errors
    (archives,) = ctx.archives.values()
    assert archives["internet_archive"]["url"].startswith("https://web.archive.org/web/")
