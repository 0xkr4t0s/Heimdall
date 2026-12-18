"""geo_streetview tests (04 §8, 08 §2, GEO-022): pure address and geometry helpers, offline contract
tests with a stand-in viewer answering the viewer's URLs, and a live canary (marked `live`, never
in CI)."""

from __future__ import annotations

import io
import json
import re
from collections.abc import Callable
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlsplit

import pytest
from PIL import Image
from playwright.async_api import Route
from pydantic import ValidationError

from heimdall.adapters.geo_streetview import ADAPTER, adapter
from heimdall.adapters.geo_streetview.adapter import SEL, StreetView, StreetViewInput
from heimdall.adapters.geo_streetview.parse import (
    bearing_deg,
    capture_date,
    destination,
    distance_m,
    fov_for_zoom,
    google_state,
    sweep_headings,
    turn_deg,
    view_url,
)
from heimdall.adapters.testing import FakeContext, fixture_browser, live_browser
from heimdall.core.errors import ChallengeRequired

FIXTURES = Path(__file__).parent / "fixtures"
VIEWER = (FIXTURES / "2026-12-18_viewer.html").read_text()
CONSENT = (FIXTURES / "2026-12-18_consent.html").read_text()
GOOGLE = SEL.at("sources.google")
START = (48.8580, 2.2940)

# ---- parse.py ----

# Addresses the live viewer settled on, 2026-12-18 (a boat panorama on the Seine; mid-Atlantic).
PANO_URL = (
    "https://www.google.com/maps/@48.8583946,2.3400275,33a,53.1y,200h,100t/data=!3m7!1e1!3m5"
    "!1s9lllHbMj-DP8Np1lJIEKiA!2e0!6shttps:%2F%2Fstreetviewpixels-pa.clients6.google.com%2Fv1%2Fthumbnail"
    "%3Fcb_client%3Dmaps_sv.tactile%26w%3D900%26h%3D600%26pitch%3D-10%26panoid%3D9lllHbMj-DP8Np1lJIEKiA"
    "%26yaw%3D200!7i13312!8i6656?hl=en&entry=ttu"
)
SPHERE_URL = (
    "https://www.google.com/maps/@48.85755,2.29535,0a,90y,315h,90t/data=!3m7!1e1!3m5"
    "!1sCIHM0ogKEICAgIC419qrhgE!2e10!6shttps:%2F%2Flh3.googleusercontent.com%2Fgpms-cs-s%2Fx"
)
NO_PANO_URL = (
    "https://www.google.com/maps/@47.5,-35,0a,90y,90h,90t/data=!3m3!1e1!3m1!6shttps:%2F%2F"
    "streetviewpixels-pa.clients6.google.com%2Fv1%2Fthumbnail%3Fpitch%3D0%26panoid%26yaw%3D90?hl=en&entry=ttu"
)


def test_geo022_reads_panorama_id_position_and_camera_from_the_address() -> None:
    state = google_state(PANO_URL)
    assert state.kind == "pano" and state.pano_id == "9lllHbMj-DP8Np1lJIEKiA" and not state.contributed
    assert (state.lat, state.lon) == (48.8583946, 2.3400275)
    assert (state.heading, state.pitch, state.fov) == (200, 10, 53.1)
    sphere = google_state(SPHERE_URL)  # a visitor's photo sphere
    assert sphere.kind == "pano" and sphere.pano_id == "CIHM0ogKEICAgIC419qrhgE" and sphere.contributed
    # A place page in front of the camera part, and a level, north-facing view without h and t.
    place = google_state(
        "https://www.google.com/maps/place/X/@-33.1,151.2,3a,90y/data=!3m4!1e1!3m2!1sabcdefgh_-12!2e0"
    )
    assert (place.kind, place.lat, place.heading, place.pitch) == ("pano", -33.1, 0.0, 0.0)


