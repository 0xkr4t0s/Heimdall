"""scripts/sanitize_fixture.py (08 §2.5): what a recorded page loses before it becomes a fixture."""

from __future__ import annotations

import importlib.util
from pathlib import Path
from types import ModuleType


def _script() -> ModuleType:
    path = Path(__file__).parents[2] / "scripts" / "sanitize_fixture.py"
    spec = importlib.util.spec_from_file_location("sanitize_fixture", path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SANITIZE = _script()


def test_drops_scripts_state_tracking_and_named_elements() -> None:
    html = (
        "<html><head><script>secret()</script><style>a{}</style></head><body>"
        '<div data-state="{&quot;uid&quot;:1}" onclick="x()" ping="/url?ved=1">'
        '<a href="/r?reqid=123-abc&amp;q=1">r</a><img src="data:image/png;base64,' + "A" * 300 + '"></div>'
        "<footer>Auckland</footer></body></html>"
    )
    out = SANITIZE.sanitize(html, ["footer"])
    assert "secret()" not in out and "a{}" not in out and "Auckland" not in out
    assert "data-state" not in out and "onclick" not in out and "ping=" not in out
    assert "reqid=REDACTED" in out and "q=1" in out
    assert "A" * 300 not in out and SANITIZE.PIXEL in out


def test_a_scrubbed_value_never_swallows_markup() -> None:
    """Regression: a session parameter at the end of <title> ate `</title></head>`, which put the
    whole page inside the title (2026-10-04, Google's "unusual traffic" page)."""
    html = (
        "<html><head><title>https://g.example/s?q=1&sei=abc123</title></head><body><p>Shown</p></body></html>"
    )
    out = SANITIZE.sanitize(html, [])
    assert "sei=REDACTED</title>" in out and "<p>Shown</p>" in out


def test_keep_trims_long_result_lists() -> None:
    html = "<ul>" + "".join(f"<li class=r>{i}</li>" for i in range(10)) + "</ul>"
    out = SANITIZE.sanitize(html, [], ("li.r", 3))
    assert out.count('class="r"') == 3
