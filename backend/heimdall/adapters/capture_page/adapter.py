"""capture_page: a web page as an evidence bundle (EVD-003), optionally archived (EVD-004); 05 §2.5-2.6.

Flow: record every response the browser receives → open the URL (a challenge is handed to the
operator once) → let lazy content load → screenshot (full page) and rendered HTML → write the WARC
(MHTML through CDP if that fails) and headers.json → capture.json, the manifest that lists the
others' hashes and identifies the bundle. Then, when asked and the case allows noisy actions,
submit the URL to Save Page Now and archive.today; a failure there never fails the capture.

The capture lands in the graph (GRAPH-001, M2.13) as a `HyperText` for the captured document and the
`HdWebResult` of the requested URL, whose `proof` is that document; both cite the manifest. A page
captured from a reverse-search result therefore joins that result's entity (same canonical URL).
"""

from __future__ import annotations

import asyncio
import contextlib
import time
from datetime import datetime
from typing import Any
from urllib.parse import quote

import httpx
from playwright.async_api import CDPSession, Page, Response
from playwright.async_api import Error as PlaywrightError
from playwright.async_api import TimeoutError as PlaywrightTimeout
from pydantic import BaseModel, HttpUrl, field_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.browser_kit import first_match, load_selectors
from heimdall.adapters.capture_page.parse import (
    Exchange,
    Snapshot,
    WarcStats,
    archive_today_snapshot,
    parse_spn_status,
    parse_spn_submit,
    tls_summary,
    to_json,
    write_warc,
)
from heimdall.core.egress import check_public_url
from heimdall.core.errors import (
    AdapterError,
    ChallengeRequired,
    InvalidInput,
    ParseError,
    RateLimited,
    SourceUnavailable,
    Timeout,
)
from heimdall.core.timeutil import utcnow
from heimdall.evidence.types import EvidenceRef
from heimdall.fusion.fuse import domain_of
from heimdall.graph.normalize import canonical_url

SEL = load_selectors(__file__)
MANIFEST_FORMAT = "heimdall.page_capture/1"
BODY_WAIT_S = 15.0  # for response bodies still arriving when the capture is taken
SPN_POLL_S = 5.0
SETTLE_AFTER_HANDOFF_S = 10.0


class CaptureInput(BaseModel):
    url: HttpUrl
    archive: bool = False  # also submit to the Internet Archive and archive.today (noisy, 06 §4)

    @field_validator("url")
    @classmethod
    def _public(cls, url: HttpUrl) -> HttpUrl:
        try:
            check_public_url(str(url))
        except InvalidInput as exc:
            raise ValueError(exc.message) from None
        return url


class PageCaptureResult(BaseModel):
    """One captured page. `manifest_sha256` identifies the bundle (05 §2.5)."""

    requested_url: str
    final_url: str
    title: str | None
    status: int | None  # HTTP status of the final document
    manifest_sha256: str
    files: dict[str, str]  # bundle file name → sha256
    archive_format: str  # "warc" | "mhtml"


class ArchiveSubmission(BaseModel):
    """The outcome of one third-party archive submission (EVD-004)."""

    service: str  # "internet_archive" | "archive_today"
    manifest_sha256: str
    submitted_at: datetime
    url: str | None = None
    archived_at: str | None = None
    error: str | None = None


