"""Global search over entities, notes, evidence text and job results (CORE-007, MV-016, AI-005)."""

from __future__ import annotations

from typing import Any

import pytest
from sqlalchemy import select, update

from heimdall.cases.models import Note
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.ids import new_id
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.models import EvidenceItem
from heimdall.evidence.service import Provenance, capture_bytes, index_text, tombstone_delete
from heimdall.graph.models import Entity, Statement
from heimdall.graph.service import Source, retract_statement, write_entity
from heimdall.jobs.models import AdapterRun, Job, RunResult
from heimdall.search.service import search
from tests.integration.helpers import PNG, make_case

VTT = (
    "WEBVTT\n\n"
    "00:00:01.000 --> 00:00:03.500\nThe tugs were running late at the grain terminal.\n\n"
    "00:00:04.000 --> 00:00:06.000\nSmoke over berth seven.\n"
)
OCR = "ПОРТ ОДЕСА\nGrain Terminal 3\nميناء"  # noqa: RUF001


@pytest.fixture
def store(settings: Settings) -> FilesystemBlobStore:
    return FilesystemBlobStore(settings.evidence_dir)


async def _derived(
    db: Database, store: FilesystemBlobStore, case_id: str, data: bytes, op: str, name: str
) -> str:
    async with db.session() as s, s.begin():
        image = await capture_bytes(
            s, store, case_id=case_id, data=PNG, provenance=Provenance(origin="upload", actor="operator")
        )
        ref = await capture_bytes(
            s,
            store,
            case_id=case_id,
            data=data,
            provenance=Provenance(
                origin="derived",
                actor=f"adapter:media_{op}",
                adapter=f"media_{op}",
                original_name=name,
                derived_from_sha256=image.sha256,
                transform={"op": op},
            ),
        )
    return ref.sha256


async def _result(db: Database, case_id: str, adapter: str, kind: str, payload: dict[str, Any]) -> str:
    job_id, run_id, result_id = new_id(), new_id(), new_id()
    async with db.session() as s, s.begin():
        s.add(Job(id=job_id, case_id=case_id, input={}, status="succeeded"))
        await s.flush()
        s.add(
            AdapterRun(
                id=run_id,
                job_id=job_id,
                adapter=adapter,
                adapter_version="1.0.0",
                config_hash="0" * 64,
                input={},
                queue="default",
                status="succeeded",
            )
        )
        await s.flush()
        s.add(RunResult(id=result_id, run_id=run_id, kind=kind, payload=payload))
    return result_id


async def _search(db: Database, q: str, **kw: Any) -> list[tuple[str, str]]:
    async with db.session() as s:
        page = await search(s, q, **kw)
    return [(h.kind, h.title) for h in page.items]


async def test_core007_finds_notes_ocr_transcripts_and_results(
    db: Database, store: FilesystemBlobStore
) -> None:
    case_id = await make_case(db, "Harbour fire")
    other = await make_case(db, "Unrelated")
    async with db.session() as s, s.begin():
        s.add(
            Note(id=new_id(), case_id=case_id, body_md="# Berth 7\n\nCrane signage near the grain terminal.")
        )
        s.add(Note(id=new_id(), case_id=other, body_md="A terminal in another case."))
    ocr = await _derived(db, store, case_id, OCR.encode(), "ocr", "frame.ocr.txt")
    vtt = await _derived(db, store, case_id, VTT.encode(), "transcribe", "clip.vtt")
    await _result(
        db,
        case_id,
        "revimg_yandex",
        "RevImgHit",
        {"title": "Fire at the grain terminal", "page_url": "https://news.example/fire", "rank": 1},
    )
    # OCR results carry the same text as the OCR evidence: found once, as evidence.
    await _result(db, case_id, "media_ocr", "OcrText", {"text": "Grain Terminal 3", "lines": []})

    async with db.session() as s:
        page = await search(s, "grain terminal", case_id=case_id)
    hits = {(h.kind, h.id) for h in page.items}
    assert {k for k, _ in hits} == {"note", "evidence", "result"}
    assert ("evidence", ocr) in hits and ("evidence", vtt) in hits
    assert len(page.items) == 4 and all(h.case_title == "Harbour fire" for h in page.items)
    note = next(h for h in page.items if h.kind == "note")
    assert note.title == "Berth 7"
    assert [p.text.lower() for p in note.snippet if p.match] == ["grain", "terminal"]
    transcript = next(h for h in page.items if h.id == vtt)
    assert transcript.detail["op"] == "transcribe" and transcript.title == "clip.vtt"
    assert "-->" not in "".join(p.text for p in transcript.snippet)
    result = next(h for h in page.items if h.kind == "result")
    assert result.title == "RevImgHit" and result.detail["adapter"] == "revimg_yandex"
    assert result.detail["job_id"] and result.detail["run_id"]

    # Across cases unless filtered; by kind when asked.
    assert ("note", "A terminal in another case.") in await _search(db, "terminal")
    assert await _search(db, "terminal", case_id=case_id, kinds=["note"]) == [("note", "Berth 7")]
    assert {k for k, _ in await _search(db, "terminal", case_id=case_id, kinds=["evidence"])} == {"evidence"}
    assert {k for k, _ in await _search(db, "terminal", case_id=case_id, kinds=["result"])} == {"result"}