def test_the_plain_map_and_unsettled_addresses_are_not_panoramas() -> None:
    assert google_state(NO_PANO_URL).kind == "none"  # street view without a panorama id
    assert google_state("https://www.google.com/maps/@48.85,2.29,17z?entry=ttu").kind == "none"
    assert google_state("https://www.google.com/maps/@48.85,2.29,1500m/data=!3m1!1e3").kind == "none"
    assert (
        google_state("https://www.google.com/maps/@?api=1&map_action=pano&viewpoint=48.85,2.29").kind
        == "other"
    )
    assert google_state("https://consent.google.com/m?continue=x").kind == "other"


def test_addresses_are_built_from_numbers() -> None:
    url = view_url(GOOGLE["url"], lat=48.858, lon=2.294, heading=271.456, pitch=-10, fov=53.13)
    query = parse_qs(urlsplit(url).query)
    assert query == {
        "api": ["1"],
        "map_action": ["pano"],
        "viewpoint": ["48.8580000,2.2940000"],
        "heading": ["271.46"],
        "pitch": ["-10.00"],
        "fov": ["53.1"],
        "hl": ["en"],
    }
    pinned = view_url(
        GOOGLE["pano_url"], lat=1, lon=2, heading=3, pitch=4, fov=90, pano_id="AbCdEfGhIjKlMnOpQrStUv"
    )
    assert parse_qs(urlsplit(pinned).query)["pano"] == ["AbCdEfGhIjKlMnOpQrStUv"]
    with pytest.raises(ValueError, match="panorama id"):
        view_url(GOOGLE["pano_url"], lat=1, lon=2, heading=3, pitch=4, fov=90, pano_id="x&q=secret words")


def test_capture_dates() -> None:
    assert capture_date("Image capture: Jul 2014 © 2026 Google Global Terms") == "2014-07"  # the live footer
    assert capture_date("Seine\nGoogle Street View\nJul 2014") == "2014-07"  # the live title card
    assert capture_date("Street View - Sept. 2022") == "2022-09"
    assert capture_date("Paris\nNov 2023\nSee more dates") == "2023-11"
    assert capture_date("Paris\nNov 2023", labelled_only=True) is None
    assert capture_date("© 2026 Google") is None and capture_date(None) is None


def test_zoom_sweep_and_walk_geometry() -> None:
    assert fov_for_zoom(1) == pytest.approx(90) and fov_for_zoom(2) == pytest.approx(53.13, abs=0.01)
    assert fov_for_zoom(8) == pytest.approx(14.25, abs=0.01)
    assert sweep_headings(350, 4) == [350, 80, 170, 260] and sweep_headings(10, 1) == [10]
    lat, lon = destination(*START, 90, 100)
    assert distance_m(*START, lat, lon) == pytest.approx(100, abs=0.01)
    assert bearing_deg(*START, lat, lon) == pytest.approx(90, abs=0.01)
    assert turn_deg(350, 10) == 20 and turn_deg(90, 270) == 180


def test_inputs_are_numbers_and_a_closed_choice_only() -> None:
    """GEO-022: nothing of the case can be put in a request, because no input field takes text."""
    for name, prop in StreetViewInput.model_json_schema()["properties"].items():
        kinds = {option.get("type") for option in prop.get("anyOf", [prop])}
        if name == "source":
            assert prop.get("enum", [prop.get("const")]) == ["google"]
        else:
            assert kinds <= {"number", "integer", "null"}, name
    with pytest.raises(ValidationError):
        StreetViewInput(lat=91, lon=0)
    with pytest.raises(ValidationError):
        StreetViewInput(lat=0, lon=0, steps=21)
    with pytest.raises(ValidationError):
        StreetViewInput.model_validate({"lat": 0, "lon": 0, "source": "https://example.org/"})


# ---- contract: the adapter against the stand-in viewer (offline) ----


