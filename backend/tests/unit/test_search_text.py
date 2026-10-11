"""Text taken from evidence for global search, and snippet segments (CORE-007, M2.9)."""

from __future__ import annotations

from heimdall.evidence.text import MAX_TEXT_BYTES, html_text, searchable_text, vtt_text
from heimdall.search.service import Segment, segments


def test_core007_vtt_keeps_the_words_only() -> None:
    vtt = (
        "WEBVTT\nKind: captions\n\nNOTE made by media_transcribe\n\n"
        "1\n00:00:01.000 --> 00:00:02.500 align:start\n<v Speaker>Hello</v> there\nsecond line\n\n"
        "01:00:03.000 --> 01:00:04.000\nGoodbye\n"
    )
    assert vtt_text(vtt) == "Hello there second line\nGoodbye"
    assert searchable_text("text/plain", vtt.encode()) == "Hello there second line\nGoodbye"


def test_core007_html_keeps_visible_text_and_alt() -> None:
    html = (
        "<html><head><title>Port news</title><style>p{color:red}</style>"
        "<script>var token='x'</script></head><body><h1>Fire</h1><p>At&nbsp;berth&amp;7</p>"
        '<img src="a.png" alt="Smoke plume"><noscript>enable js</noscript></body></html>'
    )
    assert html_text(html).split() == ["Port", "news", "Fire", "At", "berth&7", "Smoke", "plume"]
    assert searchable_text("text/html", html.encode()) == "Port news\nFire\nAt berth&7\nSmoke plume"


def test_core007_only_text_is_indexed() -> None:
    cyrillic = "  Привет,\n\n\tмир  \n"  # noqa: RUF001
    assert searchable_text("text/plain", cyrillic.encode()) == "Привет,\nмир"  # noqa: RUF001
    assert searchable_text("image/png", b"\x89PNG text") is None
    assert searchable_text("text/plain", b"abc\x00def") is None
    assert searchable_text("text/plain", b"a" * (MAX_TEXT_BYTES + 1)) is None
    assert searchable_text("text/plain", b" \n ") is None
    assert searchable_text("text/plain", b"\xff\xfebad utf-8") == "��bad utf-8"


def test_core007_snippet_segments() -> None:
    assert segments("the grain terminal,\n  berth") == [
        Segment("the ", False),
        Segment("grain", True),
        Segment(" ", False),
        Segment("terminal", True),
        Segment(", berth", False),
    ]
    assert segments("") == []
    assert segments("no match") == [Segment("no match", False)]
