from __future__ import annotations

from pydantic import BaseModel


class EvidenceRef(BaseModel):
    """What adapters and the API get back from a capture."""

    sha256: str
    case_id: str
    size: int
    mime: str
