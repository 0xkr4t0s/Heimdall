"""Fusion end to end (M1.9, MV-004/005, 06 §5): engine runs → thumbnail runs in the same job →
GET /api/fusion groups by page and by thumbnail pHash → GET /api/thumbs serves the case's copy."""

from __future__ import annotations

import io
from collections.abc import AsyncIterator
from typing import Any

import httpx
import pytest
from fastapi import FastAPI
from PIL import Image
from pydantic import BaseModel, Field
from sqlalchemy import select

from heimdall.adapters.base import Adapter, RunContext, RunSummary
from heimdall.adapters.demo_echo import DemoEcho
from heimdall.adapters.media_thumbs.adapter import MediaThumbs, Skip
from heimdall.adapters.registry import Registry
from heimdall.api.app import create_app
from heimdall.api.state import AppState
from heimdall.auth.service import create_operator
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.models import EvidenceItem
from heimdall.evidence.service import Provenance, capture_bytes
from heimdall.fusion.hits import RevImgHit
from heimdall.jobs.models import AdapterRun
from heimdall.jobs.runner import Deps
from tests.integration.helpers import InlineEnqueuer, make_case
from tests.integration.test_api import PASSWORD, Api
from tests.integration.test_jobs import wait_for

CDN = "https://avatars.example-cdn.net/i?id="
F1, F2 = "a" * 64, "b" * 64


def picture(flip: bool, size: tuple[int, int] = (64, 48)) -> bytes:
    """A smooth pattern, or its mirror image (they hash far apart); a resized copy keeps its pHash."""
    img = Image.new("L", (64, 48))
    img.putdata([(x * x + 3 * y * y + 40 * x) % 256 for y in range(48) for x in range(64)])
    if flip:
        img = img.transpose(Image.Transpose.FLIP_LEFT_RIGHT)
    out = io.BytesIO()
    img.resize(size, Image.Resampling.LANCZOS).save(out, format="PNG")
    return out.getvalue()


# The same picture at two sizes (one pHash), and a different one.
CDN_FILES = {
    f"{CDN}left": picture(False),
    f"{CDN}left-small": picture(False, (48, 36)),
    f"{CDN}right": picture(True),
}


class EngineInput(BaseModel):
    image_sha256: str
    max_results: int = Field(default=50)


class FakeEngine(Adapter):
    """A reverse-image engine that answers from a script instead of a browser."""

    meta = DemoEcho.meta.model_copy(
        update={"name": "revimg_fake", "source_key": "revimg_fake", "kind": "api"}, deep=True
    )
    Input = EngineInput
    Result = RevImgHit
    capture_pages = False  # capture a results page per frame and cite it on the hits, as engines do

    async def run(self, ctx: RunContext, inp: EngineInput) -> RunSummary:
        frame = inp.image_sha256
        extra: dict[str, Any] = {}
        if self.capture_pages:
            page = await ctx.capture(
                f"<html>results for {frame}</html>".encode(), mime="text/html", original_name="results.html"
            )
            extra["evidence_sha256"] = page.sha256
        rows: list[dict[str, Any]] = [
            # both frames find the story
            {"page_url": "https://news.example.com/story?utm_source=x", "thumb_url": f"{CDN}left"},
            # another page with the same picture, smaller: merges with the story by pHash
            {"page_url": "https://mirror.example.net/copy", "thumb_url": f"{CDN}left-small"},
        ]
        if frame == F1:
            rows.append({"page_url": "https://other.example.org/", "thumb_url": f"{CDN}right"})
        for rank, row in enumerate(rows, start=1):
            await ctx.result(
                RevImgHit.make(
                    engine="fake", frame_sha256=frame, rank=rank, match_type="unknown", extra=extra, **row
                )
            )
        return RunSummary(results=len(rows))


class ScriptedThumbs(MediaThumbs):
    """media_thumbs with the CDN answered from CDN_FILES (no network in CI)."""

    async def _get(self, ctx: RunContext, url: str) -> bytes:
        if url not in CDN_FILES:
            raise Skip("HTTP 404")
        return CDN_FILES[url]


