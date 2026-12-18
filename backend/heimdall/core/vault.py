"""Keys the operator enters in Settings, encrypted at rest in core.setting (ADR-0028, NFR-008).

Each value is sealed with AES-256-GCM under `HEIMDALL_SECRETS_KEY`, which lives in the environment,
never in the database: a dump or backup of the database alone doesn't reveal a stored key. The
secret's name is the associated data, so a sealed value can't be moved to another name. Nothing
here returns a value to the API; callers outside the provider layer only see `StoredInfo`.
"""

from __future__ import annotations

import base64
import binascii
import hashlib
import os
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import UTC, datetime
from typing import Any

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from pydantic import SecretStr
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.core.models import Setting

ANTHROPIC_API_KEY = "anthropic_api_key"
_NONCE = 12
_HINT = 4  # trailing characters shown in Settings


class VaultError(Exception):
    """No usable `HEIMDALL_SECRETS_KEY`, or a stored value it can't open. The message names no value."""


@dataclass(frozen=True)
class StoredInfo:
    hint: str  # the last few characters, for recognising the key
    updated_at: datetime | None
    readable: bool  # False when it was sealed under a different HEIMDALL_SECRETS_KEY


def new_master_key() -> str:
    return base64.urlsafe_b64encode(os.urandom(32)).decode()


def setting_key(name: str) -> str:
    return f"secret:{name}"


class Vault:
    def __init__(self, master: SecretStr | None) -> None:
        raw = master.get_secret_value().strip() if master is not None else ""
        if not raw:
            raise VaultError("HEIMDALL_SECRETS_KEY is not set; run `heimdall secrets-key` to make one")
        try:
            key = base64.urlsafe_b64decode(raw)
        except (binascii.Error, ValueError):
            key = b""
        if len(key) != 32:
            raise VaultError("HEIMDALL_SECRETS_KEY must be 32 bytes, base64 (`heimdall secrets-key`)")
        self._aead = AESGCM(key)
        # Tells which master key sealed a value without revealing it.
        self.key_id = hashlib.sha256(b"heimdall-vault\0" + key).hexdigest()[:16]

    def seal(self, name: str, value: str) -> str:
        nonce = os.urandom(_NONCE)
        sealed = self._aead.encrypt(nonce, value.encode(), name.encode())
        return base64.b64encode(nonce + sealed).decode()

    def open(self, name: str, sealed: str) -> str:
        try:
            blob = base64.b64decode(sealed)
            return self._aead.decrypt(blob[:_NONCE], blob[_NONCE:], name.encode()).decode()
        except (InvalidTag, binascii.Error, ValueError) as exc:
            raise VaultError(
                f"the stored {name} can't be decrypted with this HEIMDALL_SECRETS_KEY; enter it again"
            ) from exc


def hint(value: str) -> str:
    return value[-_HINT:] if len(value) > 2 * _HINT else ""


async def put(session: AsyncSession, vault: Vault, name: str, value: str) -> StoredInfo:
    now = datetime.now(UTC)
    stored = {
        "sealed": vault.seal(name, value),
        "key_id": vault.key_id,
        "hint": hint(value),
        "updated_at": now.isoformat(),
    }
    row = await session.get(Setting, setting_key(name))
    if row is None:
        session.add(Setting(key=setting_key(name), value=stored))
    else:
        row.value = stored
    await session.flush()
    return StoredInfo(hint=stored["hint"], updated_at=now, readable=True)


async def clear(session: AsyncSession, name: str) -> bool:
    row = await session.get(Setting, setting_key(name))
    if row is None:
        return False
    await session.delete(row)
    await session.flush()
    return True


def _open_row(master: SecretStr | None, name: str, value: Mapping[str, Any]) -> str:
    sealed = value.get("sealed")
    if not isinstance(sealed, str):
        raise VaultError(f"the stored {name} is damaged; enter it again")
    return Vault(master).open(name, sealed)


async def info(session: AsyncSession, master: SecretStr | None, name: str) -> StoredInfo | None:
    """What Settings may show about a stored key: never the value. Readable means it decrypts now."""
    row = await session.get(Setting, setting_key(name))
    if row is None:
        return None
    try:
        _open_row(master, name, row.value)
        readable = True
    except VaultError:
        readable = False
    try:
        updated_at = datetime.fromisoformat(str(row.value.get("updated_at")))
    except ValueError:
        updated_at = None
    return StoredInfo(hint=str(row.value.get("hint", "")), updated_at=updated_at, readable=readable)


async def get(session: AsyncSession, master: SecretStr | None, name: str) -> str | None:
    """The stored value, for the provider layer only. None when nothing is stored."""
    row = await session.get(Setting, setting_key(name))
    if row is None:
        return None
    return _open_row(master, name, row.value)
