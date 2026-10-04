"""03 §3 normalisation table: the URL row (08 §3 Graph). Other rows arrive with M2.1."""

from __future__ import annotations

import pytest

from heimdall.graph.normalize import canonical_url


@pytest.mark.parametrize(
    ("raw", "canonical"),
    [
        ("HTTPS://Example.COM/Path", "https://example.com/Path"),  # scheme and host only
        ("https://example.com:443/a", "https://example.com/a"),  # default port
        ("http://example.com:80/", "http://example.com/"),
        ("https://example.com:8443/a", "https://example.com:8443/a"),  # other ports stay
        ("https://example.com/a#section", "https://example.com/a"),  # fragment
        (
            "https://example.com/a?utm_source=x&utm_Medium=y&b=2&fbclid=1&gclid=2&igshid=3&si=4&a=1",
            "https://example.com/a?a=1&b=2",
        ),  # tracking params, sorted query
        ("https://example.com/a/", "https://example.com/a"),  # trailing slash...
        ("https://example.com/", "https://example.com/"),  # ...except on the root
        ("https://example.com", "https://example.com/"),
        ("https://bücher.example/x", "https://xn--bcher-kva.example/x"),  # IDNA
        ("https://example.com./x", "https://example.com/x"),  # trailing dot
        ("https://example.com/s?q=a+b&empty=", "https://example.com/s?empty=&q=a+b"),
        ("  https://example.com/a  ", "https://example.com/a"),
        ("mailto:someone@example.com", "mailto:someone@example.com"),  # not http(s): unchanged
    ],
)
def test_graph_url_normalisation(raw: str, canonical: str) -> None:
    assert canonical_url(raw) == canonical
    assert canonical_url(canonical) == canonical  # idempotent
