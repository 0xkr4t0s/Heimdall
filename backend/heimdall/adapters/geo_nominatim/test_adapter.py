"""geo_nominatim (MG.5a, GEO-015): forward and reverse geocoding with Nominatim."""

from __future__ import annotations

import json
from collections.abc import Callable, Iterator
from pathlib import Path

import httpx
import pytest
from pydantic import ValidationError

from heimdall.adapters.geo_nominatim import ADAPTER
from heimdall.adapters.geo_nominatim import adapter as nominatim_adapter
from heimdall.adapters.geo_nominatim.adapter import NominatimInput, request_url
from heimdall.adapters.geo_nominatim.parse import NominatimPlace, parse_reverse, parse_search
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import Blocked, InvalidInput, ParseError, RateLimited, SourceUnavailable

FIXTURES = Path(__file__).with_name("fixtures")
ENDPOINT = "https://nominatim.openstreetmap.org"


def fixture(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


@pytest.fixture(autouse=True)
def fresh_cache() -> Iterator[None]:
    nominatim_adapter._cache.clear()  # pyright: ignore[reportPrivateUsage]
    yield
    nominatim_adapter._cache.clear()  # pyright: ignore[reportPrivateUsage]


def ctx_with(
    answer: httpx.Response | Callable[[httpx.Request], httpx.Response],
    seen: list[httpx.Request] | None = None,
) -> FakeContext:
    def handler(request: httpx.Request) -> httpx.Response:
        if seen is not None:
            seen.append(request)
        return answer(request) if callable(answer) else answer

    return FakeContext(ADAPTER, http=httpx.AsyncClient(transport=httpx.MockTransport(handler)))  # pyright: ignore[reportArgumentType]


def ok(name: str) -> httpx.Response:
    return httpx.Response(200, content=fixture(name), headers={"Content-Type": "application/json"})


# ---------- parse ----------


def test_parse_search_places() -> None:
    places = parse_search(json.loads(fixture("search.json")))
    assert len(places) == 2
    first = places[0]
    assert (first.osm_type, first.osm_id, first.lat, first.lon) == ("node", 1000001, 50.0541203, 19.9352461)
    assert (first.category, first.type, first.place_rank) == ("railway", "station", 30)
    assert first.bbox == [19.9302461, 50.0491203, 19.9402461, 50.0591203]  # west, south, east, north
    assert first.address["country_code"] == "pl"
    assert first.url == "https://www.openstreetmap.org/node/1000001"
    assert parse_search([]) == []
    with pytest.raises(ParseError):
        parse_search({"error": "x"})
    with pytest.raises(ParseError):
        parse_search([{"display_name": "no position"}])


def test_parse_reverse_place_and_nothing_there() -> None:
    place = parse_reverse(json.loads(fixture("reverse.json")))
    assert place is not None and place.name is None
    assert place.address["house_number"] == "12"
    assert parse_reverse(json.loads(fixture("reverse_nothing.json"))) is None


def test_request_urls_are_stable() -> None:
    forward = NominatimInput(
        query="  Example   Central ", country_codes=["PL", "de", "pl"], viewbox=[19, 49, 21, 51], limit=5
    )
    assert request_url(ENDPOINT + "/", forward) == (
        f"{ENDPOINT}/search?format=jsonv2&addressdetails=1&q=Example+Central&limit=5"
        "&countrycodes=de%2Cpl&viewbox=19.000000%2C49.000000%2C21.000000%2C51.000000&bounded=1"
    )
    reverse = NominatimInput(latitude=50.0612, longitude=19.9373, zoom=17, language="pl,en")
    assert request_url(ENDPOINT, reverse) == (
        f"{ENDPOINT}/reverse?format=jsonv2&addressdetails=1&lat=50.0612000&lon=19.9373000&zoom=17"
        "&accept-language=pl%2Cen"
    )


@pytest.mark.parametrize(
    "value",
    [
        {},
        {"query": "x", "latitude": 1, "longitude": 2},
        {"latitude": 1},
        {"query": "   "},
        {"query": "x", "country_codes": ["POL"]},
        {"query": "x", "viewbox": [10, 0, 5, 1]},
        {"query": "x", "language": "en; DROP"},
        {"latitude": 91, "longitude": 0},
    ],
)
def test_input_refused(value: dict[str, object]) -> None:
    with pytest.raises(ValidationError):
        NominatimInput.model_validate(value)


# ---------- contract ----------


async def test_geo015_forward_geocoding_returns_places_with_evidence() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(ok("search.json"), seen)
    summary = await ADAPTER.run(ctx, NominatimInput(query="Example Central", country_codes=["pl"]))

    [req] = seen
    assert req.url.path == "/search" and req.url.params["q"] == "Example Central"
    assert req.url.params["countrycodes"] == "pl" and req.url.params["format"] == "jsonv2"
    assert req.headers["User-Agent"] == "Heimdall-geolocation/1.0"  # names the application (policy)
    [cap] = ctx.captures
    assert cap["source_url"] == str(req.url) and ctx.blobs[cap["sha256"]] == fixture("search.json")
    assert [type(r) for r in ctx.results] == [NominatimPlace, NominatimPlace]
    assert not ctx.entities and not ctx.emits  # run results only, no graph writes
    assert summary.results == 2 and summary.evidence == 1
    assert summary.message.startswith("2 places; first: Example Central, Main Street")


async def test_reverse_geocoding_names_the_address() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(ok("reverse.json"), seen)
    summary = await ADAPTER.run(ctx, NominatimInput(latitude=50.0612, longitude=19.9373))
    assert seen[0].url.path == "/reverse" and seen[0].url.params["zoom"] == "18"
    assert summary.results == 1 and summary.message.startswith("12, Market Square")


async def test_nothing_found_is_not_an_error() -> None:
    ctx = ctx_with(ok("reverse_nothing.json"))
    summary = await ADAPTER.run(ctx, NominatimInput(latitude=0.0, longitude=-30.0))
    assert summary.results == 0 and summary.evidence == 1 and summary.message == "no address at this point"
    ctx = ctx_with(ok("search_empty.json"))
    summary = await ADAPTER.run(ctx, NominatimInput(query="Nowhere at all"))
    assert summary.results == 0 and "no place matches" in summary.message


async def test_a_repeated_request_is_answered_from_the_cache() -> None:
    seen: list[httpx.Request] = []
    first = ctx_with(ok("search.json"), seen)
    await ADAPTER.run(first, NominatimInput(query="Example Central"))
    again = ctx_with(ok("search.json"), seen)
    summary = await ADAPTER.run(again, NominatimInput(query=" Example  Central"))  # same after cleaning
    assert len(seen) == 1  # the policy blocks clients that repeat a query
    assert summary.results == 2 and len(again.captures) == 1  # still evidence of what it relied on
    other = ctx_with(ok("search.json"), seen)
    await ADAPTER.run(other, NominatimInput(query="Example Central", limit=3))
    assert len(seen) == 2


@pytest.mark.parametrize(
    ("status", "body", "error"),
    [
        (429, b"", RateLimited),
        (403, b"<html>Access blocked</html>", Blocked),
        (503, b"", SourceUnavailable),
        (400, fixture("bad_request.json"), InvalidInput),
        (404, b"", ParseError),
    ],
)
async def test_http_errors_are_typed(status: int, body: bytes, error: type[Exception]) -> None:
    ctx = ctx_with(httpx.Response(status, content=body))
    with pytest.raises(error):
        await ADAPTER.run(ctx, NominatimInput(query="Example Central"))
    assert ctx.captures == [] and not nominatim_adapter._cache  # pyright: ignore[reportPrivateUsage]


def test_adapter_toml_rate_limit_matches_doc_11() -> None:
    meta = ADAPTER.meta
    assert (meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst) == (1, 1, 1)
    assert meta.rate_limit.concurrency == 1
    doc = (Path(__file__).parents[4] / "docs" / "11-data-sources.md").read_text()
    [row] = [line for line in doc.splitlines() if "`geo_nominatim`" in line]
    assert "1 request/s" in row and "one at a time" in row


# ---------- canary ----------


@pytest.mark.live
async def test_canary_geocodes_a_well_known_place() -> None:
    async with httpx.AsyncClient(timeout=20) as client:
        ctx = FakeContext(ADAPTER, http=client)
        await ADAPTER.run(ctx, NominatimInput(query="Wawel Castle, Kraków", limit=3))
    places = [r for r in ctx.results if isinstance(r, NominatimPlace)]
    assert places and abs(places[0].lat - 50.054) < 0.01 and abs(places[0].lon - 19.935) < 0.01