class Road:
    """Panoramas every `gap_m` metres along a straight road from START, heading `bearing`. A request
    gets the nearest panorama within `reach_m`, as viewers snap to the road; `pano=` pins one."""

    def __init__(
        self, count: int = 40, *, gap_m: float = 10, bearing: float = 90, reach_m: float = 30
    ) -> None:
        self.panos = [
            {"n": n, "id": f"FixturePano{n:011d}", "date": "May 2019", **self._at(n * gap_m, bearing)}
            for n in range(count)
        ]
        self.reach_m = reach_m
        self.requests: list[str] = []
        self.before: Callable[[Route], Any] | None = (
            None  # answers instead of the viewer when it returns True
        )

    @staticmethod
    def _at(metres: float, bearing: float) -> dict[str, float]:
        lat, lon = destination(*START, bearing, metres)
        return {"lat": lat, "lon": lon}

    def nearest(self, lat: float, lon: float) -> dict[str, Any] | None:
        best = min(self.panos, key=lambda p: distance_m(lat, lon, p["lat"], p["lon"]), default=None)
        if best is None or distance_m(lat, lon, best["lat"], best["lon"]) > self.reach_m:
            return None
        return best

    async def handle(self, route: Route) -> None:
        url = route.request.url
        self.requests.append(url)
        if self.before is not None and await self.before(route):
            return
        query = {k: v[0] for k, v in parse_qs(urlsplit(url).query).items()}
        lat, lon = (float(v) for v in query["viewpoint"].split(","))
        pano = next((p for p in self.panos if p["id"] == query.get("pano")), None) or self.nearest(lat, lon)
        view = {
            "lat": lat,
            "lon": lon,
            "heading": float(query["heading"]),
            "pitch": float(query["pitch"]),
            "fov": float(query["fov"]),
            "pano": pano,
        }
        body = VIEWER.replace("/*VIEW*/null", json.dumps(view))
        await route.fulfill(status=200, content_type="text/html", body=body)


@pytest.fixture(autouse=True)
def quick(monkeypatch: pytest.MonkeyPatch) -> None:
    async def no_pause(*_a: float) -> None:
        return None

    monkeypatch.setattr(adapter, "pause", no_pause)
    monkeypatch.setattr(adapter, "NO_PANORAMA_S", 1.0)
    monkeypatch.setattr(adapter, "DATE_WAIT_S", 1.0)


async def run(road: Road, inp: StreetViewInput, **kw: Any) -> tuple[FakeContext, Any]:
    async with fixture_browser() as browser:
        await browser.page.route("https://www.google.com/**", road.handle)
        ctx = FakeContext(ADAPTER, browser=browser, **kw)
        on_handoff = kw.get("on_handoff")
        if on_handoff is not None:
            ctx._on_handoff = lambda reason: on_handoff(reason, browser.page)  # pyright: ignore[reportPrivateUsage]
        summary = await ADAPTER.run(ctx, inp)
    return ctx, summary


def views(ctx: FakeContext) -> list[StreetView]:
    assert all(isinstance(r, StreetView) for r in ctx.results)
    return ctx.results  # type: ignore[return-value]


async def test_geo022_a_view_is_one_evidence_item_with_what_was_asked_and_what_was_shown() -> None:
    road = Road()
    lat, lon = destination(*START, 0, 8)  # 8 m off the road: the viewer snaps to the panorama
    ctx, summary = await run(road, StreetViewInput(lat=lat, lon=lon, heading=120, pitch=-5, zoom=2))
    (view,) = views(ctx)
    (shot,) = ctx.captures
    assert summary.results == 1 and summary.evidence == 1 and ctx.tokens == 1
    assert view.found and view.pano_id == "FixturePano00000000000" and view.capture_date == "2019-05"
    assert view.requested.lat == lat and view.requested.heading == 120 and view.zoom == 2
    assert not view.contributed
    assert view.actual is not None and view.actual.lat == pytest.approx(START[0], abs=1e-6)
    assert (view.actual.heading, view.actual.pitch) == (120, -5)
    assert view.offset_m == pytest.approx(8, abs=0.2) and view.fov == pytest.approx(53.1)
    assert view.evidence_sha256 == shot["sha256"] and shot["mime"] == "image/jpeg"
    assert shot["source_url"] == view.url and "!1sFixturePano00000000000" in shot["source_url"]
    record = shot["transform"]
    assert record["op"] == "streetview" and record["source"] == "google"
    assert record["pano_id"] == view.pano_id and record["capture_date"] == "2019-05"
    assert record["requested"] == {"lat": lat, "lon": lon, "heading": 120, "pitch": -5, "zoom": 2}
    assert record["actual"]["lat"] == view.actual.lat and record["actual"]["heading"] == 120
    assert record["browser"].startswith("chromium ")


