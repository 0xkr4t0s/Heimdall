"""Parity fixtures for the `heimdall-cli` crate (card R22), written by the Python command line.

Runs `heimdall.cli` (Typer, through its test runner) over a list of invocations and records what
each printed and its exit code, into `crates/heimdall-cli/tests/fixtures/cli.json`, which
`tests/parity.rs` replays against the Rust commands. The invocations share one scratch database,
in order, so later ones see what earlier ones wrote (the operator, the audit rows, the canary
state); the Rust test runs them in the same order on a scratch database of its own.

The fixture is self-contained: the skill pack, the map directory and the evidence blobs each
scenario needs are in it (as text or base64), with the SQL that seeds the evidence rows, and
paths, URLs and other per-run values appear as `{placeholders}` the Rust test fills in.

What it records per invocation: `exit_code`; `stdout` (with the TOTP secret masked as
`{secret}`); and `error`, the line Click wrote for a usage error (`Error: Invalid value: ...`) or
the message of an exception Python let escape (exit 1). The Rust command must print the same
stdout, exit the same way, and say the same error on its error stream.

Also written: `adapters`, the lines of `heimdall adapters` for every adapter of the reference (the
Rust catalogue must print the same line for each adapter it has), and `summaries`, the line `heimdall map fetch-basemap` prints for a set of manifests
(the fetch itself needs the network, so only its last line is compared).

It needs the Postgres of `deploy/docker-compose.test.yml` and works in a scratch database it
creates and drops. From `backend/`:

    uv run python ../scripts/rust_parity/cli_fixtures.py [--check]

Every value is made up; a rerun writes the same file.
"""

from __future__ import annotations

import asyncio
import base64
import getpass
import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Any

# Click's plain error format (no Rich panels), and nothing from the developer's environment.
os.environ["TYPER_USE_RICH"] = "0"
for name in list(os.environ):
    if name.upper().startswith("HEIMDALL_"):
        del os.environ[name]

from pmtiles.tile import Compression, TileType, zxy_to_tileid  # noqa: E402
from pmtiles.writer import Writer  # noqa: E402
from sqlalchemy import text  # noqa: E402
from sqlalchemy.ext.asyncio import create_async_engine  # noqa: E402
from typer.testing import CliRunner  # noqa: E402

from alembic import command  # noqa: E402
from alembic.config import Config  # noqa: E402
from heimdall import cli  # noqa: E402
from heimdall.core import config as core_config  # noqa: E402
from heimdall.geoint import registry as skills_registry  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-cli" / "tests" / "fixtures" / "cli.json"
ALEMBIC_INI = ROOT / "backend" / "alembic.ini"
SCRATCH = "heimdall_parity_cli"

SUPER_URL = os.environ.get(
    "HEIMDALL_TEST_SUPER_URL", "postgresql+asyncpg://postgres:test-superuser@127.0.0.1:55432/heimdall"
)
OWNER_URL = os.environ.get(
    "HEIMDALL_TEST_OWNER_URL", "postgresql+asyncpg://heimdall:test-owner@127.0.0.1:55432/heimdall"
)
APP_URL = os.environ.get(
    "HEIMDALL_TEST_APP_URL", "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:55432/heimdall"
)
# Nothing listens on port 1 of the loopback address: a database that can't be reached.
DOWN_URL = "postgresql+asyncpg://heimdall_app:test-app@127.0.0.1:1/heimdall"


def scratch(url: str) -> str:
    return url.rsplit("/", 1)[0] + "/" + SCRATCH


async def sql(url: str, statements: list[str], autocommit: bool = False) -> None:
    engine = create_async_engine(url, isolation_level="AUTOCOMMIT" if autocommit else None)
    async with engine.begin() as conn:
        for statement in statements:
            await conn.execute(text(statement))
    await engine.dispose()


async def recreate_database() -> None:
    await sql(
        SUPER_URL,
        [f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)', f'CREATE DATABASE "{SCRATCH}" OWNER heimdall'],
        autocommit=True,
    )
    await sql(
        scratch(SUPER_URL),
        [
            "CREATE EXTENSION IF NOT EXISTS postgis",
            "CREATE EXTENSION IF NOT EXISTS pg_trgm",
            f'REVOKE ALL ON DATABASE "{SCRATCH}" FROM PUBLIC',
            f'GRANT CONNECT ON DATABASE "{SCRATCH}" TO heimdall_app',
        ],
        autocommit=True,
    )