@pytest.fixture
def routes(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HEIMDALL_EGRESS__ROUTES", '{"direct":{}, "vpn":{}}')


@pytest.fixture
async def api(routes: None, settings: Settings, db: Database, redis: Any) -> AsyncIterator[Api]:
    async with db.session() as s, s.begin():
        new = await create_operator(s, username="operator", password=PASSWORD)
    enqueuer = InlineEnqueuer()
    registry = Registry([FakeEngine(), ScriptedThumbs()], environ={})
    app: FastAPI = create_app(settings, registry=registry, enqueuer=enqueuer)
    async with app.router.lifespan_context(app):
        state: AppState = app.state.heimdall
        enqueuer.deps = Deps(state.db, state.redis, state.store, state.registry, settings, enqueuer)
        transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
        async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as client:
            a = Api(client, new.totp_secret)
            assert (await a.login()).status_code == 200
            a.deps = enqueuer.deps  # type: ignore[attr-defined]
            yield a
        await enqueuer.drain()


async def search(api: Api, case_id: str) -> str:
    r = await api.post(
        f"/api/cases/{case_id}/jobs",
        json={
            "adapters": ["revimg_fake"],
            "input": {},
            "each": [{"image_sha256": F1}, {"image_sha256": F2}],
            "recipe": "reverse_video_search",
        },
    )
    assert r.status_code == 202, r.text
    return r.json()["job_id"]


async def test_mv004_engine_runs_add_thumbnail_runs_and_fusion_merges_by_page_and_phash(
    api: Api, db: Database
) -> None:
    deps: Deps = api.deps  # type: ignore[attr-defined]
    case_id = await make_case(db)
    job_id = await search(api, case_id)
    job = await wait_for(deps, job_id, {"succeeded", "partial", "failed"})
    assert job.status == "succeeded"

    thumb_runs = [r for r in job.runs if r.adapter == "media_thumbs"]
    asked = [u for r in thumb_runs for u in r.input["urls"]]
    assert sorted(asked) == sorted(CDN_FILES)  # every thumbnail once, though both frames listed two
    async with db.session() as s:
        items = (await s.scalars(select(EvidenceItem).where(EvidenceItem.case_id == case_id))).all()
    assert {i.source_url for i in items} == set(CDN_FILES)
    assert all(i.phash for i in items)

    r = await api.client.get(f"/api/fusion/{job_id}")
    assert r.status_code == 200, r.text
    body = r.json()
    assert body["hits"] == 5 and body["thumbnails_pending"] is False
    assert body["weights"]["engine_weight"] == 2.0
    groups = body["groups"]
    assert [g["key"] for g in groups] == ["https://news.example.com/story", "https://other.example.org/"]
    top = groups[0]
    assert top["urls"] == ["https://news.example.com/story", "https://mirror.example.net/copy"]
    assert top["frames"] == [F1, F2]
    assert top["score"]["total"] == 2 * 1 + 1 * 2  # one engine, two frames, no exact match
    assert top["thumb_url"] == f"{CDN}left" and top["thumb_sha256"]

    thumb = await api.client.get("/api/thumbs", params={"case_id": case_id, "url": top["thumb_url"]})
    assert thumb.status_code == 200
    assert thumb.content == CDN_FILES[f"{CDN}left"]
    assert thumb.headers["content-type"] == "image/png"
    assert "sandbox" in thumb.headers["content-security-policy"]
    assert thumb.headers["cache-control"].startswith("private")


async def test_06_thumbnail_proxy_serves_only_the_case_copy(api: Api, db: Database) -> None:
    deps: Deps = api.deps  # type: ignore[attr-defined]
    case_id = await make_case(db)
    other_case = await make_case(db, "Other")
    job_id = await search(api, case_id)
    await wait_for(deps, job_id, {"succeeded"})

    unknown = await api.client.get("/api/thumbs", params={"case_id": case_id, "url": f"{CDN}never"})
    assert unknown.status_code == 404
    elsewhere = await api.client.get("/api/thumbs", params={"case_id": other_case, "url": f"{CDN}left"})
    assert elsewhere.status_code == 404
    assert (await api.client.get("/api/fusion/01NOTAJOB0000000000000000")).status_code == 404


async def test_thumbnails_the_case_already_has_are_not_fetched_again(api: Api, db: Database) -> None:
    deps: Deps = api.deps  # type: ignore[attr-defined]
    case_id = await make_case(db)
    await wait_for(deps, await search(api, case_id), {"succeeded"})
    second = await wait_for(deps, await search(api, case_id), {"succeeded"})
    assert [r for r in second.runs if r.adapter == "media_thumbs"] == []
    r = (await api.client.get(f"/api/fusion/{second.id}")).json()
    assert r["groups"][0]["thumb_sha256"]  # served from the first search's copies


async def test_thumbnail_runs_respect_the_adapter_switch(api: Api, db: Database) -> None:
    deps: Deps = api.deps  # type: ignore[attr-defined]
    off = await api.patch("/api/adapters/media_thumbs", json={"enabled": False})
    assert off.status_code == 200, off.text
    case_id = await make_case(db)
    job = await wait_for(deps, await search(api, case_id), {"succeeded"})
    async with db.session() as s:
        runs = (await s.scalars(select(AdapterRun.adapter).where(AdapterRun.job_id == job.id))).all()
    assert set(runs) == {"revimg_fake"}
    body = (await api.client.get(f"/api/fusion/{job.id}")).json()
    assert len(body["groups"]) == 3  # without thumbnails, grouping is by page only


async def test_mv004_thumbnails_with_the_same_bytes_at_two_urls(
    api: Api, db: Database, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The mirror's thumbnail URL serves the story's exact bytes: one evidence row, two URLs.
    monkeypatch.setitem(CDN_FILES, f"{CDN}left-small", CDN_FILES[f"{CDN}left"])
    deps: Deps = api.deps  # type: ignore[attr-defined]
    case_id = await make_case(db)
    job_id = await search(api, case_id)
    assert (await wait_for(deps, job_id, {"succeeded", "partial", "failed"})).status == "succeeded"

    for url in (f"{CDN}left", f"{CDN}left-small"):
        thumb = await api.client.get("/api/thumbs", params={"case_id": case_id, "url": url})
        assert thumb.status_code == 200, url
        assert thumb.content == CDN_FILES[f"{CDN}left"]
    groups = (await api.client.get(f"/api/fusion/{job_id}")).json()["groups"]
    assert groups[0]["urls"] == ["https://news.example.com/story", "https://mirror.example.net/copy"]
    # A second search fetches nothing again, though only one URL is the row's source_url.
    second = await wait_for(deps, await search(api, case_id), {"succeeded"})
    assert [r for r in second.runs if r.adapter == "media_thumbs"] == []


async def test_mv009_add_to_graph_promotes_each_page_with_its_hits_as_provenance(
    api: Api, db: Database, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(FakeEngine, "capture_pages", True)
    deps: Deps = api.deps  # type: ignore[attr-defined]
    case_id = await make_case(db)
    job = await wait_for(deps, await search(api, case_id), {"succeeded"})
    top = (await api.client.get(f"/api/fusion/{job.id}")).json()["groups"][0]
    assert top["entity_ids"] == []

    r = await api.post(f"/api/fusion/{job.id}/graph", json={"key": top["key"]})
    assert r.status_code == 200, r.text
    entities = r.json()["entities"]
    assert [e["caption"] for e in entities] == top["urls"]  # one HdWebResult per page, best first
    assert all(e["created"] for e in entities)

    story = (await api.client.get(f"/api/entities/{entities[0]['id']}")).json()
    assert story["schema"] == "HdWebResult"
    assert story["properties"]["canonicalUrl"] == ["https://news.example.com/story"]
    assert story["properties"]["url"] == ["https://news.example.com/story?utm_source=x"]
    assert story["properties"]["engines"] == ["fake"]
    assert story["properties"]["domain"] == ["example.com"]
    assert story["properties"]["thumbnailPhash"]
    engine_runs = {r.id for r in job.runs if r.adapter == "revimg_fake"}
    hit_statements = [st for st in story["statements"] if st["adapter"] == "revimg_fake"]
    # Both frames' searches found it: each hit cites its own run and the results page it came from.
    assert {st["run_id"] for st in hit_statements} == engine_runs
    async with db.session() as s:
        pages = {
            i.run_id: i.sha256
            for i in await s.scalars(select(EvidenceItem).where(EvidenceItem.original_name == "results.html"))
        }
    assert {(st["run_id"], st["evidence_sha256"]) for st in hit_statements} == set(pages.items())
    assert all(st["origin"] == "adapter" and st["confidence"] == 1.0 for st in hit_statements)
    (phash,) = [st for st in story["statements"] if st["prop"] == "thumbnailPhash"]
    assert phash["adapter"] == "media_thumbs" and phash["evidence_sha256"] == top["thumb_sha256"]
    assert phash["run_id"] in {r.id for r in job.runs if r.adapter == "media_thumbs"}

    again = (await api.client.get(f"/api/fusion/{job.id}")).json()["groups"]
    assert again[0]["entity_ids"] == [e["id"] for e in entities]
    assert again[1]["entity_ids"] == []

    repeat = await api.post(f"/api/fusion/{job.id}/graph", json={"key": top["key"]})
    assert [e["created"] for e in repeat.json()["entities"]] == [False, False]
    after = (await api.client.get(f"/api/entities/{entities[0]['id']}")).json()
    assert len(after["statements"]) == len(story["statements"])  # seen again, nothing added

    missing = await api.post(f"/api/fusion/{job.id}/graph", json={"key": "https://nowhere.example/"})
    assert missing.status_code == 404


async def test_mv009_thumbnail_phash_cites_the_media_thumbs_run_when_the_case_held_the_bytes(
    api: Api, db: Database, settings: Settings
) -> None:
    # The operator uploaded the picture first, so the evidence row carries the upload's provenance.
    deps: Deps = api.deps  # type: ignore[attr-defined]
    case_id = await make_case(db)
    async with db.session() as s, s.begin():
        upload = await capture_bytes(
            s,
            FilesystemBlobStore(settings.evidence_dir),
            case_id=case_id,
            data=CDN_FILES[f"{CDN}left"],
            provenance=Provenance(origin="upload", actor="operator"),
        )
    job = await wait_for(deps, await search(api, case_id), {"succeeded"})
    top = (await api.client.get(f"/api/fusion/{job.id}")).json()["groups"][0]
    assert top["thumb_sha256"] == upload.sha256

    r = await api.post(f"/api/fusion/{job.id}/graph", json={"key": top["key"]})
    story = (await api.client.get(f"/api/entities/{r.json()['entities'][0]['id']}")).json()
    phash = [st for st in story["statements"] if st["prop"] == "thumbnailPhash"]
    thumb_runs = {r.id for r in job.runs if r.adapter == "media_thumbs"}
    assert phash and all(st["run_id"] in thumb_runs for st in phash)
