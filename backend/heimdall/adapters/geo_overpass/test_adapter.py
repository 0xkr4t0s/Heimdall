"""geo_overpass (MG.5a, GEO-015): OSM features for a near_feature constraint, from Overpass."""

from __future__ import annotations

import asyncio
import json
from collections.abc import Callable
from pathlib import Path
from urllib.parse import parse_qs

import httpx
import pytest
from pydantic import ValidationError

from heimdall.adapters.geo_overpass import ADAPTER
from heimdall.adapters.geo_overpass.adapter import OverpassInput
from heimdall.adapters.geo_overpass.parse import OverpassHit, parse_answer
from heimdall.adapters.geo_overpass.query import bbox_ring, build_query, ring_area_km2
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput, ParseError, RateLimited, SourceUnavailable
from heimdall.geoint.types import NearFeatureValue

FIXTURES = Path(__file__).with_name("fixtures")
ENDPOINT = "https://overpass-api.de/api/interpreter"
BBOX = [19.80, 49.95, 20.10, 50.12]  # ~400 km²

CHURCH_RIVER_RAIL = {
    "kind": "near_feature",
    "value": {
        "tags": {"religion": "christian", "amenity": "place_of_worship"},
        "distance_m": 300,
        "co_occurs": [
            {"tags": {"waterway": "river"}, "distance_m": 200},
            {"tags": {"railway": "rail"}, "distance_m": 150},
        ],
    },
}


def fixture(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


def feature(value: dict[str, object] | None = None) -> NearFeatureValue:
    return NearFeatureValue.model_validate(value or CHURCH_RIVER_RAIL["value"])


def ctx_with(
    answer: httpx.Response | Callable[[httpx.Request], httpx.Response],
    seen: list[httpx.Request] | None = None,
    **kw: object,
) -> FakeContext:
    def handler(request: httpx.Request) -> httpx.Response:
        if seen is not None:
            seen.append(request)
        return answer(request) if callable(answer) else answer

    return FakeContext(ADAPTER, http=httpx.AsyncClient(transport=httpx.MockTransport(handler)), **kw)  # pyright: ignore[reportArgumentType]


def ok(name: str) -> httpx.Response:
    return httpx.Response(200, content=fixture(name), headers={"Content-Type": "application/json"})


def sent_query(request: httpx.Request) -> str:
    return parse_qs(request.content.decode())["data"][0]


# ---------- query ----------


def test_golden_query_for_three_features() -> None:
    ql = build_query(feature(), bbox=BBOX, max_results=500, timeout_s=90, maxsize_bytes=268435456)
    assert ql == fixture("golden_three_features.overpassql").decode()


def test_polygon_query_filters_every_set_and_puts_latitude_first() -> None:
    ring = [[19.9, 50.0], [20.0, 50.0], [20.0, 50.1], [19.9, 50.0]]
    ql = build_query(
        feature({"tags": {"natural": "peak", "name": None}}),
        ring=ring,
        max_results=10,
        timeout_s=30,
        maxsize_bytes=1000,
    )
    poly = '(poly:"50.000000 19.900000 50.000000 20.000000 50.100000 20.000000 50.000000 19.900000")'
    assert ql == (
        "[out:json][timeout:30][maxsize:1000];\n"
        f'nwr["name"]["natural"="peak"]{poly}->.f0;\n'
        ".f0 out tags center 11;\n"
    )


def test_tags_are_escaped_and_control_characters_refused() -> None:
    ql = build_query(
        feature({"tags": {"name": 'St. "Mary\\s"'}}), bbox=BBOX, max_results=1, timeout_s=1, maxsize_bytes=1
    )
    assert r'nwr["name"="St. \"Mary\\s\""]->.f0;' in ql
    for bad in ({"name": "a\nb"}, {"name": ""}, {"x" * 256: None}):
        with pytest.raises(InvalidInput):
            build_query(feature({"tags": bad}), bbox=BBOX, max_results=1, timeout_s=1, maxsize_bytes=1)


def test_area_on_the_sphere() -> None:
    # One degree square at the equator is ~12,364 km²; at 60° N it is about half.
    assert ring_area_km2(bbox_ring([0, 0, 1, 1])) == pytest.approx(12364, rel=0.002)
    assert ring_area_km2(bbox_ring([10, 60, 11, 61])) == pytest.approx(6128, rel=0.01)
    assert ring_area_km2(list(reversed(bbox_ring([0, 0, 1, 1])))) == pytest.approx(12364, rel=0.002)


def test_input_needs_exactly_one_area() -> None:
    with pytest.raises(ValidationError):
        OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL})
    with pytest.raises(ValidationError):
        OverpassInput.model_validate(
            {
                "constraint": CHURCH_RIVER_RAIL,
                "bbox": BBOX,
                "polygon": {"type": "Polygon", "coordinates": [bbox_ring(BBOX)]},
            }
        )
    with pytest.raises(ValidationError):  # crosses the antimeridian
        OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": [179, 0, -179, 1]})
    with pytest.raises(ValidationError):  # not a near_feature
        OverpassInput.model_validate({"constraint": {"kind": "driving_side", "value": "left"}, "bbox": BBOX})


