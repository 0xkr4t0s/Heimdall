"""The reverse-image-search hit shared by every engine adapter (04 §5.4) and read by fusion (MV-004/005).

Adapters build hits with `RevImgHit.make(...)`, which fills `canonical_url` (03 §3) so grouping by
page works across engines.
"""

from __future__ import annotations

from datetime import datetime
from typing import Any, Literal

from pydantic import BaseModel, Field, HttpUrl

from heimdall.graph.normalize import canonical_url

MatchType = Literal["exact", "visually_similar", "entity", "unknown"]


class RevImgHit(BaseModel):
    engine: str  # "google_lens" | "yandex" | "bing" | "tineye" | ...
    frame_sha256: str  # which query image (an evidence item of the case)
    rank: int = Field(ge=1)  # position in that engine's results
    page_url: HttpUrl
    canonical_url: str  # filled from page_url by `make`
    page_title: str | None = None
    site_name: str | None = None
    image_url: HttpUrl | None = None  # the matching image itself
    thumb_url: HttpUrl | None = None
    thumb_phash: str | None = None  # computed by fusion after fetching the thumbnail (M1.9)
    match_type: MatchType = "unknown"
    first_seen: datetime | None = None  # e.g. TinEye's crawl date
    width: int | None = None
    height: int | None = None
    # Engine-specific hints; `evidence_sha256` names the captured page the hit was parsed from.
    extra: dict[str, Any] = Field(default_factory=dict)

    @classmethod
    def make(cls, **fields: Any) -> RevImgHit:
        return cls.model_validate({**fields, "canonical_url": canonical_url(str(fields["page_url"]))})