async def test_the_interface_is_hidden_in_the_screenshot() -> None:
    ctx, _ = await run(Road(), StreetViewInput(lat=START[0], lon=START[1]))
    image = Image.open(io.BytesIO(ctx.blobs[ctx.captures[0]["sha256"]])).convert("RGB")
    magenta = [
        (x, y)
        for x in range(0, image.width, 8)
        for y in range(0, image.height, 8)
        if (lambda r, g, b: r > 200 and g < 80 and b > 200)(*image.getpixel((x, y)))  # type: ignore[misc]
    ]
    assert magenta == []  # the fixture's interface boxes are magenta


async def test_geo022_a_walk_follows_the_road_and_sweeps_at_each_stop() -> None:
    road = Road()
    ctx, summary = await run(
        road, StreetViewInput(lat=START[0], lon=START[1], heading=80, steps=3, step_m=20, sweep=2)
    )
    got = views(ctx)
    assert [(v.stop, v.requested.heading) for v in got] == [(s, h) for s in range(4) for h in (80, 260)]
    assert [v.pano_id for v in got[::2]] == [f"FixturePano{n:011d}" for n in (0, 2, 4, 6)]  # 20 m apart
    assert all(a.pano_id == b.pano_id for a, b in zip(got[::2], got[1::2], strict=True))  # sweeps stay put
    assert len(ctx.captures) == 8 and len({c["sha256"] for c in ctx.captures}) == 8
    assert ctx.tokens == 8 and len(road.requests) == 8  # one rate-limit token per page loaded
    assert summary.message == "8 views at 4 stops" and summary.evidence == 8


async def test_a_walk_never_passes_its_step_cap() -> None:
    road = Road()
    inp = StreetViewInput(lat=START[0], lon=START[1], heading=90, steps=20, step_m=10)
    ctx, _ = await run(road, inp, config={"max_steps": 2, "max_loads": 40})
    assert [v.stop for v in views(ctx)] == [0, 1, 2]  # the adapter's cap wins over the input

    road = Road()
    ctx, summary = await run(
        road, inp.model_copy(update={"sweep": 4}), config={"max_steps": 12, "max_loads": 6}
    )
    assert len(road.requests) == 6 and ctx.tokens == 6  # the run's page budget holds too
    assert "limit of 6 views" in summary.message


async def test_a_walk_stops_where_the_road_ends() -> None:
    road = Road(count=3)  # 20 m of road
    ctx, summary = await run(
        road, StreetViewInput(lat=START[0], lon=START[1], heading=90, steps=10, step_m=10)
    )
    got = views(ctx)
    assert [v.pano_id for v in got if v.stop <= 2][:3] == [f"FixturePano{n:011d}" for n in range(3)]
    assert max(v.stop for v in got) == 3 and len(road.requests) == 5  # two tries past the end, then stop
    assert "the road ended after 2 steps" in summary.message
    assert len({c["sha256"] for c in ctx.captures}) == 3  # looking at the last place again adds nothing new


async def test_geo022_a_spot_without_a_panorama_is_a_result_without_evidence() -> None:
    road = Road()
    lat, lon = destination(*START, 0, 500)
    ctx, summary = await run(road, StreetViewInput(lat=lat, lon=lon, steps=3, sweep=4))
    (view,) = views(ctx)
    assert not view.found and view.pano_id is None and view.evidence_sha256 is None
    assert ctx.captures == [] and summary.evidence == 0 and ctx.tokens == 1  # no walk, no sweep
    assert summary.message == "no panorama here; no panorama to walk from"


