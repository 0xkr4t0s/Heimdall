from __future__ import annotations

from pathlib import Path

from pydantic import BaseModel


class EvidenceRef(BaseModel):
    """What adapters and the API get back from a capture."""

    sha256: str
    case_id: str
    size: int
    mime: str
    phash: str | None = None  # images only: 64-bit perceptual hash, 16 hex digits (03 §4)


class EvidenceFile(BaseModel):
    """An existing evidence item an adapter reads (e.g. an uploaded video). `path` is read-only."""

    ref: EvidenceRef
    path: Path
    origin: str
    source_url: str | None = None
    original_name: str | None = None