class CapturePage(Adapter):
    meta = load_meta(__file__)
    Input = CaptureInput
    Result = PageCaptureResult

    def noisy(self, inp: CaptureInput) -> bool:
        return inp.archive

    async def run(self, ctx: RunContext, inp: CaptureInput) -> RunSummary:
        url = str(inp.url)
        page = ctx.browser.page
        cfg = ctx.config
        recorder = _Recorder(page, int(float(cfg["warc_max_mb"]) * 1024 * 1024))
        cdp = await page.context.new_cdp_session(page)
        try:
            # Every resource from the network, so the WARC holds what this load actually fetched.
            await cdp.send("Network.enable")
            await cdp.send("Network.setCacheDisabled", {"cacheDisabled": True})
            await ctx.rate.acquire()
            await ctx.progress(5, f"Opening {url}")
            started_at = utcnow()
            page.on("response", recorder.on_response)
            try:
                opened = await _open(ctx, page, url, float(cfg["load_timeout_s"]))
                loaded_at = utcnow()
                await ctx.progress(30, "Waiting for the page to settle")
                await _settle(ctx, page, float(cfg["settle_s"]), int(float(cfg["max_scrolls"])))
                _check_cancelled(ctx)
                await ctx.progress(50, "Capturing the screenshot and HTML")
                png = await page.screenshot(full_page=True, type="png")
                html = await page.content()
                captured_at = utcnow()
                final_url, title = page.url, await page.title()
            finally:
                page.remove_listener("response", recorder.on_response)
            exchanges = await recorder.finish()
            # After a solved challenge the page is a later document than the one goto returned.
            response = recorder.document or opened
            headers_doc = await _headers_doc(url, page.url, response)

            await ctx.progress(65, "Writing the archive file")
            files: dict[str, EvidenceRef] = {}
            shot = await ctx.capture(
                png, mime="image/png", source_url=final_url, original_name="screenshot.png"
            )
            files["screenshot.png"] = shot
            dom = await ctx.capture(
                html.encode(), mime="text/html", source_url=final_url, original_name="page.html"
            )
            files["page.html"] = dom
            browser_info = await _browser_info(ctx, page)
            archive_name, archive_ref, warc_stats = await _archive_file(
                ctx, cdp, exchanges, final_url, browser_info
            )
            files[archive_name] = archive_ref
            files["headers.json"] = await ctx.capture(
                to_json(headers_doc),
                mime="application/json",
                source_url=final_url,
                original_name="headers.json",
            )
        finally:
            with contextlib.suppress(PlaywrightError):
                await cdp.detach()

        manifest = {
            "format": MANIFEST_FORMAT,
            "requested_url": url,
            "final_url": final_url,
            "title": title or None,
            "status": response.status if response is not None else None,
            "files": {
                name: {"sha256": ref.sha256, "size": ref.size, "mime": ref.mime}
                for name, ref in files.items()
            },
            "archive_format": "warc" if archive_name.endswith(".warc.gz") else "mhtml",
            "warc": _warc_doc(warc_stats, recorder) if warc_stats is not None else None,
            "browser": browser_info,
            "egress_route": ctx.egress.label,  # the label, never the exit IP (06 §2)
            "adapter": {"name": self.meta.name, "version": self.meta.version},
            "run_id": ctx.run_id,
            "timestamps": {
                "started_at": started_at.isoformat(),
                "loaded_at": loaded_at.isoformat(),
                "captured_at": captured_at.isoformat(),
            },
        }
        manifest_ref = await ctx.capture(
            to_json(manifest), mime="application/json", source_url=final_url, original_name="capture.json"
        )
        await ctx.result(
            PageCaptureResult(
                requested_url=url,
                final_url=final_url,
                title=title or None,
                status=manifest["status"],
                manifest_sha256=manifest_ref.sha256,
                files={name: ref.sha256 for name, ref in files.items()},
                archive_format=manifest["archive_format"],
            )
        )
        await _emit(ctx, url, final_url, title or None, captured_at, dom, manifest_ref)
        evidence = len(files) + 1
        message = f"Captured {final_url} ({evidence} files)"
        if not inp.archive:
            await ctx.progress(100, message)
            return RunSummary(message=message, results=1, evidence=evidence)

        archived = 0
        for pct, service, submit in (
            (75, "internet_archive", _save_page_now),
            (90, "archive_today", _archive_today),
        ):
            _check_cancelled(ctx)
            await ctx.progress(pct, f"Submitting to {service.replace('_', ' ')}")
            submitted_at = utcnow()
            try:
                snap = await submit(ctx, final_url)
            except asyncio.CancelledError:
                raise
            except Exception as exc:  # 05 §2.6: an archive failure never fails the capture
                error = exc.message if isinstance(exc, AdapterError) else f"{type(exc).__name__}: {exc}"
                error = (error.splitlines() or [""])[0]
                ctx.log.warning("capture.archive_failed", service=service, error=error[:500])
                await ctx.result(
                    ArchiveSubmission(
                        service=service,
                        manifest_sha256=manifest_ref.sha256,
                        submitted_at=submitted_at,
                        error=error[:500],
                    )
                )
                continue
            entry = {
                "url": snap.url,
                "archived_at": snap.archived_at,
                "submitted_at": submitted_at.isoformat(),
            }
            await ctx.record_archive(manifest_ref.sha256, service, entry)
            await ctx.result(
                ArchiveSubmission(
                    service=service,
                    manifest_sha256=manifest_ref.sha256,
                    submitted_at=submitted_at,
                    url=snap.url,
                    archived_at=snap.archived_at,
                )
            )
            archived += 1
        message += f"; archived by {archived} of 2 services"
        await ctx.progress(100, message)
        return RunSummary(message=message, results=3, evidence=evidence)