# ---------- parse ----------


def test_parse_nodes_and_way_centres_and_skip_elements_without_position() -> None:
    answer = parse_answer(json.loads(fixture("three_features.json")), radius_m=300)
    assert [(h.osm_type, h.osm_id) for h in answer.hits] == [("node", 1000001), ("way", 2000002)]
    node, way = answer.hits
    assert (node.lat, node.lon) == (50.0541203, 19.9352461)
    assert node.tags["name"] == "Example Church"
    assert (way.lat, way.lon) == (50.0473012, 19.9446107)
    assert way.url == "https://www.openstreetmap.org/way/2000002"
    assert way.radius_m == 300
    assert answer.osm_timestamp == "2026-12-18T09:41:12Z" and answer.remark is None


def test_parse_empty_and_refuse_non_answers() -> None:
    assert parse_answer(json.loads(fixture("empty.json")), radius_m=1).hits == []
    assert parse_answer(json.loads(fixture("timed_out.json")), radius_m=1).remark is not None
    with pytest.raises(ParseError):
        parse_answer({"nope": 1}, radius_m=1)
    with pytest.raises(ParseError):
        parse_answer([], radius_m=1)


# ---------- contract ----------


async def test_geo015_hits_are_results_with_query_and_answer_as_evidence() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(ok("three_features.json"), seen)
    summary = await ADAPTER.run(
        ctx, OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": BBOX})
    )

    [req] = seen
    assert req.method == "POST" and str(req.url) == ENDPOINT
    assert req.headers["user-agent"] == "Heimdall-geolocation/1.0"  # a browser's gets HTTP 406
    assert sent_query(req) == fixture("golden_three_features.overpassql").decode()

    query_cap, answer_cap = ctx.captures
    assert ctx.blobs[query_cap["sha256"]] == fixture("golden_three_features.overpassql")
    assert answer_cap["source_url"] == ENDPOINT and answer_cap["mime"] == "application/json"
    assert answer_cap["transform"]["query_sha256"] == query_cap["sha256"]
    assert ctx.blobs[answer_cap["sha256"]] == fixture("three_features.json")

    assert all(isinstance(r, OverpassHit) for r in ctx.results) and len(ctx.results) == 2
    assert not ctx.entities and not ctx.emits  # run results only, no graph writes
    assert summary.results == 2 and summary.evidence == 2
    assert summary.message.startswith("2 hits over 405 km²") and "2026-12-18T09:41:12Z" in summary.message


