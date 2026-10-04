"""Shared by the reverse-image engine adapters (04 §5.3-5.4, MV-003). Not an adapter itself.

Every engine takes the same input (an image evidence item of the case, e.g. a keyframe) and emits
`heimdall.fusion.hits.RevImgHit` results.
"""

from __future__ import annotations

import re

from pydantic import BaseModel, Field

from heimdall.adapters.base import RunContext
from heimdall.core.errors import InvalidInput
from heimdall.evidence.types import EvidenceFile

UPLOADABLE = frozenset({"image/jpeg", "image/png", "image/webp", "image/gif", "image/bmp"})
_SIZE = re.compile(r"(\d+)\s*[\u00d7xX]\s*(\d+)")  # "474x877", with x or U+00D7 (multiplication sign)


class RevImgInput(BaseModel):
    image_sha256: str = Field(
        pattern=r"^[0-9a-f]{64}$",
        title="Image",
        description="SHA-256 of an image in this case's evidence (an upload or a keyframe)",
    )
    max_results: int = Field(default=50, ge=1, le=200, title="Max results")


async def query_image(ctx: RunContext, inp: RevImgInput) -> EvidenceFile:
    """The image to search for, as a file the browser can upload. Only images of this case qualify."""
    item = await ctx.read_evidence(inp.image_sha256)
    if item is None:
        raise InvalidInput(f"no evidence {inp.image_sha256[:12]}… in this case")
    if item.ref.mime not in UPLOADABLE:
        raise InvalidInput(
            f"evidence {inp.image_sha256[:12]}… is {item.ref.mime}, not an image engines accept"
        )
    return item


def parse_size(text: str | None) -> tuple[int | None, int | None]:
    """Width and height from text like "474x877"; (None, None) when there are none."""
    match = _SIZE.search(text or "")
    return (int(match.group(1)), int(match.group(2))) if match else (None, None)