async def test_core007_words_as_written_and_stemmed(db: Database, store: FilesystemBlobStore) -> None:
    case_id = await make_case(db)
    await _derived(db, store, case_id, OCR.encode(), "ocr", "frame.ocr.txt")
    await _derived(db, store, case_id, VTT.encode(), "transcribe", "clip.vtt")
    # MV-016: Cyrillic and Arabic OCR text is found in any letter case.
    assert await _search(db, "одеса") == [("evidence", "frame.ocr.txt")]
    assert await _search(db, "ميناء") == [("evidence", "frame.ocr.txt")]
    # AI-005: English is stemmed, so "run" finds "running" in the transcript.
    assert await _search(db, "run") == [("evidence", "clip.vtt")]
    assert await _search(db, '"berth seven"') == [("evidence", "clip.vtt")]
    assert await _search(db, "terminal -smoke") == [("evidence", "frame.ocr.txt")]
    assert await _search(db, "!!!") == []


async def test_core007_tombstoned_evidence_is_not_found(db: Database, store: FilesystemBlobStore) -> None:
    case_id = await make_case(db)
    sha = await _derived(db, store, case_id, OCR.encode(), "ocr", "frame.ocr.txt")
    async with db.session() as s, s.begin():
        await tombstone_delete(s, store, sha256=sha, case_id=case_id, reason="wrong frame")
    assert await _search(db, "terminal") == []


async def test_core007_pages(db: Database) -> None:
    case_id = await make_case(db)
    async with db.session() as s, s.begin():
        for i in range(5):
            s.add(Note(id=new_id(), case_id=case_id, body_md=f"Vessel sighting {i}"))
    seen: list[str] = []
    offset: int | None = 0
    while offset is not None:
        async with db.session() as s:
            page = await search(s, "vessel", limit=2, offset=offset)
        seen += [h.id for h in page.items]
        offset = page.next_offset
    assert len(seen) == 5 and len(set(seen)) == 5


async def test_core007_reindex_fills_text_of_older_evidence(db: Database, store: FilesystemBlobStore) -> None:
    case_id = await make_case(db)
    await _derived(db, store, case_id, VTT.encode(), "transcribe", "clip.vtt")
    async with db.session() as s, s.begin():  # as captured before M2.9
        await s.execute(update(EvidenceItem).values(text_content=None))
    assert await _search(db, "tugs") == []
    async with db.session() as s, s.begin():
        assert await index_text(s, store) == 1  # the transcript; images are not looked at
    async with db.session() as s, s.begin():
        assert await index_text(s, store) == 0
    assert await _search(db, "tugs") == [("evidence", "clip.vtt")]


OPERATOR = Source(origin="operator", actor="operator")
AI = Source(
    origin="ai", actor="adapter:ai_extract", adapter="ai_extract", confidence=0.7, ai_status="proposed"
)


async def test_core007_finds_entities_by_their_live_statements(db: Database) -> None:
    case_id = await make_case(db, "Harbour fire")
    async with db.session() as s, s.begin():
        tug = await write_entity(
            s,
            case_id=case_id,
            schema="Vessel",
            props={"name": "Grain Runner", "imoNumber": "IMO 9074729", "notes": "Seen at the grain terminal"},
            source=OPERATOR,
        )
        # An AI proposal waiting for the operator is not searchable (AI-001).
        await write_entity(s, case_id=case_id, schema="Person", props={"name": "Grain Proposal"}, source=AI)
        page = await write_entity(
            s,
            case_id=case_id,
            schema="HdWebResult",
            props={"canonicalUrl": "https://news.example/fire", "title": "Fire at the terminal"},
            source=OPERATOR,
        )
    hits = await _search(db, "grain", case_id=case_id)
    assert hits == [("entity", "Grain Runner")]
    async with db.session() as s:
        found = (await search(s, "grain terminal", case_id=case_id, kinds=["entity"])).items
    assert [h.id for h in found] == [tug.entity.id] and found[0].detail == {"entity_schema": "Vessel"}
    # The snippet is the entity's values that match: here its notes, not its name.
    assert "".join(p.text for p in found[0].snippet) == "Seen at the grain terminal"
    assert set(await _search(db, "terminal", case_id=case_id, kinds=["entity"])) == {
        ("entity", "Grain Runner"),
        ("entity", "Fire at the terminal"),
    }

    # Retracted values and merged entities are not found; entity references are never indexed.
    async with db.session() as s, s.begin():
        title = await s.scalar(
            select(Statement.id).where(Statement.entity_id == page.entity.id, Statement.prop == "title")
        )
        assert title is not None
        await retract_statement(s, title)
    assert ("entity", "https://news.example/fire") not in await _search(db, "fire", case_id=case_id)
    async with db.session() as s, s.begin():
        await s.execute(update(Entity).where(Entity.id == tug.entity.id).values(merged_into=page.entity.id))
    assert await _search(db, "grain", case_id=case_id) == []
    assert await _search(db, page.entity.id, case_id=case_id) == []