async def test_polygon_area_reaches_overpass_as_a_poly_filter() -> None:
    seen: list[httpx.Request] = []
    ring = [[19.9, 50.0], [20.0, 50.0], [20.0, 50.1], [19.9, 50.0]]
    ctx = ctx_with(ok("empty.json"), seen)
    summary = await ADAPTER.run(
        ctx,
        OverpassInput.model_validate(
            {"constraint": CHURCH_RIVER_RAIL, "polygon": {"type": "Polygon", "coordinates": [ring]}}
        ),
    )
    assert sent_query(seen[0]).count("(poly:") == 3 and "[bbox:" not in sent_query(seen[0])
    assert summary.results == 0 and summary.message.startswith("0 hits")


async def test_an_area_over_the_cap_is_refused_before_any_request() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(ok("empty.json"), seen)
    with pytest.raises(InvalidInput, match="over the 2,500 km² cap"):
        await ADAPTER.run(
            ctx, OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": [19, 49, 21, 51]})
        )
    assert seen == [] and ctx.captures == []


async def test_results_are_cut_at_the_cap_and_the_summary_says_so() -> None:
    ctx = ctx_with(ok("three_features.json"))
    ctx.config["max_results"] = 1
    summary = await ADAPTER.run(
        ctx, OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": BBOX})
    )
    assert len(ctx.results) == 1 and summary.results == 1
    assert "cut at 1" in summary.message


async def test_a_query_overpass_gave_up_on_is_not_retried() -> None:
    ctx = ctx_with(ok("timed_out.json"))
    with pytest.raises(InvalidInput, match="Query timed out"):
        await ADAPTER.run(ctx, OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": BBOX}))
    assert len(ctx.captures) == 2  # the answer that says so is kept
    assert ctx.results == []


@pytest.mark.parametrize(
    ("status", "error"),
    [(429, RateLimited), (504, SourceUnavailable), (502, SourceUnavailable), (400, ParseError)],
)
async def test_http_errors_are_typed(status: int, error: type[Exception]) -> None:
    ctx = ctx_with(
        httpx.Response(status, content=b"<p>Error: line 2: parse error</p>", headers={"Retry-After": "7"})
    )
    with pytest.raises(error) as info:
        await ADAPTER.run(ctx, OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": BBOX}))
    if isinstance(info.value, RateLimited):
        assert info.value.retry_after == 7
    assert len(ctx.captures) == 1  # the query only


async def test_cancelling_the_run_stops_waiting_for_a_slow_query() -> None:
    async def slow(_request: httpx.Request) -> httpx.Response:
        await asyncio.sleep(30)
        return ok("empty.json")

    ctx = FakeContext(ADAPTER, http=httpx.AsyncClient(transport=httpx.MockTransport(slow)))
    asyncio.get_running_loop().call_later(0.05, ctx.cancelled.set)
    with pytest.raises(asyncio.CancelledError):
        await asyncio.wait_for(
            ADAPTER.run(ctx, OverpassInput.model_validate({"constraint": CHURCH_RIVER_RAIL, "bbox": BBOX})), 5
        )


def test_adapter_toml_rate_limit_matches_doc_11() -> None:
    meta = ADAPTER.meta
    assert (meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.concurrency) == (1, 5, 1)
    doc = (Path(__file__).parents[4] / "docs" / "11-data-sources.md").read_text()
    [row] = [line for line in doc.splitlines() if "`geo_overpass`" in line]
    assert "1 query per 5 s" in row and "one at a time" in row


# ---------- canary ----------


@pytest.mark.live
async def test_canary_finds_churches_near_a_river_in_krakow() -> None:
    async with httpx.AsyncClient(timeout=120) as client:
        ctx = FakeContext(ADAPTER, http=client)
        await ADAPTER.run(
            ctx,
            OverpassInput.model_validate(
                {
                    "constraint": {
                        "kind": "near_feature",
                        "value": {
                            "tags": {"amenity": "place_of_worship"},
                            "co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 300}],
                        },
                    },
                    "bbox": [19.90, 50.03, 19.97, 50.07],
                }
            ),
        )
    assert len(ctx.results) >= 1