async def _emit(
    ctx: RunContext,
    requested_url: str,
    final_url: str,
    title: str | None,
    captured_at: datetime,
    dom: EvidenceRef,
    manifest: EvidenceRef,
) -> None:
    """The captured document and the web result it documents (GRAPH-001, M2.13)."""
    page_id = await ctx.emit_entity(
        "HyperText",
        {
            "title": title or [],
            "sourceUrl": final_url,
            "retrievedAt": captured_at.isoformat(),
            "mimeType": "text/html",
            "contentHash": dom.sha256,
        },
        evidence=manifest,
    )
    await ctx.emit_entity(
        "HdWebResult",
        {
            "canonicalUrl": canonical_url(requested_url),
            "url": list(dict.fromkeys([requested_url, final_url])),
            "title": title or [],
            "domain": domain_of(requested_url) or [],  # the key's domain, as promotion does
            "proof": page_id,
        },
        evidence=manifest,
    )


def _check_cancelled(ctx: RunContext) -> None:
    if ctx.cancelled.is_set():
        raise asyncio.CancelledError


async def _open(ctx: RunContext, page: Page, url: str, timeout_s: float) -> Response | None:
    """Navigate; a challenge page (Cloudflare, CAPTCHA) goes to the operator once (UI-003)."""
    try:
        response = await page.goto(url, wait_until="load", timeout=timeout_s * 1000)
    except PlaywrightTimeout as exc:
        raise Timeout(f"{url} did not load within {timeout_s:g}s") from exc
    except PlaywrightError as exc:
        first = str(exc).splitlines()[0]
        if "Download is starting" in first:
            raise InvalidInput("the URL is a file download, not a page (use media_ingest)") from exc
        raise SourceUnavailable(f"could not open {url}: {first}") from exc
    challenge = await first_match(page, SEL.challenge)
    if challenge is None:
        return response
    ctx.log.info("browser.challenge", url=page.url, selector=challenge)
    await ctx.needs_human(f"Challenge on {page.url}. Solve it in the live view, then resume to capture.")
    _check_cancelled(ctx)
    deadline = time.monotonic() + SETTLE_AFTER_HANDOFF_S
    while await first_match(page, SEL.challenge) is not None:
        if time.monotonic() > deadline:
            raise ChallengeRequired(f"challenge still shown after the hand-off: {challenge}")
        await asyncio.sleep(0.5)
    with contextlib.suppress(PlaywrightError):
        await page.wait_for_load_state("load", timeout=timeout_s * 1000)
    return response  # the recorder has the document the solved challenge led to


async def _settle(ctx: RunContext, page: Page, settle_s: float, max_scrolls: int) -> None:
    """Let late content arrive: wait for a quiet network, scroll to trigger lazy loading, wait again."""
    with contextlib.suppress(PlaywrightError):
        await page.wait_for_load_state("networkidle", timeout=settle_s * 1000)
    _check_cancelled(ctx)
    with contextlib.suppress(PlaywrightError):
        await page.evaluate(_SCROLL_JS, [max_scrolls, 250])
    with contextlib.suppress(PlaywrightError):
        await page.wait_for_load_state("networkidle", timeout=settle_s * 1000)


_SCROLL_JS = """async ([steps, pauseMs]) => {
  for (let i = 0; i < steps; i++) {
    const before = window.scrollY;
    window.scrollBy(0, window.innerHeight);
    await new Promise((r) => setTimeout(r, pauseMs));
    if (window.scrollY === before) break;
  }
  window.scrollTo(0, 0);
}"""


