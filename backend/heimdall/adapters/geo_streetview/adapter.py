"""geo_streetview: look at street view at a chosen position and direction, in a web viewer on the
warm browser profiles (GEO-022, 13 §6).

The input is numbers only (a position, a camera, and optionally a walk), so no case media can leave.
The adapter builds the viewer address itself, waits for the panorama, hides the interface, takes a
screenshot and reads the panorama id, its own position and the capture date. Each view is one
evidence item. A walk steps along the road from the first panorama and sweeps the headings at each
stop; it never takes more steps than asked, nor more than `max_steps`, and the whole run never
loads more than `max_loads` viewer pages.

Sources are data: a section of selectors.yaml plus an address reader in parse.py. Google Maps
Street View is the one implemented.
"""

from __future__ import annotations

import asyncio
import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Literal

from playwright.async_api import Page
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.browser_kit import dismiss_consent, first_match, load_selectors, pause
from heimdall.adapters.geo_streetview.parse import (
    STATE_READERS,
    ViewState,
    bearing_deg,
    capture_date,
    destination,
    distance_m,
    fov_for_zoom,
    sweep_headings,
    turn_deg,
    view_url,
)
from heimdall.core.errors import ChallengeRequired, Timeout

SEL = load_selectors(__file__)
Source = Literal["google"]

VIEW_TIMEOUT_S = 45.0  # for the panorama to appear, per page
NO_PANORAMA_S = 5.0  # the address has to stay without a panorama this long to count as "no panorama"
DATE_WAIT_S = 3.0  # the date label is drawn a little after the picture
SETTLE_S = 8.0  # for the picture to stop changing (tiles sharpening) before the screenshot
SETTLE_POLL_S = 0.6
MAX_HANDOFFS = 2
HANDOFF_SETTLE_S = 10.0
POLL_S = 0.4
MOVED_M = 1.0  # a step that lands closer than this to the last stop didn't move
MAX_TURN_DEG = 100.0  # a sharper change of direction is a snap to a side road, not the road bending
JPEG_QUALITY = 90


class StreetViewInput(BaseModel):
    """Numbers and a closed choice only: nothing of the case can be put in a request (13 §6)."""

    source: Source = Field(default="google", title="Viewer")
    lat: float = Field(ge=-90, le=90, title="Latitude")
    lon: float = Field(ge=-180, le=180, title="Longitude")
    heading: float = Field(default=0, ge=0, le=360, title="Heading", description="Compass degrees, 0 = north")
    pitch: float = Field(default=0, ge=-90, le=90, title="Pitch", description="Degrees up (+) or down (-)")
    zoom: float = Field(default=1, ge=1, le=8, title="Zoom", description="1 = a 90° wide view")
    steps: int = Field(default=0, ge=0, le=20, title="Walk: steps", description="0 = one stop, no walk")
    step_m: float = Field(default=15, ge=5, le=100, title="Walk: metres per step")
    bearing: float | None = Field(
        default=None, ge=0, le=360, title="Walk: direction", description="Defaults to the heading"
    )
    sweep: int = Field(default=1, ge=1, le=8, title="Headings per stop", description="Spread around 360°")


class Camera(BaseModel):
    lat: float
    lon: float
    heading: float
    pitch: float


class StreetView(BaseModel):
    """One look. `found` False: the viewer has no panorama near the requested position (no evidence)."""

    source: str
    found: bool
    stop: int  # 0 = the start, then one per step of the walk
    requested: Camera
    zoom: float
    actual: Camera | None = None  # the panorama's own position, and the camera the viewer reports
    fov: float | None = None
    offset_m: float | None = None  # from the requested position to the panorama's
    pano_id: str | None = None
    capture_date: str | None = None  # YYYY-MM, as the viewer shows it
    contributed: bool = False  # a visitor's photo sphere: position and date are the uploader's
    url: str | None = None
    evidence_sha256: str | None = None


@dataclass
class _Budget:
    """Viewer pages this run may still load."""

    left: int

    def take(self) -> bool:
        if self.left <= 0:
            return False
        self.left -= 1
        return True