async def test_geo022_a_consent_page_is_dismissed_and_the_view_goes_on() -> None:
    road = Road()

    async def consent(route: Route) -> bool:
        if "CONSENT=" in (await route.request.header_value("cookie") or ""):
            return False
        await route.fulfill(status=200, content_type="text/html", body=CONSENT)
        return True

    road.before = consent
    ctx, summary = await run(road, StreetViewInput(lat=START[0], lon=START[1]))
    assert summary.evidence == 1 and views(ctx)[0].found and ctx.handoffs == []
    assert any(event == "browser.consent_dismissed" for _, event, _ in ctx.log.lines)


CHALLENGE = (
    "<!doctype html><title>Sorry</title>"
    "<form id='captcha-form'>Our systems have detected unusual traffic</form>"
)


async def test_ui003_a_challenge_is_handed_to_the_operator() -> None:
    road = Road()
    solved = False

    async def challenge(route: Route) -> bool:
        if solved:
            return False
        await route.fulfill(status=200, content_type="text/html", body=CHALLENGE)
        return True

    async def operator(_reason: str, page: Any) -> None:
        nonlocal solved
        solved = True
        await page.reload()

    road.before = challenge
    ctx, summary = await run(road, StreetViewInput(lat=START[0], lon=START[1]), on_handoff=operator)
    assert len(ctx.handoffs) == 1 and "Challenge on" in ctx.handoffs[0]
    assert summary.evidence == 1 and views(ctx)[0].found


async def test_a_challenge_that_stays_fails_the_run(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(adapter, "HANDOFF_SETTLE_S", 0.2)
    road = Road()

    async def challenge(route: Route) -> bool:
        await route.fulfill(status=200, content_type="text/html", body=CHALLENGE)
        return True

    async def operator(_reason: str, _page: Any) -> None:
        return None

    road.before = challenge
    with pytest.raises(ChallengeRequired):
        await run(road, StreetViewInput(lat=START[0], lon=START[1]), on_handoff=operator)


NUMBERS_ONLY = re.compile(
    r"^https://www\.google\.com/maps/@\?api=1&map_action=pano(&pano=FixturePano\d{11})?"
    r"&viewpoint=-?\d+\.\d+,-?\d+\.\d+&heading=\d+\.\d+&pitch=-?\d+\.\d+&fov=\d+\.\d+&hl=en$"
)


async def test_geo022_every_request_carries_numbers_only() -> None:
    road = Road()
    await run(
        road, StreetViewInput(lat=START[0], lon=START[1], heading=45, pitch=10, zoom=3, steps=1, sweep=3)
    )
    assert len(road.requests) == 6
    assert all(NUMBERS_ONLY.match(url) for url in road.requests), road.requests


# ---- live canary (08 §5): run by hand or nightly, never in CI ----


@pytest.mark.live
async def test_canary_a_view_and_a_short_walk_on_a_paris_side_street(tmp_path: Path) -> None:
    """Rue de l'Amiral Roussin: a panorama within 50 m with an id and a capture date, and a one-step
    walk that reaches a second panorama. The screenshots (or one of where the run stopped) are kept
    in tmp_path for the broken-adapter runbook (10 §5): check there that the interface is hidden."""
    async with live_browser(tmp_path / "profile") as browser:
        ctx = FakeContext(ADAPTER, browser=browser)
        try:
            await ADAPTER.run(ctx, StreetViewInput(lat=48.84236, lon=2.30060, heading=315, steps=1))
        except Exception:
            await browser.page.screenshot(path=str(tmp_path / "stopped.png"), full_page=True)
            raise
    for n, captured in enumerate(ctx.captures):
        (tmp_path / f"view{n}.jpg").write_bytes(ctx.blobs[captured["sha256"]])
    got = views(ctx)
    assert got and got[0].found, f"no panorama; see {tmp_path}"
    first = got[0]
    assert first.pano_id and first.offset_m is not None and first.offset_m < 50
    assert first.actual is not None and first.actual.heading == pytest.approx(315, abs=1)
    assert first.capture_date and re.fullmatch(r"(19|20)\d\d-(0[1-9]|1[0-2])", first.capture_date), tmp_path
    assert len({v.pano_id for v in got if v.found}) == 2, f"the walk did not move; see {tmp_path}"
