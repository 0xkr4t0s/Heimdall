"""Pure parts of media_ocr (04 §3 rule 2): Tesseract arguments, its TSV output → lines of text."""

from __future__ import annotations

import re
from dataclasses import dataclass

from pydantic import BaseModel

LANGS = re.compile(r"^[A-Za-z_]+(\+[A-Za-z_]+)*$")
# Tesseract marks right-to-left runs with bidi controls in its output; they only get in the way of search.
_BIDI = dict.fromkeys(map(ord, "‎‏‪‫‬‭‮⁦⁧⁨⁩"))


class OcrLine(BaseModel):
    text: str
    confidence: float  # mean of its words, 0-100
    box: tuple[int, int, int, int]  # left, top, width, height in the source image's pixels


@dataclass(frozen=True)
class Word:
    block: int
    par: int
    line: int
    left: int
    top: int
    width: int
    height: int
    conf: float
    text: str


def tesseract_argv(tesseract: str, image: str, out_base: str, *, languages: str, psm: int) -> list[str]:
    """Writes `<out_base>.tsv` (words with boxes and confidences)."""
    return [tesseract, image, out_base, "-l", languages, "--psm", str(psm), "tsv"]


def split_languages(languages: str) -> list[str]:
    if not LANGS.match(languages):
        raise ValueError(f"languages look like eng+rus+ara, not {languages!r}")
    return languages.split("+")


def parse_languages(listing: str) -> set[str]:
    """`tesseract --list-langs`: a header line, then one code per line."""
    return {line.strip() for line in listing.splitlines()[1:] if line.strip()}


def parse_tsv(tsv: str) -> list[Word]:
    """Word rows (level 5) of Tesseract's TSV, in reading order."""
    words: list[Word] = []
    for row in tsv.splitlines()[1:]:
        cols = row.split("\t")
        if len(cols) != 12 or cols[0] != "5":
            continue
        text = cols[11].translate(_BIDI).strip()
        if not text:
            continue
        try:
            nums = [int(c) for c in cols[2:5] + cols[6:10]]
            conf = float(cols[10])
        except ValueError:
            continue
        if conf < 0:
            continue
        block, par, line, left, top, width, height = nums
        words.append(Word(block, par, line, left, top, width, height, conf, text))
    return words


def lines_of(words: list[Word], *, scale: float = 1.0, min_confidence: float = 0) -> list[OcrLine]:
    """Words grouped into Tesseract's lines. A line is kept when its mean confidence reaches
    `min_confidence` and it has a letter or digit (textures read as text come out as low-confidence
    punctuation). Boxes are divided by `scale` (the factor the image was enlarged by)."""
    groups: dict[tuple[int, int, int], list[Word]] = {}
    for w in words:
        groups.setdefault((w.block, w.par, w.line), []).append(w)
    out: list[OcrLine] = []
    for group in groups.values():
        text = " ".join(w.text for w in group)
        conf = sum(w.conf for w in group) / len(group)
        if conf < min_confidence or not any(ch.isalnum() for ch in text):
            continue
        left = min(w.left for w in group)
        top = min(w.top for w in group)
        right = max(w.left + w.width for w in group)
        bottom = max(w.top + w.height for w in group)
        box = (
            round(left / scale),
            round(top / scale),
            round((right - left) / scale),
            round((bottom - top) / scale),
        )
        out.append(OcrLine(text=text, confidence=round(conf, 1), box=box))
    return out


def text_of(lines: list[OcrLine]) -> str:
    return "\n".join(line.text for line in lines)


def scale_for(width: int, height: int, *, min_side: int, max_scale: int) -> int:
    """How much to enlarge a small image (e.g. a 320 px keyframe) so Tesseract sees letters big enough."""
    short = min(width, height)
    if short <= 0 or short >= min_side:
        return 1
    return max(1, min(max_scale, -(-min_side // short)))