class GeoStreetView(Adapter):
    meta = load_meta(__file__)
    Input = StreetViewInput
    Result = StreetView

    async def run(self, ctx: RunContext, inp: StreetViewInput) -> RunSummary:
        src: dict[str, Any] = SEL.at(f"sources.{inp.source}")
        steps = min(inp.steps, int(ctx.config["max_steps"]))
        budget = _Budget(int(ctx.config["max_loads"]))
        headings = sweep_headings(inp.heading, inp.sweep)
        fov = fov_for_zoom(inp.zoom)
        total = (steps + 1) * len(headings)
        views: list[StreetView] = []
        seen: set[str] = set()

        async def look(stop: int, lat: float, lon: float, heading: float, pano_id: str | None) -> StreetView:
            await ctx.progress(min(95.0, 100 * len(views) / total), f"Stop {stop}: looking {heading:.0f}°")
            view = await _look(
                ctx, src, inp, stop=stop, lat=lat, lon=lon, heading=heading, fov=fov, pano_id=pano_id
            )
            views.append(view)
            await ctx.result(view)
            return view

        async def stop_at(stop: int, lat: float, lon: float) -> tuple[StreetView, bool] | None:
            """Every heading at one stop: the first view finds the panorama, the rest stay on it.
            Returns that first view and whether its panorama is new to this run (only then are the
            other headings looked at). None when the budget ran out before the first view."""
            if not budget.take():
                return None
            first = await look(stop, lat, lon, headings[0], None)
            if not (first.found and first.actual and first.pano_id) or first.pano_id in seen:
                return first, False
            seen.add(first.pano_id)
            for heading in headings[1:]:
                if ctx.cancelled.is_set() or not budget.take():
                    break
                await look(stop, first.actual.lat, first.actual.lon, heading, first.pano_id)
            return first, True

        note = ""
        start = await stop_at(0, inp.lat, inp.lon)
        here = start[0] if start else None
        bearing = inp.heading if inp.bearing is None else inp.bearing
        for stop in range(1, steps + 1):
            if here is None or here.actual is None:
                note = "no panorama to walk from"
                break
            if ctx.cancelled.is_set():
                break
            origin = here.actual
            landed: tuple[StreetView, bool] | None = None
            for stride in (inp.step_m, 2 * inp.step_m):  # one longer try when a step lands nowhere new
                landed = await stop_at(stop, *destination(origin.lat, origin.lon, bearing, stride))
                if landed is None or landed[1]:
                    break
            if landed is None:
                note = f"stopped at the limit of {ctx.config['max_loads']} views"
                break
            there, fresh = landed
            if not fresh or there.actual is None or not _moved(origin, there.actual):
                note = f"the road ended after {stop - 1} steps"
                break
            way = bearing_deg(origin.lat, origin.lon, there.actual.lat, there.actual.lon)
            if turn_deg(way, bearing) <= MAX_TURN_DEG:
                bearing = way  # follow the road as it bends
            here = there

        shown = sum(1 for v in views if v.found)
        stops = len({v.pano_id for v in views if v.found})
        message = f"{shown} views at {stops} stops" if shown else "no panorama here"
        if shown and len(views) > shown:
            message += f", {len(views) - shown} looks found none"
        if note:
            message += f"; {note}"
        await ctx.progress(100, message)
        return RunSummary(message=message, results=len(views), evidence=shown)


def _moved(a: Camera, b: Camera) -> bool:
    return distance_m(a.lat, a.lon, b.lat, b.lon) >= MOVED_M


async def _look(
    ctx: RunContext,
    src: dict[str, Any],
    inp: StreetViewInput,
    *,
    stop: int,
    lat: float,
    lon: float,
    heading: float,
    fov: float,
    pano_id: str | None,
) -> StreetView:
    """Open one view and capture it. One page load, one rate-limit token."""
    page = ctx.browser.page
    requested = Camera(lat=lat, lon=lon, heading=heading, pitch=inp.pitch)

    def address(template: str, pano: str | None) -> str:
        return view_url(template, lat=lat, lon=lon, heading=heading, pitch=inp.pitch, fov=fov, pano_id=pano)

    try:
        url = address(src["pano_url"], pano_id) if pano_id else address(src["url"], None)
    except ValueError:  # an id that isn't a plain token: ask by position instead
        url = address(src["url"], None)
    await ctx.rate.acquire()
    await pause(0.3, 1.2)
    await page.goto(url, wait_until="domcontentloaded")
    read = STATE_READERS[inp.source]
    state = await _wait_for_view(ctx, page, src, read)
    if state is None or state.lat is None or state.lon is None:
        ctx.log.info("streetview.no_panorama", source=inp.source, stop=stop)
        return StreetView(source=inp.source, found=False, stop=stop, requested=requested, zoom=inp.zoom)

    at = (state.lat, state.lon)
    date = await _capture_date(page, src)
    latest = read(page.url)  # the address may have been refined while the date was read
    if latest.kind == "pano" and latest.lat is not None and latest.lon is not None:
        state, at = latest, (latest.lat, latest.lon)
    actual = Camera(
        lat=at[0],
        lon=at[1],
        heading=heading if state.heading is None else state.heading,
        pitch=inp.pitch if state.pitch is None else state.pitch,
    )
    shown_url = page.url
    image = await _settled_screenshot(page, src)
    view = StreetView(
        source=inp.source,
        found=True,
        stop=stop,
        requested=requested,
        zoom=inp.zoom,
        actual=actual,
        fov=state.fov,
        offset_m=round(distance_m(lat, lon, actual.lat, actual.lon), 1),
        pano_id=state.pano_id,
        capture_date=date,
        contributed=state.contributed,
        url=shown_url,
    )
    ref = await ctx.capture(
        image,
        mime="image/jpeg",
        source_url=shown_url,
        original_name=f"streetview_{inp.source}_{stop:02d}_{heading:03.0f}.jpg",
        transform={
            "op": "streetview",
            "source": inp.source,
            "pano_id": view.pano_id,
            "capture_date": date,
            "contributed": state.contributed,
            "requested": {**requested.model_dump(), "zoom": inp.zoom},
            "actual": {**actual.model_dump(), "fov": state.fov},
            "offset_m": view.offset_m,
            "browser": ctx.browser.browser_version,
        },
    )
    view.evidence_sha256 = ref.sha256
    return view


