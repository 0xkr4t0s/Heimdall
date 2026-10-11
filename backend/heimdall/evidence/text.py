"""The text of an evidence item, for global search (CORE-007, M2.9).

Kept on `evidence.item.text_content`; Postgres builds the `text_extracted` index from it. Plain
text (OCR output, notes, uploads) is taken as it is; WebVTT transcripts lose their header, cue
timings and settings; HTML (page captures) keeps its visible text (title included). The blob never changes.
"""

from __future__ import annotations

import re
from html.parser import HTMLParser

# Larger text is cut here; the tsvector built from it has its own, lower cap (migration 0005).
MAX_TEXT_BYTES = 2 * 1024 * 1024
MAX_TEXT_CHARS = 1_000_000

_VTT_TIMING = re.compile(r"^\s*(\d{1,2}:)?\d{2}:\d{2}[.,]\d{3}\s+-->\s+")
_SKIP_HTML = {"script", "style", "noscript", "template", "svg"}
_BLOCK_HTML = {
    "p", "div", "br", "li", "tr", "td", "th", "h1", "h2", "h3", "h4", "h5", "h6",
    "section", "article", "header", "footer", "blockquote", "pre", "title", "dt", "dd",
}  # fmt: skip


def is_text_mime(mime: str) -> bool:
    return mime.startswith("text/") or mime == "application/xhtml+xml"


def searchable_text(mime: str, data: bytes) -> str | None:
    """The words to index for evidence of this type, or None when it carries no text."""
    if not is_text_mime(mime) or len(data) > MAX_TEXT_BYTES or b"\x00" in data[:8192]:
        return None
    text = data.decode("utf-8", errors="replace").lstrip("\ufeff")
    if mime == "text/vtt" or text.startswith("WEBVTT"):
        text = vtt_text(text)
    elif mime in ("text/html", "application/xhtml+xml"):
        text = html_text(text)
    text = _tidy(text)[:MAX_TEXT_CHARS]
    return text or None


def vtt_text(vtt: str) -> str:
    """The spoken words of a WebVTT file, one cue per line."""
    out: list[str] = []
    for block in re.split(r"\r?\n\s*\r?\n", vtt):
        lines = block.strip().splitlines()
        if not lines or lines[0].startswith(("WEBVTT", "NOTE", "STYLE", "REGION")):
            continue
        timing = next((i for i, line in enumerate(lines) if _VTT_TIMING.match(line)), None)
        if timing is None:
            continue
        words = " ".join(line.strip() for line in lines[timing + 1 :] if line.strip())
        if words:
            out.append(re.sub(r"<[^>]+>", "", words))
    return "\n".join(out)


class _Visible(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.parts: list[str] = []
        self._skip = 0

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag in _SKIP_HTML:
            self._skip += 1
        elif tag in _BLOCK_HTML:
            self.parts.append("\n")
        if tag == "img" and not self._skip:
            alt = dict(attrs).get("alt")
            if alt:
                self.parts.append(f" {alt} ")

    def handle_endtag(self, tag: str) -> None:
        if tag in _SKIP_HTML:
            self._skip = max(0, self._skip - 1)
        elif tag in _BLOCK_HTML:
            self.parts.append("\n")

    def handle_data(self, data: str) -> None:
        if not self._skip:
            self.parts.append(data)


def html_text(html: str) -> str:
    """Visible text of a page: no scripts or styles; images by their alt text."""
    parser = _Visible()
    parser.feed(html)
    parser.close()
    return "".join(parser.parts)


def _tidy(text: str) -> str:
    lines = (re.sub(r"[ \t\f\v\u00a0]+", " ", line).strip() for line in text.splitlines())
    return "\n".join(line for line in lines if line)
