"""core.vault: keys entered in Settings, sealed under HEIMDALL_SECRETS_KEY (ADR-0028, NFR-008)."""

from __future__ import annotations

import base64

import pytest
from pydantic import SecretStr

from heimdall.core.vault import Vault, VaultError, hint, new_master_key

KEY = "sk-ant-api03-" + "x" * 40 + "WXYZ"


def test_nfr008_seal_and_open() -> None:
    box = Vault(SecretStr(new_master_key()))
    sealed = box.seal("anthropic_api_key", KEY)
    assert KEY not in sealed and KEY not in base64.b64decode(sealed).decode(errors="replace")
    assert box.seal("anthropic_api_key", KEY) != sealed  # a fresh nonce each time
    assert box.open("anthropic_api_key", sealed) == KEY


def test_nfr008_a_sealed_value_opens_only_with_its_key_and_name() -> None:
    box = Vault(SecretStr(new_master_key()))
    sealed = box.seal("anthropic_api_key", KEY)
    with pytest.raises(VaultError) as other_key:
        Vault(SecretStr(new_master_key())).open("anthropic_api_key", sealed)
    assert KEY not in str(other_key.value)
    with pytest.raises(VaultError):
        box.open("other_name", sealed)
    with pytest.raises(VaultError):
        box.open("anthropic_api_key", "not base64!")


def test_nfr008_master_key_must_be_set_and_32_bytes() -> None:
    for bad in (
        None,
        SecretStr(""),
        SecretStr("short"),
        SecretStr(base64.urlsafe_b64encode(b"x" * 16).decode()),
    ):
        with pytest.raises(VaultError):
            Vault(bad)
    master = new_master_key()
    assert Vault(SecretStr(master)).key_id == Vault(SecretStr(master)).key_id
    assert Vault(SecretStr(master)).key_id != Vault(SecretStr(new_master_key())).key_id
    assert master not in Vault(SecretStr(master)).key_id


def test_hint_shows_only_the_end_of_a_long_value() -> None:
    assert hint(KEY) == "WXYZ"
    assert hint("short") == ""
