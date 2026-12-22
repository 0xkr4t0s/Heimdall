"""geo_overpass (MG.5a, GEO-015): OSM features that match a `near_feature` constraint, from Overpass.

The geolocation agent and the operator use it to turn "a church within 200 m of a river and a rail
line" into places on the map (13 §6). The input is the constraint as the workbench stores it
(`heimdall.geoint.types.NearFeature`) and a search area: a [west, south, east, north] box or a
polygon (its outer ring; Overpass takes no holes). An area bigger than `max_area_km2` is refused
before any request, so the agent narrows the candidate space first.

The query (`query.build_query`) is captured as evidence before it is sent, and the answer after it
arrives; each hit is a run result (a point with the feature's tags and the constraint's radius) and
nothing is written to the graph. The candidates the agent makes from hits go through `ctx.geoint`
in its own run. At most `max_results` hits are returned; the summary says when there were more.

Overpass reports a query it gave up on (timeout, memory) with HTTP 200 and a `remark`; that ends the
run with `InvalidInput`, since retrying the same query would fail the same way.
"""

from __future__ import annotations

import json
import re

from pydantic import BaseModel, Field, field_validator, model_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.geo_overpass.parse import OverpassHit, parse_answer
from heimdall.adapters.geo_overpass.query import bbox_ring, build_query, ring_area_km2
from heimdall.adapters.osm_kit import request
from heimdall.core.errors import InvalidInput, ParseError
from heimdall.geoint.types import NearFeature, Polygon


class OverpassInput(BaseModel):
    constraint: NearFeature = Field(
        title="Feature constraint",
        description='A near_feature constraint: {"kind": "near_feature", "value": {"tags": {…}, '
        '"distance_m": …, "co_occurs": [{"tags": {…}, "distance_m": …}]}}',
    )
    bbox: list[float] | None = Field(
        default=None,
        min_length=4,
        max_length=4,
        title="Box",
        description="[west, south, east, north] in degrees",
    )
    polygon: Polygon | None = Field(default=None, title="Polygon", description="GeoJSON Polygon")

    @field_validator("bbox")
    @classmethod
    def _box(cls, v: list[float] | None) -> list[float] | None:
        if v is None:
            return v
        west, south, east, north = v
        if not (-180 <= west < east <= 180 and -90 <= south < north <= 90):
            raise ValueError(
                "bbox is [west, south, east, north] with west < east and south < north "
                "(split a box that crosses the antimeridian)"
            )
        return v

    @model_validator(mode="after")
    def _one_area(self) -> OverpassInput:
        if (self.bbox is None) == (self.polygon is None):
            raise ValueError("give either bbox or polygon")
        return self


class GeoOverpass(Adapter):
    meta = load_meta(__file__)
    Input = OverpassInput
    Result = OverpassHit

    async def run(self, ctx: RunContext, inp: OverpassInput) -> RunSummary:
        feature = inp.constraint.value
        if inp.bbox is not None:
            ring = bbox_ring(inp.bbox)
        else:
            assert inp.polygon is not None  # the input validator wants one of the two
            ring = inp.polygon.coordinates[0]
        area = ring_area_km2(ring)
        cap = float(ctx.config["max_area_km2"])
        if area > cap:
            raise InvalidInput(
                f"search area is {area:,.0f} km², over the {cap:,.0f} km² cap; narrow it first"
            )
        max_results = int(ctx.config["max_results"])
        timeout_s = int(ctx.config["query_timeout_s"])
        ql = build_query(
            feature,
            bbox=inp.bbox,
            ring=None if inp.bbox is not None else ring,
            max_results=max_results,
            timeout_s=timeout_s,
            maxsize_bytes=int(ctx.config["maxsize_bytes"]),
        )
        endpoint = str(ctx.config["endpoint"])
        query_ref = await ctx.capture(
            ql.encode(), mime="text/plain", original_name="overpass_query.overpassql"
        )
        await ctx.progress(10, f"querying Overpass over {area:,.0f} km²")

        status, url, raw = await request(
            ctx,
            "POST",
            endpoint,
            label="Overpass",
            data={"data": ql},
            headers={"User-Agent": str(ctx.config["client_name"])},
            timeout_s=timeout_s + 15,
            max_bytes=int(ctx.config["max_bytes"]),
        )
        if status == 400:  # Overpass explains a refused query in an HTML body
            raise ParseError(f"Overpass refused the query: {_text(raw)}")
        if status != 200:
            raise ParseError(f"Overpass: HTTP {status}")
        await ctx.capture(
            raw,
            mime="application/json",
            source_url=url,
            original_name="overpass_answer.json",
            transform={"op": "overpass_query", "query_sha256": query_ref.sha256, "endpoint": endpoint},
        )
        try:
            answer = parse_answer(json.loads(raw), radius_m=feature.distance_m)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise ParseError(f"Overpass answer is not JSON: {exc}") from exc
        if answer.remark and "error" in answer.remark.lower():
            raise InvalidInput(
                f"Overpass gave up on the query ({answer.remark[:200]}); narrow the area or the tags"
            )

        hits = answer.hits[:max_results]
        for hit in hits:
            await ctx.result(hit)
        cut = len(answer.hits) > max_results
        await ctx.progress(100, f"{len(hits)} hits")
        message = f"{len(hits)} {'hit' if len(hits) == 1 else 'hits'} over {area:,.0f} km²"
        if cut:
            message += f" (cut at {max_results}; narrow the area or add tags)"
        if answer.osm_timestamp:
            message += f", OSM data of {answer.osm_timestamp}"
        return RunSummary(message=message, results=len(hits), evidence=2)


def _text(raw: bytes) -> str:
    text = re.sub(r"<[^>]+>", " ", raw.decode("utf-8", "replace"))
    return " ".join(text.split())[:300]