async def drop_database() -> None:
    await sql(SUPER_URL, [f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'], autocommit=True)


# ---------- files the scenarios lay out ----------

SKILL_MD = """---
name: {id}
description: Use when {what} line a road edge; their shape and colours point to a country.
---

# {id}

## Find it
Look at the {what}. Crop with `media_crop`.

## Read it
Compare with `references/table.json`.

## What it implies
`country_in` from the table.

## Confusions
Similar {what} elsewhere.

## When not to trust it
Replaced {what}.

## Sources
- Own notes.
"""

SKILL_TOML = """id = "{id}"
version = "{version}"
clue_types = [{clues}]
scene_tags = [{tags}]
regions = ["*"]
tools = ["media_crop"]
references = ["references/table.json"]
"""

TABLE = """{{"clue": "{clue}", "checked": "2026-12-18", "sources": ["own notes"], "values": [{{"value": "black_top", "country_in": ["DE", "AT"]}}]}}"""


def skill_files(skill_id: str, version: str, clues: list[str], tags: list[str], what: str) -> dict[str, str]:
    q = lambda xs: ", ".join(f'"{x}"' for x in xs)  # noqa: E731
    return {
        f"{skill_id}/SKILL.md": SKILL_MD.format(id=skill_id, what=what),
        f"{skill_id}/skill.toml": SKILL_TOML.format(id=skill_id, version=version, clues=q(clues), tags=q(tags)),
        f"{skill_id}/references/table.json": TABLE.format(clue=clues[0]),
    }


GOOD_PACK: dict[str, str] = {
    **skill_files("test-posts", "1.0.0", ["bollard"], ["road"], "posts"),
    **skill_files("test-signs", "2.1.0", ["street_sign", "script"], [], "signs"),
    **skill_files("test-poles", "1.2.0", ["utility_pole"], ["road", "rural"], "poles"),
}
# One package with an error (a name that doesn't match its directory) beside the good ones.
BAD_PACK: dict[str, str] = {
    **GOOD_PACK,
    "test-broken/SKILL.md": SKILL_MD.format(id="other-name", what="kerbs"),
    "test-broken/skill.toml": SKILL_TOML.format(id="test-broken", version="1.0.0", clues='"bollard"', tags=""),
    "test-broken/references/table.json": TABLE.format(clue="bollard"),
}


def archive(min_zoom: int, max_zoom: int) -> bytes:
    """A small PMTiles archive with one tile per zoom, as `pmtiles` writes it."""
    with tempfile.TemporaryFile() as fh:
        w = Writer(fh)
        for z in range(min_zoom, max_zoom + 1):
            w.write_tile(zxy_to_tileid(z, 0, 0), f"tile {z}".encode())
        w.finalize(
            {
                "tile_type": TileType.MVT,
                "tile_compression": Compression.GZIP,
                "min_lon_e7": -1800000000,
                "min_lat_e7": -850000000,
                "max_lon_e7": 1800000000,
                "max_lat_e7": 850000000,
                "center_zoom": 0,
                "center_lon_e7": 0,
                "center_lat_e7": 0,
            },
            {},
        )
        fh.seek(0)
        return fh.read()


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


ARCHIVE = b64(archive(0, 3))


def map_layout(manifest: Any | None, fonts: bool, sprites: list[str]) -> dict[str, str]:
    """Files under the map directory, base64."""
    files = {"basemap.pmtiles": ARCHIVE}
    if manifest is not None:
        files["basemap.json"] = b64(
            (manifest if isinstance(manifest, str) else json.dumps(manifest)).encode()
        )
    if fonts:
        files["assets/fonts/Noto Sans Regular/0-255.pbf"] = b64(b"glyphs")
    for name in sprites:
        files[f"assets/sprites/{name}"] = b64(b"sprite")
    return files


# Evidence: three live blobs (one intact, one missing, one whose bytes changed), one deleted item,
# and text items for the reindex. The SQL runs as the owner role.
CASE = "01JA0000000000000000000001"
BLOBS = {
    "intact": b"intact evidence\n",
    "changed": b"original bytes\n",
    "missing": b"never stored\n",
    "deleted": b"deleted evidence\n",
    "page": b"<html><body><p>Hello reindex world</p></body></html>",
    "note": b"plain text note for the index",
    "empty": b"",
}


def sha(data: bytes) -> str:
    import hashlib

    return hashlib.sha256(data).hexdigest()


def blob_path(digest: str) -> str:
    return f"sha256/{digest[:2]}/{digest[2:4]}/{digest}"


def evidence_seed() -> dict[str, Any]:
    files = {
        blob_path(sha(BLOBS["intact"])): b64(BLOBS["intact"]),
        blob_path(sha(BLOBS["changed"])): b64(b"tampered bytes\n"),
        blob_path(sha(BLOBS["deleted"])): b64(BLOBS["deleted"]),
        blob_path(sha(BLOBS["page"])): b64(BLOBS["page"]),
        blob_path(sha(BLOBS["note"])): b64(BLOBS["note"]),
    }
    rows = [
        ("intact", "image/png", None, None),
        ("changed", "image/jpeg", None, None),
        ("missing", "application/pdf", None, None),
        ("deleted", "text/plain", "2026-01-03 00:00:00+00", None),
        ("page", "text/html", None, None),
        ("note", "text/plain", None, None),
        ("empty", "text/plain", None, None),
    ]
    statements = [
        f"INSERT INTO core.\"case\" (id, title) VALUES ('{CASE}', 'CLI parity')",
    ]
    for i, (key, mime, deleted, _) in enumerate(rows):
        data = BLOBS[key]
        deleted_sql = "NULL" if deleted is None else f"'{deleted}'"
        # Items already indexed (text_content set) aren't looked at again; the image ones are.
        text_sql = "''" if not mime.startswith("text/") else "NULL"
        statements.append(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin, deleted_at, text_content) "
            f"VALUES ('{sha(data)}', '{CASE}', {len(data)}, '{mime}', "
            f"'2026-01-02 00:00:{i:02d}+00', 'upload', {deleted_sql}, {text_sql})"
        )
    return {"sql": statements, "files": files}


# Breaks the audit chain at its second row (as the superuser, with the trigger off).
TAMPER = [
    "ALTER TABLE core.audit_log DISABLE TRIGGER USER",
    "UPDATE core.audit_log SET action = action || '.tampered' WHERE id = (SELECT id FROM core.audit_log ORDER BY id OFFSET 1 LIMIT 1)",
    "ALTER TABLE core.audit_log ENABLE TRIGGER USER",
]

PASSWORD = "correct horse battery"

# ---------- the scenarios ----------


def scenarios() -> list[dict[str, Any]]:
    good = sha(BLOBS["intact"])
    missing = sha(BLOBS["missing"])
    changed = sha(BLOBS["changed"])
    canaries_two_failures = json.dumps(
        [
            {"adapter": "demo_echo", "status": "failed", "ran_at": "2026-01-05T10:00:00Z", "duration_ms": 12, "message": "boom"},
            {"adapter": "demo_echo", "status": "skipped", "ran_at": "2026-01-05T10:01:00Z", "duration_ms": 0},
        ]
    )
    canaries_alert = json.dumps(
        [{"adapter": "demo_echo", "status": "failed", "ran_at": "2026-01-06T10:00:00", "duration_ms": "7"}]
    )
    canaries_pass = json.dumps(
        [{"adapter": "demo_echo", "status": "passed", "ran_at": 1767700000, "duration_ms": 3.0, "message": ""}]
    )
    imagery = json.dumps(
        {
            "a_aerial": {"url": "https://a.example.org/{z}/{x}/{y}.jpg", "max_zoom": 19, "route": "direct"},
            "b_terrain": {"url": "https://b.example.org/{z}/{x}/{y}.png", "min_zoom": 2, "max_zoom": 12, "route": "vpn"},
        }
    )
    return [
        # Usage errors before anything is read.
        {"name": "verify without a target", "argv": ["verify"]},
        {"name": "verify with an empty hash", "argv": ["verify", "--sha256", ""]},
        {"name": "bbox of three numbers", "argv": ["map", "fetch-basemap", "--bbox", "1,2,3"]},
        {"name": "bbox not numbers", "argv": ["map", "fetch-basemap", "--bbox", "a,b,c,d"]},
        {"name": "bbox longitude out of range", "argv": ["map", "fetch-basemap", "--bbox", "-181,0,10,10"]},
        {"name": "bbox south above north", "argv": ["map", "fetch-basemap", "--bbox", "10,50,11,49"]},
        {"name": "passwords that differ", "argv": ["create-operator", "--username", "op"], "stdin": "first password\nsecond password\n"},
        {"name": "canary for an unknown adapter", "argv": ["canaries", "record"], "stdin": json.dumps(
            [{"adapter": "no_such_adapter", "status": "passed", "ran_at": "2026-01-05T10:00:00Z", "duration_ms": 1},
             {"adapter": "another_unknown", "status": "failed", "ran_at": "2026-01-05T10:00:00Z", "duration_ms": 1}]
        )},
        # The map directory.
        {"name": "map info without a basemap", "argv": ["map", "info"], "env": {"HEIMDALL_MAP__IMAGERY": imagery}},
        {"name": "map info with a full manifest", "argv": ["map", "info"], "map": map_layout(
            {"build": "20261217", "fetched_at": "2026-12-18T10:00:00Z", "bbox": [13.3, 52.45, 13.5, 52.55]}, True, ["light.json", "light.png", "light@2x.png", "dark.json"]
        )},
        {"name": "map info with falsy values", "argv": ["map", "info"], "map": map_layout(
            {"build": 0, "fetched_at": "", "bbox": [1, "2", None, True]}, False, []
        )},
        {"name": "map info with numbers and a short bbox", "argv": ["map", "info"], "map": map_layout(
            {"build": 20261217.5, "fetched_at": ["x"], "bbox": [1, 2, 3]}, False, ["a.json"]
        ), "env": {"HEIMDALL_MAP__IMAGERY": imagery}},
        {"name": "map info without a manifest", "argv": ["map", "info"], "map": map_layout(None, True, [])},
        {"name": "map info with a manifest that isn't JSON", "argv": ["map", "info"], "map": map_layout("not json", False, [])},
        # Skills.
        {"name": "skills list", "argv": ["geoint", "skills", "list"], "skills": GOOD_PACK},
        {"name": "skills list without a pack", "argv": ["geoint", "skills", "list"]},
        {"name": "skills show", "argv": ["geoint", "skills", "show", "test-signs"], "skills": GOOD_PACK},
        {"name": "skills show of an unknown skill", "argv": ["geoint", "skills", "show", "nope"], "skills": GOOD_PACK},
        {"name": "skills lint without a lock", "argv": ["geoint", "skills", "lint"], "skills": GOOD_PACK},
        {"name": "skills lint with an error", "argv": ["geoint", "skills", "lint", "--extra", "{skills}"], "skills": BAD_PACK, "no_skills_env": True},
        {"name": "skills lock refused on errors", "argv": ["geoint", "skills", "lint", "--update-lock"], "skills": BAD_PACK},
        {"name": "skills lock", "argv": ["geoint", "skills", "lint", "--update-lock"], "skills": GOOD_PACK, "lock_after": True},
        # AI check without a key (no network is needed to fail).
        {"name": "ai-check with the database down", "argv": ["ai-check"], "env": {"HEIMDALL_DB__URL": "{down_url}"}},
        {"name": "ai-check local without a model", "argv": ["ai-check", "--policy", "local_only"], "env": {"HEIMDALL_DB__URL": "{down_url}"}},
        {"name": "ai-check disabled", "argv": ["ai-check", "--policy", "disabled"], "env": {"HEIMDALL_DB__URL": "{down_url}"}},
        {"name": "ai-check with the database up", "argv": ["ai-check"]},
        # The database, in order.
        {"name": "migrate", "argv": ["migrate"]},
        {"name": "short password", "argv": ["create-operator", "--username", "op"], "stdin": "short\nshort\n"},
        {"name": "create the operator", "argv": ["create-operator", "--username", "op"], "stdin": f"{PASSWORD}\n{PASSWORD}\n"},
        {"name": "a second operator", "argv": ["create-operator", "--username", "op2"], "stdin": f"{PASSWORD}\n{PASSWORD}\n"},
        {"name": "reset an unknown operator", "argv": ["reset-totp", "nobody"]},
        {"name": "reset the operator", "argv": ["reset-totp", "op"]},
        {"name": "verify an empty store", "argv": ["verify", "--all"]},
        {"name": "verify everything", "argv": ["verify", "--all"], "seed": evidence_seed()},
        {"name": "verify one intact blob", "argv": ["verify", "--sha256", good]},
        {"name": "verify one missing blob", "argv": ["verify", "--sha256", missing]},
        {"name": "verify one changed blob", "argv": ["verify", "--sha256", changed]},
        {"name": "verify an unknown hash", "argv": ["verify", "--sha256", "0" * 64]},
        {"name": "reindex", "argv": ["search", "reindex"]},
        {"name": "reindex again", "argv": ["search", "reindex"]},
        {"name": "canaries: a failure and a skip", "argv": ["canaries", "record"], "stdin": canaries_two_failures},
        {"name": "canaries: the second failure alerts", "argv": ["canaries", "record"], "stdin": canaries_alert},
        {"name": "canaries: a pass clears it", "argv": ["canaries", "record"], "stdin": canaries_pass},
        {"name": "verify a broken chain", "argv": ["verify", "--all"], "tamper": TAMPER},
    ]


# ---------- running them ----------


def fake_getpass(prompt: str = "Password: ", stream: Any = None) -> str:
    """getpass's fallback when there is no terminal: the prompt on stderr, a line of stdin."""
    sys.stderr.write(prompt)
    line = sys.stdin.readline()
    if not line:
        raise EOFError
    return line.rstrip("\n")


def lay_out(root: Path, files: dict[str, str], binary: bool) -> None:
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if binary:
            path.write_bytes(base64.b64decode(content))
        else:
            path.write_text(content, encoding="utf-8")


def fill(value: str, places: dict[str, str]) -> str:
    for key, real in places.items():
        value = value.replace("{" + key + "}", real)
    return value


# structlog's console lines (the skill registry logs what it loaded); Python printed them on stdout
# because the command line never configured logging. The Rust commands log through tracing, which
# the command line doesn't set up, so they print nothing; the lines are left out of the fixture.
LOG_LINE = re.compile(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d \[[a-z ]+\] .*\n", re.MULTILINE)

SECRET_LINE = re.compile(r"^  secret: ([A-Z2-7]+)$", re.MULTILINE)


def mask(stdout: str) -> str:
    m = SECRET_LINE.search(stdout)
    return stdout.replace(m.group(1), "{secret}") if m else stdout


def run_all() -> dict[str, Any]:
    getpass.getpass = fake_getpass
    runner = CliRunner()
    out: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as tmp_root:
        tmp = Path(tmp_root)
        evidence = tmp / "evidence"
        evidence.mkdir()
        places = {"down_url": DOWN_URL}
        for i, sc in enumerate(scenarios()):
            work = tmp / f"s{i}"
            map_dir = work / "map"
            skills = work / "skills"
            map_dir.mkdir(parents=True)
            if "map" in sc:
                lay_out(map_dir, sc["map"], binary=True)
            if "skills" in sc:
                lay_out(skills, sc["skills"], binary=False)
            if "seed" in sc:
                lay_out(evidence, sc["seed"]["files"], binary=True)
                asyncio.run(sql(scratch(OWNER_URL), sc["seed"]["sql"]))
            if "tamper" in sc:
                asyncio.run(sql(scratch(SUPER_URL), sc["tamper"]))
            local = {**places, "skills": str(skills), "map_dir": str(map_dir)}
            env = {
                "HEIMDALL_DB__URL": scratch(APP_URL),
                "HEIMDALL_DB__MIGRATION_URL": scratch(OWNER_URL),
                "HEIMDALL_EVIDENCE_DIR": str(evidence),
                "HEIMDALL_MAP__DIR": str(map_dir),
            }
            if "skills" in sc and not sc.get("no_skills_env"):
                env["HEIMDALL_GEOINT__EXTRA_SKILLS_DIR"] = str(skills)
            env.update({k: fill(v, local) for k, v in sc.get("env", {}).items()})
            argv = [fill(a, local) for a in sc["argv"]]
            core_config.get_settings.cache_clear()
            skills_registry._cached = None
            result = runner.invoke(cli.app, argv, input=sc.get("stdin"), env=env)
            entry: dict[str, Any] = {
                "name": sc["name"],
                "argv": sc["argv"],
                "env": sc.get("env", {}),
                "stdin": sc.get("stdin"),
                "exit_code": result.exit_code,
                "stdout": mask(LOG_LINE.sub("", result.stdout)).replace(str(work), "{work}").replace(str(evidence), "{evidence}"),
            }
            for key in ("map", "skills", "seed", "tamper", "no_skills_env"):
                if key in sc:
                    entry[key] = sc[key]
            if result.exit_code == 2:
                errors = [line for line in result.stderr.splitlines() if line.startswith("Error: ")]
                entry["error"] = errors[-1] if errors else result.stderr
            elif result.exception is not None and not isinstance(result.exception, SystemExit):
                entry["error"] = str(result.exception)
            if os.environ.get("CLI_FIXTURES_DEBUG"):
                print(json.dumps(entry, ensure_ascii=False)[:600], result.stderr[-400:], file=sys.stderr)
            if sc.get("lock_after"):
                lock = json.loads((skills / skills_registry.LOCK_NAME).read_text())
                entry["lock"] = lock
            out.append(entry)
            shutil.rmtree(work)
    return {"scenarios": out}


def summaries() -> list[dict[str, Any]]:
    """The last line of `map fetch-basemap`, the expression of `cli.py`, on made-up manifests."""
    manifests = [
        {"build": "20261217", "tiles": 1234567, "bytes": 987654321, "min_zoom": 0, "max_zoom": 15, "sha256": "ab" * 32},
        {"build": None, "tiles": 0, "bytes": 0, "min_zoom": 0, "max_zoom": 6, "sha256": "0123456789abcdef0123"},
        {"build": "x", "tiles": 999, "bytes": 1250000, "min_zoom": 3, "max_zoom": 9, "sha256": "f" * 64},
        {"build": "y", "tiles": 1000, "bytes": 1350000, "min_zoom": 0, "max_zoom": 0, "sha256": "short"},
    ]
    lines = []
    for manifest in manifests:
        line = (
            f"basemap {manifest['build']}: {manifest['tiles']:,} tiles, {manifest['bytes'] / 1e6:,.1f} MB, "
            f"z{manifest['min_zoom']}-{manifest['max_zoom']}, sha256 {manifest['sha256'][:16]}…"
        )
        lines.append({"manifest": manifest, "line": line})
    return lines


def main() -> int:
    check = "--check" in sys.argv[1:]
    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ALEMBIC_INI))
        os.environ["HEIMDALL_DB__MIGRATION_URL"] = scratch(OWNER_URL)
        os.environ["HEIMDALL_DB__URL"] = scratch(APP_URL)
        core_config.get_settings.cache_clear()
        command.upgrade(cfg, "head")
        del os.environ["HEIMDALL_DB__MIGRATION_URL"], os.environ["HEIMDALL_DB__URL"]
        data = run_all()
    finally:
        asyncio.run(drop_database())
    data["summaries"] = summaries()
    # Every adapter the reference has; the Rust catalogue holds a subset until the adapter cards land.
    adapters = CliRunner().invoke(cli.app, ["adapters"], env={})
    data["adapters"] = adapters.stdout.splitlines()
    text_out = json.dumps(data, indent=1, ensure_ascii=False, sort_keys=True) + "\n"
    if check:
        if OUT.read_text(encoding="utf-8") != text_out:
            print(f"{OUT.relative_to(ROOT)} differs from what the reference gives", file=sys.stderr)
            return 1
        return 0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(text_out, encoding="utf-8")
    print(f"wrote {OUT.relative_to(ROOT)} ({len(data['scenarios'])} scenarios)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