class _Recorder:
    """Collects request/response pairs from the page's `response` events (05 §2.5: the WARC comes
    from what the browser fetched). Bodies beyond `max_bytes` in total are left out and counted."""

    def __init__(self, page: Page, max_bytes: int) -> None:
        self.page = page
        self.max_bytes = max_bytes
        self.document: Response | None = None  # the main frame's latest (non-redirect) document
        self.total = 0
        self.exchanges: list[Exchange] = []
        self.unfinished = 0
        self._tasks: set[asyncio.Task[None]] = set()

    def on_response(self, response: Response) -> None:
        request = response.request
        with contextlib.suppress(PlaywrightError):
            if (
                request.is_navigation_request()
                and request.frame == self.page.main_frame
                and not 300 <= response.status < 400
            ):
                self.document = response
        task = asyncio.get_running_loop().create_task(self._record(response, utcnow()))
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    async def _record(self, response: Response, seen_at: datetime) -> None:
        request = response.request
        try:
            req_headers = [(h["name"], h["value"]) for h in await request.headers_array()]
            resp_headers = [(h["name"], h["value"]) for h in await response.headers_array()]
        except PlaywrightError:
            return  # the page or context went away
        body: bytes | None = None
        if not 300 <= response.status < 400:
            with contextlib.suppress(PlaywrightError):
                body = await response.body()
        if body is not None:
            if self.total + len(body) > self.max_bytes:
                body = None
            else:
                self.total += len(body)
        self.exchanges.append(
            Exchange(
                url=response.url,
                method=request.method,
                request_headers=req_headers,
                status=response.status,
                status_text=response.status_text,
                response_headers=resp_headers,
                body=body,
                seen_at=seen_at,
                post_data=request.post_data_buffer,
            )
        )

    async def finish(self) -> list[Exchange]:
        """Wait for bodies still arriving (up to BODY_WAIT_S), then stop. Streams that never end
        (long polls, media) are cut off and counted as unfinished."""
        pending = set(self._tasks)
        if pending:
            _, still = await asyncio.wait(pending, timeout=BODY_WAIT_S)
            for task in still:
                task.cancel()
            self.unfinished = len(still)
        return sorted(self.exchanges, key=lambda e: e.seen_at)


async def _headers_doc(requested_url: str, final_url: str, response: Response | None) -> dict[str, Any]:
    """headers.json: final URL, redirect chain, response headers and TLS summary (05 §2.5)."""
    if response is None:
        return {
            "requested_url": requested_url,
            "final_url": final_url,
            "status": None,
            "redirect_chain": [],
            "response_headers": [],
            "tls": None,
        }
    chain: list[dict[str, Any]] = []
    previous = response.request.redirected_from
    while previous is not None:
        hop = await previous.response()
        chain.append(
            {
                "url": previous.url,
                "status": hop.status if hop else None,
                "location": (await hop.header_value("location")) if hop else None,
            }
        )
        previous = previous.redirected_from
    chain.reverse()
    try:
        tls = tls_summary(await response.security_details())
    except PlaywrightError:
        tls = None
    return {
        "requested_url": requested_url,
        "final_url": final_url,
        "status": response.status,
        "status_text": response.status_text,
        "redirect_chain": chain,
        "response_headers": [[h["name"], h["value"]] for h in await response.headers_array()],
        "tls": tls,
    }


async def _browser_info(ctx: RunContext, page: Page) -> dict[str, Any]:
    user_agent: str | None = None
    with contextlib.suppress(PlaywrightError):
        user_agent = str(await page.evaluate("navigator.userAgent"))
    return {"version": ctx.browser.browser_version, "viewport": page.viewport_size, "user_agent": user_agent}


async def _archive_file(
    ctx: RunContext,
    cdp: CDPSession,
    exchanges: list[Exchange],
    final_url: str,
    browser: dict[str, Any],
) -> tuple[str, EvidenceRef, WarcStats | None]:
    """capture.warc.gz from the recorded exchanges, or capture.mhtml from CDP when that fails."""
    try:
        if not any(e.body is not None for e in exchanges):
            raise ValueError("no response bodies were recorded")
        path = ctx.scratch_dir / "capture.warc.gz"
        info = {
            "software": f"heimdall capture_page {CapturePage.meta.version}",
            "browser": browser.get("version") or "chromium",
            "format": "WARC File Format 1.1",
            "isPartOf": ctx.run_id,
        }
        stats = await asyncio.to_thread(write_warc, path, exchanges, info=info)
        ref = await ctx.capture(path, mime="application/warc", source_url=final_url, original_name=path.name)
        return path.name, ref, stats
    except (OSError, ValueError) as exc:
        ctx.log.warning("capture.warc_failed", error=str(exc)[:300], fallback="mhtml")
    try:
        snapshot = await cdp.send("Page.captureSnapshot", {"format": "mhtml"})
    except PlaywrightError as exc:
        raise SourceUnavailable(f"neither a WARC nor an MHTML snapshot could be made: {exc}") from exc
    data = str(snapshot.get("data", "")).encode()
    ref = await ctx.capture(
        data, mime="multipart/related", source_url=final_url, original_name="capture.mhtml"
    )
    return "capture.mhtml", ref, None