async def _wait_for_view(
    ctx: RunContext, page: Page, src: dict[str, Any], read: Callable[[str], ViewState]
) -> ViewState | None:
    """Until the viewer shows a panorama (its state) or settles on having none (None).

    Consent screens are dismissed; a challenge or sign-in wall pauses the run for the operator, as
    `browser_kit.wait_for_ready` does for the search engines. The viewer counts as having no panorama
    when it says so, or when its address stays without a panorama for NO_PANORAMA_S.
    """
    handoffs = 0
    deadline = time.monotonic() + VIEW_TIMEOUT_S
    settle_until = 0.0
    none_since: float | None = None
    while True:
        if ctx.cancelled.is_set():
            raise asyncio.CancelledError
        state = read(page.url)
        if (
            state.kind == "pano"
            and await page.locator(src["picture"]).first.is_visible()
            and await page.locator(src["loaded"]).first.is_visible()
        ):
            return state
        if await dismiss_consent(page, src["consent"]):
            ctx.log.info("browser.consent_dismissed", url=page.url)
            await pause()
            continue
        challenge = await first_match(page, src["challenge"])
        now = time.monotonic()
        if challenge is not None and now < settle_until:
            await asyncio.sleep(POLL_S)
            continue
        if challenge is not None:
            if handoffs >= MAX_HANDOFFS:
                raise ChallengeRequired(f"challenge still shown after {handoffs} hand-offs: {challenge}")
            handoffs += 1
            ctx.log.info("browser.challenge", url=page.url, selector=challenge)
            await ctx.needs_human(f"Challenge on {page.url}. Solve it in the live view, then resume.")
            settle_until = time.monotonic() + HANDOFF_SETTLE_S
            deadline = settle_until + VIEW_TIMEOUT_S
            none_since = None
            continue
        if await first_match(page, src["no_panorama"]) is not None:
            return None
        if state.kind == "none":
            none_since = none_since or now
            if now - none_since >= NO_PANORAMA_S:
                return None
        else:
            none_since = None
        if now > deadline:
            raise Timeout(f"no panorama and no answer within {VIEW_TIMEOUT_S:g}s")
        await asyncio.sleep(POLL_S)


async def _capture_date(page: Page, src: dict[str, Any]) -> str | None:
    """The capture date the viewer shows, read before the interface is hidden. None when it shows none."""
    deadline = time.monotonic() + DATE_WAIT_S
    while True:
        for selector in src["capture_date"]:
            for text in await page.locator(selector).all_inner_texts():
                found = capture_date(text)
                if found:
                    return found
        found = capture_date(await page.locator("body").inner_text(), labelled_only=True)
        if found or time.monotonic() > deadline:
            return found
        await asyncio.sleep(POLL_S)


# Hide every element that is neither the picture, nor around it, nor inside it. The picture is the
# largest visible match of the selector. Returns False when there is no picture to keep.
_KEEP_ONLY_PICTURE = """([picture, extra]) => {
  let best = null, area = 0;
  for (const el of document.querySelectorAll(picture)) {
    const r = el.getBoundingClientRect();
    if (r.width * r.height > area) { best = el; area = r.width * r.height; }
  }
  if (!best) return false;
  const hide = (el) => el.style.setProperty('visibility', 'hidden', 'important');
  for (const el of document.body.querySelectorAll('*')) {
    if (el === best || el.contains(best) || best.contains(el)) {
      el.style.setProperty('visibility', 'visible', 'important');
    } else if (!['SCRIPT', 'STYLE', 'LINK', 'TEMPLATE'].includes(el.tagName)) hide(el);
  }
  for (const selector of extra) document.querySelectorAll(selector).forEach(hide);
  return true;
}"""


async def _hide_interface(page: Page, src: dict[str, Any]) -> None:
    """Leave only the picture visible (and hide what `hide` names besides). Called before every
    screenshot, so interface that appears late is hidden too. Gone with the next page load."""
    await page.evaluate(_KEEP_ONLY_PICTURE, [src["picture"], src["hide"]])


async def _settled_screenshot(page: Page, src: dict[str, Any]) -> bytes:
    """A screenshot of the picture alone, once two in a row are the same (the picture has stopped
    sharpening), or the last one after SETTLE_S."""

    async def shoot() -> bytes:
        await _hide_interface(page, src)
        return await page.screenshot(type="jpeg", quality=JPEG_QUALITY)

    deadline = time.monotonic() + SETTLE_S
    shot = await shoot()
    while time.monotonic() < deadline:
        await asyncio.sleep(SETTLE_POLL_S)
        again = await shoot()
        if again == shot:
            return again
        shot = again
    return shot
