"""core.setting: small key/value store for operator settings (adapter overrides, canary state)."""

from __future__ import annotations

from typing import Any

from sqlalchemy import String
from sqlalchemy.orm import Mapped, mapped_column

from heimdall.core.db import Base


class Setting(Base):
    __tablename__ = "setting"
    __table_args__ = {"schema": "core"}

    key: Mapped[str] = mapped_column(String(200), primary_key=True)
    value: Mapped[dict[str, Any]]
