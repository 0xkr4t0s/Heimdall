"""MV-014: near-duplicates of a case's images across all evidence, computed in Postgres."""

from __future__ import annotations

from io import BytesIO

import numpy as np
import pytest
from PIL import Image

from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.imaging import distance, phash
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.neardup import find_for_case
from heimdall.evidence.service import Provenance, capture_bytes, tombstone_delete
from tests.integration.helpers import make_case

UPLOAD = Provenance(origin="upload", actor="operator")


@pytest.fixture
def store(settings: Settings) -> FilesystemBlobStore:
    return FilesystemBlobStore(settings.evidence_dir)


def picture(seed: int) -> Image.Image:
    """Smooth random blobs: a stand-in photo whose pHash survives re-encoding and resizing."""
    rng = np.random.default_rng(seed)
    small = rng.integers(0, 256, (8, 8, 3), dtype=np.uint8)
    return Image.fromarray(small).resize((256, 256), Image.Resampling.BICUBIC)


def encode(img: Image.Image, fmt: str = "PNG", **kw: int) -> bytes:
    buf = BytesIO()
    img.save(buf, fmt, **kw)
    return buf.getvalue()


async def test_mv014_flags_near_duplicates_across_cases(db: Database, store: FilesystemBlobStore) -> None:
    here, other = await make_case(db), await make_case(db)
    original = encode(picture(1))
    recompressed = encode(picture(1).crop((8, 8, 256, 256)), "JPEG", quality=40)  # distance 4
    too_far = encode(picture(1).crop((16, 16, 256, 256)))  # distance 10
    unrelated = encode(picture(2))
    assert 0 < distance(phash(original), phash(recompressed)) <= 6 < distance(phash(original), phash(too_far))
    async with db.session() as s, s.begin():
        a = await capture_bytes(s, store, case_id=here, data=original, provenance=UPLOAD)
        lone = await capture_bytes(s, store, case_id=here, data=unrelated, provenance=UPLOAD)
        await capture_bytes(s, store, case_id=here, data=b"not an image", provenance=UPLOAD)
        same = await capture_bytes(s, store, case_id=other, data=original, provenance=UPLOAD)
        near = await capture_bytes(s, store, case_id=other, data=recompressed, provenance=UPLOAD)
        far = await capture_bytes(s, store, case_id=other, data=too_far, provenance=UPLOAD)
        gone = await capture_bytes(
            s, store, case_id=other, data=encode(picture(1), "JPEG", quality=90), provenance=UPLOAD
        )
        await tombstone_delete(s, store, sha256=gone.sha256, case_id=other, reason="wrong file")

    async with db.session() as s:
        found = await find_for_case(s, here)
        exact_only = await find_for_case(s, here, max_distance=0)
        loose = await find_for_case(s, here, max_distance=10)
        from_other = await find_for_case(s, other)

    assert [g.sha256 for g in found] == [a.sha256]  # the unrelated image and the text file are not flagged
    group = found[0]
    assert group.total == 2
    assert {(m.sha256, m.case_id, m.distance) for m in group.matches} == {
        (same.sha256, other, 0),  # the same bytes in another case
        (near.sha256, other, distance(phash(original), phash(recompressed))),
    }
    assert [len(g.matches) for g in exact_only] == [1]
    assert far.sha256 in {m.sha256 for g in loose for m in g.matches}
    # Matches inside the same case count too; deleted evidence never matches or is flagged.
    by_item = {g.sha256: {m.sha256 for m in g.matches} for g in from_other}
    assert by_item == {same.sha256: {a.sha256, near.sha256}, near.sha256: {a.sha256, same.sha256}}
    assert far.sha256 not in by_item
    assert lone.sha256 not in by_item


async def test_mv014_keeps_the_closest_matches(db: Database, store: FilesystemBlobStore) -> None:
    case_id = await make_case(db)
    copies = [encode(picture(3).crop((i, i, 256, 256))) for i in range(4)]
    async with db.session() as s, s.begin():
        for data in copies:
            await capture_bytes(s, store, case_id=case_id, data=data, provenance=UPLOAD)
    async with db.session() as s:
        found = await find_for_case(s, case_id, per_item=2)
        with pytest.raises(ValueError, match="max_distance"):
            await find_for_case(s, case_id, max_distance=17)
    assert len(found) == 4
    for g in found:
        assert g.total == 3 and len(g.matches) == 2
        assert g.matches[0].distance <= g.matches[1].distance
