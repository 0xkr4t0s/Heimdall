"""Pure parts of media_ocr: Tesseract arguments, its TSV output, and text clean-up."""

from __future__ import annotations

import csv
import io
import re
from collections.abc import Sequence

from pydantic import BaseModel

# Bidi marks Tesseract puts around right-to-left lines; they break search and add nothing.
_BIDI = re.compile("[‎‏‪-‮⁦-⁩]")


def tesseract_argv(
    tesseract: str, image: str, out_base: str, languages: Sequence[str], psm: int
) -> list[str]:
    """Writes `<out_base>.txt` (layout as Tesseract reads it) and `<out_base>.tsv` (boxes, confidence)."""
    return [tesseract, image, out_base, "-l", "+".join(languages), "--psm", str(psm), "txt", "tsv"]


def parse_languages(text: str) -> set[str]:
    """`tesseract --list-langs`: a header line, then one language per line."""
    return {line.strip() for line in text.splitlines()[1:] if line.strip()}


def clean_text(text: str) -> str:
    lines = [_BIDI.sub("", line).rstrip() for line in text.replace("\f", "").splitlines()]
    out = "\n".join(lines).strip()
    return re.sub(r"\n{3,}", "\n\n", out)


class OcrLine(BaseModel):
    text: str
    confidence: float  # mean of the line's words, 0-100
    box: tuple[int, int, int, int]  # left, top, width, height in the (upright) image's pixels


def parse_tsv(tsv: str, scale: float = 1.0) -> list[OcrLine]:
    """Word rows (level 5) grouped into lines; boxes are divided by `scale` (an upscaled copy was read)."""
    lines: dict[tuple[str, ...], list[dict[str, str]]] = {}
    for row in csv.DictReader(io.StringIO(tsv), delimiter="\t", quoting=csv.QUOTE_NONE):
        if row.get("level") != "5":
            continue
        word = _BIDI.sub("", row.get("text") or "").strip()
        if not word or float(row.get("conf") or -1) < 0:
            continue
        key = (row["page_num"], row["block_num"], row["par_num"], row["line_num"])
        lines.setdefault(key, []).append({**row, "text": word})
    out: list[OcrLine] = []
    for words in lines.values():
        left = min(int(w["left"]) for w in words)
        top = min(int(w["top"]) for w in words)
        right = max(int(w["left"]) + int(w["width"]) for w in words)
        bottom = max(int(w["top"]) + int(w["height"]) for w in words)
        out.append(
            OcrLine(
                text=" ".join(w["text"] for w in words),
                confidence=round(sum(float(w["conf"]) for w in words) / len(words), 1),
                box=(
                    round(left / scale),
                    round(top / scale),
                    round((right - left) / scale),
                    round((bottom - top) / scale),
                ),
            )
        )
    return out
