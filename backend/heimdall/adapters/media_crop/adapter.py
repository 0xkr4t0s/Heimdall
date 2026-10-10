"""media_crop (M1.11, MV-001): a crop of an image in the case, as derived evidence.

The operator draws a box on a keyframe or image in the reverse search workspace; this adapter cuts
that box out with Pillow and captures it as lossless PNG evidence (`derived_from` = the source,
`transform` = tool, version and box, EVD-008). The box is in the pixels of the image as shown, that
is after its EXIF orientation is applied, which is how browsers display it.
"""

from __future__ import annotations

import asyncio
import io

import PIL
from PIL import Image, ImageOps
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.core.errors import InvalidInput


class CropInput(BaseModel):
    image_sha256: str = Field(pattern=r"^[0-9a-f]{64}$", title="Image", description="An image in this case")
    x: int = Field(ge=0, title="Left (px)")
    y: int = Field(ge=0, title="Top (px)")
    width: int = Field(ge=1, title="Width (px)")
    height: int = Field(ge=1, title="Height (px)")


class Crop(BaseModel):
    sha256: str  # the crop's evidence item
    source_sha256: str
    x: int
    y: int
    width: int
    height: int


def crop_png(raw: bytes, box: CropInput, *, min_side: int, max_pixels: int) -> bytes:
    """The box cut out of the image, as PNG. Raises InvalidInput for a box that doesn't fit."""
    try:
        with Image.open(io.BytesIO(raw)) as img:
            if img.width * img.height > max_pixels:  # checked before decoding (decompression bombs)
                raise InvalidInput(f"the image is {img.width}x{img.height}, too big to crop")
            img.seek(0)  # the first frame of an animated GIF or WebP
            upright = ImageOps.exif_transpose(img)
    except (Image.DecompressionBombError, OSError) as exc:
        raise InvalidInput(f"can't read the image: {exc}") from exc
    w, h = upright.size
    if box.x + box.width > w or box.y + box.height > h:
        raise InvalidInput(
            f"the box {box.width}x{box.height} at ({box.x}, {box.y}) doesn't fit the {w}x{h} image"
        )
    if min(box.width, box.height) < min_side:
        raise InvalidInput(f"the crop is smaller than {min_side} px on a side")
    part = upright.crop((box.x, box.y, box.x + box.width, box.y + box.height))
    if part.mode not in ("RGB", "RGBA", "L", "LA"):
        part = part.convert("RGBA" if "A" in part.getbands() else "RGB")
    out = io.BytesIO()
    part.save(out, format="PNG")
    return out.getvalue()


class MediaCrop(Adapter):
    meta = load_meta(__file__)
    Input = CropInput
    Result = Crop

    async def run(self, ctx: RunContext, inp: CropInput) -> RunSummary:
        source = await ctx.read_evidence(inp.image_sha256)
        if source is None:
            raise InvalidInput(f"no evidence {inp.image_sha256[:12]}… in this case")
        if not source.ref.mime.startswith("image/"):
            raise InvalidInput(f"evidence {inp.image_sha256[:12]}… is {source.ref.mime}, not an image")
        await ctx.rate.acquire()
        raw = await asyncio.to_thread(source.path.read_bytes)
        png = await asyncio.to_thread(
            crop_png, raw, inp, min_side=int(ctx.config["min_side"]), max_pixels=int(ctx.config["max_pixels"])
        )
        box = {"x": inp.x, "y": inp.y, "width": inp.width, "height": inp.height}
        ref = await ctx.capture(
            png,
            mime="image/png",
            derived_from=inp.image_sha256,
            original_name=f"crop_{inp.width}x{inp.height}_at_{inp.x}_{inp.y}.png",
            transform={"op": "crop", "tool": "pillow", "tool_version": PIL.__version__, "box": box},
        )
        await ctx.result(Crop(sha256=ref.sha256, source_sha256=inp.image_sha256, **box))
        await ctx.progress(100, f"Cropped {inp.width}x{inp.height}")
        return RunSummary(
            message=f"cropped {inp.width}x{inp.height}",
            results=1,
            evidence=1,
            tool_version=f"pillow {PIL.__version__}",
        )

    async def healthcheck(self, ctx: RunContext) -> Health:
        return Health(ok=True, detail=f"pillow {PIL.__version__}")
