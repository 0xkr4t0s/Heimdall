"""Images for vision prompts (AI-008, ADR-0030): re-encoded from pixels, so no metadata leaves.

A picture sent to a model is decoded, turned upright by its EXIF orientation, downscaled to the
model's limit and encoded again as a fresh JPEG (or PNG when it has transparency) with nothing but
pixels in it: no EXIF (GPS, device, times), XMP, IPTC, ICC profile, comments or embedded thumbnail.
The evidence item itself is never touched. Only `prepare_image` builds an `ImagePart`, and providers
check each part again with `assert_metadata_free` before sending it.
"""

from __future__ import annotations

import io
import warnings
from dataclasses import dataclass, field
from typing import Literal

from PIL import Image, ImageOps, UnidentifiedImageError

from heimdall.core.errors import InvalidInput

MediaType = Literal["image/jpeg", "image/png"]

# The hosted model resizes anything larger than about this on its long edge, so sending more only
# costs upload time; local vision models take less, and the provider's setting wins.
DEFAULT_MAX_EDGE = 1568
MAX_SOURCE_PIXELS = 100_000_000  # refuse decompression bombs before decoding
JPEG_QUALITY = 90
_LABEL_MAX = 200

_PREPARED = object()  # only prepare_image holds it


@dataclass(frozen=True)
class ImagePart:
    """One picture in a prompt. `label` is how the prompt refers to it ("subject", "crop C3")."""

    label: str
    media_type: MediaType
    data: bytes
    width: int
    height: int
    _token: object = field(default=None, repr=False, compare=False)

    def __post_init__(self) -> None:
        if self._token is not _PREPARED:
            raise TypeError("build an ImagePart with prepare_image, which strips metadata")


def prepare_image(raw: bytes, *, label: str, max_edge: int = DEFAULT_MAX_EDGE) -> ImagePart:
    """Decode `raw`, apply its orientation, fit it inside `max_edge` and re-encode it bare."""
    label = " ".join(label.split())[:_LABEL_MAX]
    if not label:
        raise InvalidInput("an image in a prompt needs a label")
    if max_edge < 64:
        raise InvalidInput("max_edge is too small to be useful")
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("error", Image.DecompressionBombWarning)
            with Image.open(io.BytesIO(raw)) as src:
                if src.width * src.height > MAX_SOURCE_PIXELS:
                    raise InvalidInput(f"image {label!r} is too large to send ({src.width}x{src.height})")
                src.seek(0)  # first frame of an animation or a multi-page file
                upright = ImageOps.exif_transpose(src)
                alpha = upright.mode in ("RGBA", "LA", "PA") or (
                    upright.mode == "P" and "transparency" in upright.info
                )
                pixels = upright.convert("RGBA" if alpha else "RGB")
    except (UnidentifiedImageError, OSError, ValueError, Image.DecompressionBombWarning) as exc:
        raise InvalidInput(f"image {label!r} could not be decoded") from exc

    pixels.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
    # A new image from the raw pixel buffer carries no info dict at all (no exif, icc, comments).
    bare = Image.frombytes(pixels.mode, pixels.size, pixels.tobytes())
    out = io.BytesIO()
    media_type: MediaType
    if alpha:
        bare.save(out, format="PNG", optimize=True)
        media_type = "image/png"
    else:
        bare.save(out, format="JPEG", quality=JPEG_QUALITY, optimize=True)
        media_type = "image/jpeg"
    data = out.getvalue()
    assert_metadata_free(data)
    return ImagePart(
        label=label, media_type=media_type, data=data, width=bare.width, height=bare.height, _token=_PREPARED
    )


def assert_metadata_free(data: bytes) -> None:
    """Raise unless `data` is a JPEG or PNG with no metadata segments or chunks."""
    if data[:3] == b"\xff\xd8\xff":
        _check_jpeg(data)
    elif data[:8] == b"\x89PNG\r\n\x1a\n":
        _check_png(data)
    else:
        raise InvalidInput("only re-encoded JPEG or PNG images may be sent to a model")


# JPEG markers that may appear: SOF0-15 (except DHT/JPG/DAC holders handled below), DHT, DQT, DRI,
# SOS. APP0 is the bare JFIF header Pillow writes. APP1-15 (EXIF, XMP, ICC, IPTC, ...) and COM are not.
_JPEG_ALLOWED = {0xC4, 0xDB, 0xDD, 0xDA, 0xE0} | {m for m in range(0xC0, 0xD0) if m not in (0xC4, 0xC8, 0xCC)}


def _check_jpeg(data: bytes) -> None:
    i = 2
    while i + 4 <= len(data):
        if data[i] != 0xFF:
            raise InvalidInput("malformed JPEG")
        marker = data[i + 1]
        length = int.from_bytes(data[i + 2 : i + 4], "big")
        if marker not in _JPEG_ALLOWED:
            raise InvalidInput(f"JPEG carries a metadata segment (0xFF{marker:02X})")
        if marker == 0xE0 and data[i + 4 : i + 9] != b"JFIF\x00":
            raise InvalidInput("JPEG carries an APP0 segment other than JFIF")
        if marker == 0xDA:  # start of scan: entropy-coded data follows to the end
            return
        i += 2 + length
    raise InvalidInput("malformed JPEG")


_PNG_ALLOWED = {b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND"}


def _check_png(data: bytes) -> None:
    i = 8
    while i + 8 <= len(data):
        length = int.from_bytes(data[i : i + 4], "big")
        kind = data[i + 4 : i + 8]
        if kind not in _PNG_ALLOWED:
            raise InvalidInput(f"PNG carries a {kind.decode('latin-1')!r} chunk")
        if kind == b"IEND":
            return
        i += 12 + length
    raise InvalidInput("malformed PNG")
