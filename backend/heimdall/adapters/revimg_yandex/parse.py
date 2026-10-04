"""Pure parsing for revimg_yandex (04 §3 rule 2): saved Yandex pages → RevImgHit results."""

from __future__ import annotations

from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

from pydantic import ValidationError

from heimdall.adapters.browser_kit import Selectors, extract_items
from heimdall.adapters.revimg_kit import parse_size
from heimdall.fusion.hits import RevImgHit

ENGINE = "yandex"


def sites_url(results_url: str) -> str | None:
    """The "Sites" page (pages that contain the image) for a search-by-image results URL."""
    parts = urlsplit(results_url)
    query = dict(parse_qsl(parts.query, keep_blank_values=True))
    if not query.get("cbir_id"):
        return None
    query["cbir_page"] = "sites"
    return urlunsplit((parts.scheme, parts.netloc, parts.path, urlencode(query), ""))


def _http(url: str | None) -> str | None:
    return url if url and url.startswith(("http://", "https://")) else None


def parse_sites(
    html: str,
    sel: Selectors,
    *,
    frame_sha256: str,
    base_url: str,
    evidence_sha256: str | None = None,
    max_results: int = 50,
) -> list[RevImgHit]:
    """Hits in page order. Rows without a usable page URL are skipped."""
    rows = extract_items(html, sel.at("results.item"), sel.at("results.fields"), base_url=base_url)
    hits: list[RevImgHit] = []
    for row in rows:
        page_url = _http(row["page_url"])
        if page_url is None:
            continue
        width, height = parse_size(row["size"])
        extra = {
            k: v
            for k, v in {"description": row["description"], "evidence_sha256": evidence_sha256}.items()
            if v
        }
        try:
            hit = RevImgHit.make(
                engine=ENGINE,
                frame_sha256=frame_sha256,
                rank=len(hits) + 1,
                page_url=page_url,
                page_title=row["page_title"],
                site_name=row["site_name"],
                image_url=_http(row["image_url"]),
                thumb_url=_http(row["thumb_url"]),
                match_type="unknown",  # "Sites" lists pages with this or a closely similar image
                width=width,
                height=height,
                extra=extra,
            )
        except ValidationError:
            continue
        hits.append(hit)
        if len(hits) >= max_results:
            break
    return hits
