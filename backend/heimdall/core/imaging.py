"""Perceptual hash (pHash) of images, as `imagehash.phash` computes it, with numpy and Pillow only.

Used at capture for every image evidence item (`evidence.item.phash`, 03 §4), by keyframe
de-duplication (MV-002) and by fusion (MV-004).


Grayscale, resize to 32x32, 2-D DCT-II, keep the top-left 8x8 low frequencies, and set a bit for
every coefficient above their median. The DCT is a matrix product here instead of SciPy's FFT; a
positive scale factor per axis doesn't change which coefficients exceed the median, so the bits
match imagehash's. Near-duplicates differ in a few bits (MV-002 drops frames ≤ 6 apart).
"""

from __future__ import annotations

import io
from functools import cache
from pathlib import Path

import numpy as np
from numpy.typing import NDArray
from PIL import Image

HASH_SIZE = 8
SAMPLE = HASH_SIZE * 4  # 32


@cache
def _dct_matrix(n: int) -> NDArray[np.float64]:
    k = np.arange(n).reshape(-1, 1)
    i = np.arange(n).reshape(1, -1)
    return np.cos(np.pi * k * (2 * i + 1) / (2 * n))


def phash(image: Image.Image | Path | bytes) -> str:
    """64-bit pHash as 16 hex digits."""
    if isinstance(image, bytes):
        image = Image.open(io.BytesIO(image))
    img = Image.open(image) if isinstance(image, Path) else image
    gray = img.convert("L").resize((SAMPLE, SAMPLE), Image.Resampling.LANCZOS)
    pixels = np.asarray(gray, dtype=np.float64)
    matrix = _dct_matrix(SAMPLE)
    dct = matrix @ pixels @ matrix.T  # DCT-II along both axes
    low = dct[:HASH_SIZE, :HASH_SIZE]
    bits = (low > np.median(low)).flatten()
    return f"{int(''.join('1' if b else '0' for b in bits), 2):016x}"


def phash_or_none(data: Path | bytes) -> str | None:
    """The pHash, or None for what Pillow can't decode (SVG, corrupt or oversized images)."""
    try:
        return phash(data)
    except (OSError, ValueError, Image.DecompressionBombError, SyntaxError):
        return None


def distance(a: str, b: str) -> int:
    """Hamming distance between two hashes from `phash`."""
    return (int(a, 16) ^ int(b, 16)).bit_count()