def _warc_doc(stats: WarcStats, recorder: _Recorder) -> dict[str, Any]:
    return {
        "records": stats.records,
        "responses": stats.responses,
        "bodies_left_out": stats.bodies_left_out,
        "unfinished": recorder.unfinished,
        "hosts": sorted(stats.hosts),
    }


# ---- archive services (EVD-004) ----


async def _save_page_now(ctx: RunContext, url: str) -> Snapshot:
    """Internet Archive Save Page Now: `GET /save/<url>`, then poll the job if SPN2 queued it."""
    base = str(ctx.config["spn_url"]).rstrip("/")
    try:
        resp = await ctx.http.get(f"{base}/save/{url}", timeout=90)
    except httpx.HTTPError as exc:
        raise SourceUnavailable(f"Save Page Now unreachable: {type(exc).__name__}") from exc
    _raise_for_status(resp, "Save Page Now")
    headers = {k.lower(): v for k, v in resp.headers.items()}
    found = parse_spn_submit(str(resp.url), headers, resp.text, base)
    if isinstance(found, Snapshot):
        return found
    if found is None:
        raise ParseError("Save Page Now answered without a snapshot or a job to follow")
    deadline = time.monotonic() + float(ctx.config["archive_timeout_s"])
    while time.monotonic() < deadline:
        _check_cancelled(ctx)
        await asyncio.sleep(SPN_POLL_S)
        try:
            status = await ctx.http.get(f"{base}/save/status/{found}", headers={"Accept": "application/json"})
        except httpx.HTTPError as exc:
            raise SourceUnavailable(f"Save Page Now status unreachable: {type(exc).__name__}") from exc
        _raise_for_status(status, "Save Page Now status")
        try:
            doc = status.json()
        except ValueError as exc:
            raise ParseError("Save Page Now status is not JSON") from exc
        result = parse_spn_status(doc if isinstance(doc, dict) else {}, base)
        if isinstance(result, Snapshot):
            return result
        if result is None:
            message = doc.get("message") if isinstance(doc, dict) else None
            raise SourceUnavailable(f"Save Page Now failed: {message or 'unknown error'}")
    raise Timeout("Save Page Now did not finish in time")


def _raise_for_status(resp: httpx.Response, what: str) -> None:
    if resp.status_code == 429:
        raise RateLimited(f"{what}: HTTP 429")
    if resp.status_code >= 400:
        raise SourceUnavailable(f"{what}: HTTP {resp.status_code}")


async def _archive_today(ctx: RunContext, url: str) -> Snapshot:
    """archive.today has no API: submit through the browser and wait for the snapshot page. A
    CAPTCHA is handed to the operator once."""
    base = str(ctx.config["archive_today_url"]).rstrip("/")
    page = ctx.browser.page
    await ctx.rate.acquire()
    await page.goto(f"{base}/submit/?anyway=1&url={quote(url, safe='')}", wait_until="domcontentloaded")
    deadline = time.monotonic() + float(ctx.config["archive_timeout_s"])
    handed_off = False
    settle_until = 0.0
    while not archive_today_snapshot(page.url, base):
        _check_cancelled(ctx)
        if time.monotonic() > deadline:
            raise Timeout(f"archive.today did not finish in time (last page {page.url})")
        challenge = await first_match(page, SEL.challenge)
        if challenge is not None and time.monotonic() >= settle_until:
            if handed_off:
                raise ChallengeRequired(
                    f"archive.today challenge still shown after the hand-off: {challenge}"
                )
            handed_off = True
            await ctx.needs_human("archive.today asks for a CAPTCHA. Solve it in the live view, then resume.")
            settle_until = time.monotonic() + SETTLE_AFTER_HANDOFF_S
            deadline = settle_until + float(ctx.config["archive_timeout_s"])
        await asyncio.sleep(1.0)
    archived_at: str | None = None
    with contextlib.suppress(PlaywrightError):
        archived_at = await page.locator(SEL.at("archive_today.snapshot_time")).first.get_attribute(
            "datetime", timeout=2000
        )
    return Snapshot(url=page.url, archived_at=archived_at)
