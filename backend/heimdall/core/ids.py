"""ULIDs for all internal records (02 §7)."""

from __future__ import annotations

from ulid import ULID


def new_id() -> str:
    return str(ULID())
