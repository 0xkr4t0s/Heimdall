"""geo_nominatim (MG.5a, GEO-015): geocode a place name, or name the place at a point, with Nominatim.

Forward (`query`): text read in the picture or said in a video ("Dworzec Centralny", a shop sign
with a town name) becomes candidate locations, optionally limited to countries or a box. Reverse
(`latitude` and `longitude`): a candidate point gets its address, so the agent and the operator can
check it against the text in the picture (13 §6).

Each answer is captured as evidence, each place is a run result, and nothing is written to the
graph. The public instance's policy (11-data-sources) allows one request a second from one thread,
asks for a User-Agent that names the application, and blocks clients that repeat the same query:
the rate limit and `client_name` in adapter.toml cover the first two, and identical requests are
answered from this worker's memory for `cache_ttl_s` (the answer is still captured, so the run has
its evidence; identical bytes are one blob).
"""

from __future__ import annotations

import json
import time
from urllib.parse import urlencode

from pydantic import BaseModel, Field, field_validator, model_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.geo_nominatim.parse import NominatimPlace, parse_reverse, parse_search
from heimdall.adapters.osm_kit import request
from heimdall.core.errors import InvalidInput, ParseError

CACHE_MAX = 512
# Request URL → (fetched at, monotonic seconds; body). Per worker process.
_cache: dict[str, tuple[float, bytes]] = {}


class NominatimInput(BaseModel):
    query: str | None = Field(
        default=None, min_length=1, max_length=300, title="Place name", description="Forward geocoding"
    )
    latitude: float | None = Field(
        default=None, ge=-90, le=90, title="Latitude", description="Reverse geocoding"
    )
    longitude: float | None = Field(default=None, ge=-180, le=180, title="Longitude")
    country_codes: list[str] = Field(
        default_factory=list,
        max_length=50,
        title="Countries",
        description="ISO 3166-1 alpha-2 (forward only)",
    )
    viewbox: list[float] | None = Field(
        default=None,
        min_length=4,
        max_length=4,
        title="Box",
        description="[west, south, east, north]; only places inside it (forward only)",
    )
    limit: int = Field(default=10, ge=1, le=40, title="Max places")
    zoom: int = Field(default=18, ge=3, le=18, title="Detail", description="Reverse: 3 country … 18 building")
    language: str | None = Field(
        default=None,
        max_length=40,
        pattern=r"^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})?(,[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})?)*$",
        title="Language",
        description="Preferred name languages, e.g. en or pl,en",
    )

    @field_validator("query")
    @classmethod
    def _query(cls, v: str | None) -> str | None:
        if v is None:
            return v
        v = " ".join(v.split())
        if not v:
            raise ValueError("query is empty")
        return v

    @field_validator("country_codes")
    @classmethod
    def _codes(cls, v: list[str]) -> list[str]:
        out = sorted({c.strip().lower() for c in v})
        bad = [c for c in out if len(c) != 2 or not c.isalpha() or not c.isascii()]
        if bad:
            raise ValueError(f"not ISO 3166-1 alpha-2 codes: {bad}")
        return out

    @field_validator("viewbox")
    @classmethod
    def _box(cls, v: list[float] | None) -> list[float] | None:
        if v is not None:
            west, south, east, north = v
            if not (-180 <= west < east <= 180 and -90 <= south < north <= 90):
                raise ValueError("viewbox is [west, south, east, north] with west < east and south < north")
        return v

    @model_validator(mode="after")
    def _mode(self) -> NominatimInput:
        point = (self.latitude is not None, self.longitude is not None)
        if point[0] != point[1]:
            raise ValueError("reverse geocoding needs both latitude and longitude")
        if (self.query is not None) == point[0]:
            raise ValueError("give either a query (forward) or latitude and longitude (reverse)")
        return self

    @property
    def reverse(self) -> bool:
        return self.query is None


def request_url(endpoint: str, inp: NominatimInput) -> str:
    """The full request URL; parameters in a fixed order, so it doubles as the cache key."""
    params: dict[str, str] = {"format": "jsonv2", "addressdetails": "1"}
    if inp.reverse:
        assert inp.latitude is not None
        assert inp.longitude is not None
        path = "/reverse"
        params |= {"lat": f"{inp.latitude:.7f}", "lon": f"{inp.longitude:.7f}", "zoom": str(inp.zoom)}
    else:
        assert inp.query is not None
        path = "/search"
        params |= {"q": inp.query, "limit": str(inp.limit)}
        if inp.country_codes:
            params["countrycodes"] = ",".join(inp.country_codes)
        if inp.viewbox:
            params["viewbox"] = ",".join(f"{x:.6f}" for x in inp.viewbox)
            params["bounded"] = "1"
    if inp.language:
        params["accept-language"] = inp.language
    return f"{endpoint.rstrip('/')}{path}?{urlencode(params)}"


class GeoNominatim(Adapter):
    meta = load_meta(__file__)
    Input = NominatimInput
    Result = NominatimPlace

    async def run(self, ctx: RunContext, inp: NominatimInput) -> RunSummary:
        url = request_url(str(ctx.config["endpoint"]), inp)
        raw = await self._get(ctx, url)
        await ctx.capture(
            raw,
            mime="application/json",
            source_url=url,
            original_name=f"nominatim_{'reverse' if inp.reverse else 'search'}.json",
        )
        try:
            data = json.loads(raw)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise ParseError(f"Nominatim answer is not JSON: {exc}") from exc

        if inp.reverse:
            place = parse_reverse(data)
            if place is None:
                return RunSummary(message="no address at this point", evidence=1)
            await ctx.result(place)
            return RunSummary(message=place.display_name[:200], results=1, evidence=1)

        places = parse_search(data)
        for place in places:
            await ctx.result(place)
        if not places:
            return RunSummary(message=f"no place matches {inp.query!r}", evidence=1)
        top = places[0].display_name[:120]
        return RunSummary(
            message=f"{len(places)} {'place' if len(places) == 1 else 'places'}; first: {top}",
            results=len(places),
            evidence=1,
        )

    async def _get(self, ctx: RunContext, url: str) -> bytes:
        ttl = float(ctx.config["cache_ttl_s"])
        cached = _cache.get(url)
        if cached is not None and time.monotonic() - cached[0] < ttl:
            ctx.log.info("nominatim.cached")
            return cached[1]
        status, _final, raw = await request(
            ctx,
            "GET",
            url,
            label="Nominatim",
            headers={"User-Agent": str(ctx.config["client_name"]), "Accept": "application/json"},
            timeout_s=20,
            max_bytes=int(ctx.config["max_bytes"]),
        )
        if status == 400:
            raise InvalidInput(f"Nominatim refused the request: {_error(raw)}")
        if status != 200:
            raise ParseError(f"Nominatim: HTTP {status}")
        if len(_cache) >= CACHE_MAX:
            _cache.pop(next(iter(_cache)))
        _cache[url] = (time.monotonic(), raw)
        return raw


def _error(raw: bytes) -> str:
    try:
        data = json.loads(raw)
        err = data.get("error") if isinstance(data, dict) else None
        if isinstance(err, dict):
            return str(err.get("message", err))[:200]
        if err:
            return str(err)[:200]
    except (json.JSONDecodeError, UnicodeDecodeError):
        pass
    return raw.decode("utf-8", "replace")[:200]
