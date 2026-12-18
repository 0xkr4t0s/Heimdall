"""Parity fixtures for the `heimdall-geoint` crate (card R14, ADR-0043), written by the Python reference.

Files the crate reads, in `crates/heimdall-geoint/tests/fixtures/`:

- `registry.json`: skill packs (file trees written to a temporary directory) and what
  `heimdall.geoint.registry` makes of them: every lint issue, the skills it keeps with their
  digests, the triage catalogue, selections, rendered skills, reference reads, `resolve` and the
  rendered locks. Hand-written packs plus seeded random mutations of a good skill.
- `scenario.json`: the investigation routes (`api/routes/geoint.py`, without the agent's control
  routes, which `heimdall-agent` owns) driven through FastAPI over a scratch database holding
  made-up seed rows, plus the service calls an `ai` run makes through `ctx.geoint` (method `CALL`,
  the function's name as the path) and SQL steps (method `SQL`) that stand in for the agent runtime.
  The agent's `advance` is a stub; the investigations it was asked to advance are an answer of their
  own. Then the rows the scenario left (investigations, clues, candidates, steps, the graph's new
  entities and statements, audit). It runs twice on two fresh databases and is masked as the API
  recording is (`contract_api.py`), so the file is in `heimdall-contract`'s recording format.

Needs the Postgres of `deploy/docker-compose.test.yml` (PostGIS, the two Heimdall roles). From
`backend/`:

    uv run --python 3.12 python ../scripts/rust_parity/geoint_fixtures.py

`--check` writes nothing and fails when the committed files differ. `--registry-fuzz N --seed S
--out FILE` writes a bigger random registry set; `GEOINT_REGISTRY_FIXTURE=FILE cargo test -p
heimdall-geoint --test registry` runs on it. Every value is made up and random inputs come from a
fixed seed, so a rerun writes the same files.
"""

# Test inputs: seeded RNG, made-up key-shaped strings for the secret check, seed SQL from constants.
# ruff: noqa: E501, S311, S608

from __future__ import annotations

import asyncio
import base64
import json
import random
import shutil
import sys
import tempfile
import time
from pathlib import Path
from types import SimpleNamespace
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "crates" / "heimdall-geoint" / "tests" / "fixtures"
RNG = random.Random(20261218)

# --- registry ---------------------------------------------------------------------------------------

BODY = """
# {title}

## Find it
Look at the posts. Crop with `media_crop`.

## Read it
Compare with `references/table.json`.

## What it implies
`country_in` from the table.

## Confusions
Similar posts elsewhere.

## When not to trust it
Replaced posts.

## Sources
- Own notes.
"""

TABLE: dict[str, Any] = {
    "clue": "bollard",
    "checked": "2026-12-18",
    "sources": ["own notes"],
    "values": [
        {"value": "black_top_white_post", "country_in": ["DE", "AT"]},
        {"value": "red_reflector", "country_not_in": ["GB"]},
    ],
}
DESCRIPTION = "Use when posts line a road edge; their shape and colours point to a country."


def toml_list(xs: Any) -> str:
    return "[" + ", ".join(json.dumps(x) for x in xs) + "]"


def skill_files(
    skill_id: str = "test-posts",
    *,
    name: str | None = None,
    version: str = "1.0.0",
    description: str = DESCRIPTION,
    clue_types: Any = ("bollard",),
    scene_tags: Any = ("road",),
    regions: Any = ("*",),
    tools: Any = ("media_crop",),
    references: Any = ("references/table.json",),
    body: str | None = None,
    table: Any = TABLE,
    toml_extra: str = "",
    front: str | None = None,
    toml: str | None = None,
) -> dict[str, Any]:
    """The files of one skill, relative to the skill directory."""
    md = (
        f"---\nname: {skill_id if name is None else name}\ndescription: {description}\n---\n"
        if front is None
        else front
    ) + (BODY.format(title=skill_id) if body is None else body)
    tm = (
        f'id = "{skill_id}"\nversion = "{version}"\nclue_types = {toml_list(clue_types)}\n'
        f"scene_tags = {toml_list(scene_tags)}\nregions = {toml_list(regions)}\n"
        f"tools = {toml_list(tools)}\nreferences = {toml_list(references)}\n{toml_extra}"
        if toml is None
        else toml
    )
    files: dict[str, Any] = {"SKILL.md": md, "skill.toml": tm}
    if table is not None:
        files["references/table.json"] = table if isinstance(table, str) else json.dumps(table)
    return files


def under(prefix: str, files: dict[str, Any]) -> dict[str, Any]:
    return {f"{prefix}/{k}": v for k, v in files.items()}


def b64(data: bytes) -> dict[str, str]:
    return {"b64": base64.b64encode(data).decode()}


def hand_skills() -> list[tuple[str, dict[str, Any]]]:
    """One skill directory per case: (case name, files relative to the directory `test-posts`)."""
    s: list[tuple[str, dict[str, Any]]] = []

    def add(name: str, files: dict[str, Any]) -> None:
        s.append((name, files))

    add("good", skill_files())
    add("good-crlf", {k: v.replace("\n", "\r\n") for k, v in skill_files().items()})
    add("good-cr", {k: v.replace("\n", "\r") for k, v in skill_files().items()})
    add("orchestrator", skill_files(clue_types=["other"], body="\nDo things in order.\n"))
    add("no-skill-md", {k: v for k, v in skill_files().items() if k != "SKILL.md"})
    add("no-toml", {k: v for k, v in skill_files().items() if k != "skill.toml"})
    add("no-frontmatter", skill_files(front=""))
    add("frontmatter-unclosed", skill_files(front="---\nname: test-posts\n"))
    add("frontmatter-not-yaml", skill_files(front="---\nname: [unclosed\n---\n"))
    add("frontmatter-list", skill_files(front="---\n- a\n- b\n---\n"))
    add("frontmatter-scalar", skill_files(front="---\njust text\n---\n"))
    add("frontmatter-empty", skill_files(front="---\n\n---\n"))
    add(
        "frontmatter-extra-key",
        skill_files(front=f"---\nname: test-posts\ndescription: {DESCRIPTION}\nlicense: MIT\n---\n"),
    )
    add("frontmatter-missing-description", skill_files(front="---\nname: test-posts\n---\n"))
    add(
        "frontmatter-int-key",
        skill_files(front=f"---\nname: test-posts\ndescription: {DESCRIPTION}\n1: x\n---\n"),
    )
    add("frontmatter-bool-name", skill_files(front=f"---\nname: yes\ndescription: {DESCRIPTION}\n---\n"))
    add(
        "frontmatter-quoted",
        skill_files(front=f"---\nname: 'test-posts'\ndescription: \"{DESCRIPTION}\"\n---\n"),
    )
    add(
        "frontmatter-folded",
        skill_files(
            front="---\nname: test-posts\ndescription: >\n  Use when posts line a road edge;\n  their   shape points to a country.\n---\n"
        ),
    )
    add("name-mismatch", skill_files(name="other-posts"))
    add("description-short", skill_files(description="too short"))
    add("description-long", skill_files(description="x" * 1025))
    add("description-1024", skill_files(description="y" * 1024))
    add("description-40-padded", skill_files(description="'   " + "z" * 40 + "   '"))
    add("description-number", skill_files(description="12345"))
    add(
        "description-spaces",
        skill_files(description="Use  when\tposts   line a road edge; their shape points somewhere."),
    )
    add("toml-bad", skill_files(toml='id = "test-posts"\nversion = \n'))
    add("toml-missing-keys", skill_files(toml='id = "test-posts"\nversion = "1.0.0"\n'))
    add("toml-unknown-key", skill_files(toml_extra='licence = "MIT"\n'))
    add(
        "toml-id-mismatch",
        skill_files(toml=skill_files()["skill.toml"].replace('id = "test-posts"', 'id = "other"')),
    )
    add("toml-id-int", skill_files(toml=skill_files()["skill.toml"].replace('id = "test-posts"', "id = 5")))
    add("version-bad", skill_files(version="1.0"))
    add("version-leading-zero", skill_files(version="01.0.0"))
    add(
        "version-int",
        skill_files(toml=skill_files()["skill.toml"].replace('version = "1.0.0"', "version = 1")),
    )
    add(
        "version-float",
        skill_files(toml=skill_files()["skill.toml"].replace('version = "1.0.0"', "version = 1.5")),
    )
    add(
        "version-date",
        skill_files(toml=skill_files()["skill.toml"].replace('version = "1.0.0"', "version = 2026-12-18")),
    )
    add(
        "version-bool",
        skill_files(toml=skill_files()["skill.toml"].replace('version = "1.0.0"', "version = true")),
    )
    add(
        "version-list",
        skill_files(toml=skill_files()["skill.toml"].replace('version = "1.0.0"', 'version = ["1"]')),
    )
    add(
        "version-table",
        skill_files(
            toml=skill_files()["skill.toml"].replace('version = "1.0.0"', 'version = {a = 1, b = "x"}')
        ),
    )
    add("clue-types-empty", skill_files(clue_types=[]))
    add("clue-types-unknown", skill_files(clue_types=["bollard", "vibes"]))
    add("clue-types-dup", skill_files(clue_types=["bollard", "bollard"]))
    add(
        "clue-types-not-list",
        skill_files(
            toml=skill_files()["skill.toml"].replace('clue_types = ["bollard"]', 'clue_types = "bollard"')
        ),
    )
    add(
        "clue-types-mixed",
        skill_files(
            toml=skill_files()["skill.toml"].replace(
                'clue_types = ["bollard"]', 'clue_types = ["bollard", 3]'
            )
        ),
    )
    add("scene-unknown", skill_files(scene_tags=["road", "space"]))
    add("scene-any", skill_files(scene_tags=["any"]))
    add("scene-empty", skill_files(scene_tags=[]))
    add("scene-streetview", skill_files(scene_tags=["streetview_meta", "road"]))
    add("regions-empty", skill_files(regions=[]))
    add("regions-bad", skill_files(regions=["DE", "UK", "de", "EU"]))
    add("regions-star-and-more", skill_files(regions=["*", "DE"]))
    add("regions-dup", skill_files(regions=["DE", "DE"]))
    add("regions-good", skill_files(regions=["DE", "AT", "XK"]))
    add("tools-unknown", skill_files(tools=["media_crop", "geo_magic"]))
    add("tools-empty-body-names", skill_files(tools=[]))
    add(
        "references-empty",
        skill_files(
            references=[], body=BODY.replace("`references/table.json`", "the table").format(title="t")
        ),
    )
    add("reference-not-under", skill_files(references=["table.json", "references/table.json"]))
    add(
        "reference-outside", skill_files(references=["references/../../escape.json", "references/table.json"])
    )
    add("reference-missing", skill_files(references=["references/table.json", "references/gone.md"]))
    add(
        "reference-dir",
        {**skill_files(references=["references/table.json", "references/sub"]), "references/sub/x.md": "x"},
    )
    add(
        "reference-big",
        {
            **skill_files(references=["references/table.json", "references/big.md"]),
            "references/big.md": {"repeat": "a", "times": 512 * 1024 + 1},
        },
    )
    add(
        "reference-undeclared",
        {**skill_files(), "references/extra.md": "notes", "references/deep/more.md": "more"},
    )
    add(
        "reference-undeclared-order",
        {
            **skill_files(),
            "references/a-c.md": "1",
            "references/a/b.md": "2",
            "references/a.md": "3",
            "references/B.md": "4",
        },
    )
    add(
        "skill-md-big",
        {**skill_files(), "SKILL.md": {"text": skill_files()["SKILL.md"], "repeat": "x", "times": 64 * 1024}},
    )
    add("body-missing-sections", skill_files(body="\n## Find it\nnothing\n"))
    add(
        "body-undeclared-tool",
        skill_files(
            body=BODY.format(title="t")
            + "\nAlso `geo_overpass` and `revimg_*` and `web_search` and `media_ocr2` and `geo_` and `revimg_yandex`.\n"
        ),
    )
    add(
        "body-undeclared-ref",
        skill_files(
            body=BODY.format(title="t")
            + "\nSee `references/other.md` and `references/a b.md` and `references/`.\n"
        ),
    )
    add(
        "secret-sk-ant",
        {
            **skill_files(),
            "references/notes.md": "key sk-ant-abcdefgh123",
            "references/table.json": json.dumps(TABLE),
        },
    )
    add("secret-aws", skill_files(body=BODY.format(title="t") + "\nAKIAABCDEFGHIJKLMNOP\n"))
    add("secret-api-key", skill_files(body=BODY.format(title="t") + "\nAPI_KEY = 'abcdefghijklmnop1234'\n"))
    add("secret-password-short", skill_files(body=BODY.format(title="t") + "\npassword: short\n"))
    add("secret-private-key", skill_files(toml_extra="# -----BEGIN RSA PRIVATE KEY-----\n"))
    add("secret-github", skill_files(body=BODY.format(title="t") + "\nghp_" + "a" * 30 + "\n"))
    add("secret-slack", skill_files(body=BODY.format(title="t") + "\nxoxb-1234567890\n"))
    add("secret-google", skill_files(body=BODY.format(title="t") + "\nAIza" + "B" * 35 + "\n"))
    add("secret-sk", skill_files(body=BODY.format(title="t") + "\nsk-" + "c" * 20 + "\n"))
    add(
        "not-utf8-reference",
        {
            **skill_files(references=["references/table.json", "references/bin.md"]),
            "references/bin.md": b64(b"\xff\xfe\x00bad"),
        },
    )
    add("bom-skill-md", {**skill_files(), "SKILL.md": "\ufeff" + skill_files()["SKILL.md"]})
    add("table-not-json", skill_files(table="{not json"))
    add("table-list", skill_files(table="[1, 2]"))
    add("table-bad-clue", skill_files(table={**TABLE, "clue": "vibes"}))
    add("table-clue-not-in-skill", skill_files(table={**TABLE, "clue": "roof"}))
    add("table-clue-missing", skill_files(table={k: v for k, v in TABLE.items() if k != "clue"}))
    add("table-clue-number", skill_files(table={**TABLE, "clue": 5}))
    add("table-bad-date", skill_files(table={**TABLE, "checked": "18/12/2026"}))
    add("table-compact-date", skill_files(table={**TABLE, "checked": "20261218"}))
    add("table-int-date", skill_files(table={**TABLE, "checked": 20261218}))
    add("table-week-date", skill_files(table={**TABLE, "checked": "2026-W51-5"}))
    add("table-datetime", skill_files(table={**TABLE, "checked": "2026-12-18T10:00:00"}))
    add("table-null-date", skill_files(table={**TABLE, "checked": None}))
    add("table-float-date", skill_files(table={**TABLE, "checked": 2026.5}))
    add("table-list-date", skill_files(table={**TABLE, "checked": ["2026-12-18"]}))
    add("table-no-sources", skill_files(table={**TABLE, "sources": []}))
    add("table-zero-sources", skill_files(table={**TABLE, "sources": 0}))
    add("table-string-sources", skill_files(table={**TABLE, "sources": "notes"}))
    add("table-no-values", skill_files(table={**TABLE, "values": []}))
    add("table-values-dict", skill_files(table={**TABLE, "values": {"a": 1}}))
    add(
        "table-bad-entries",
        skill_files(
            table={
                **TABLE,
                "values": [
                    "plain",
                    {"value": 3},
                    {"value": "a", "country_in": ["DE"]},
                    {"value": "a", "country_in": ["FR"]},
                    {"value": "b"},
                    {"value": "c", "country_in": ["DE"], "country_not_in": ["FR"]},
                    {"value": "d", "country_in": []},
                    {"value": "e", "country_in": "DE"},
                    {"value": "f", "country_in": ["DE", "UK", "de", 5, None, "UK"]},
                    {"value": "g", "country_not_in": ["FR", "FR"]},
                    {"value": "h", "country_in": [["DE"]]},
                ],
            }
        ),
    )
    add(
        "table-nan",
        skill_files(
            table='{"clue": "bollard", "checked": "2026-12-18", "sources": NaN, "values": [{"value": "x", "country_in": ["DE"]}]}'
        ),
    )
    add(
        "table-dup-keys",
        skill_files(
            table='{"clue": "roof", "clue": "bollard", "checked": "2026-12-18", "sources": [1], "values": [{"value": "x", "country_in": ["DE"]}]}'
        ),
    )
    add(
        "table-repr-values",
        skill_files(table={**TABLE, "clue": {"a": [1, 2.5, True, None, "x'y"]}, "checked": {"d": 1e20}}),
    )
    add("table-unicode-clue", skill_files(table={**TABLE, "clue": "bolla\u0308rd\u00e9"}))
    add("examples-not-hashed", {**skill_files(), "examples/x.md": "an example"})
    return s


def hand_packs() -> list[dict[str, Any]]:
    """Whole packs: (case name, builtin tree, extra tree or None, locks)."""
    from heimdall.geoint import registry

    packs: list[dict[str, Any]] = []
    for name, files in hand_skills():
        packs.append(
            {"name": f"skill/{name}", "builtin": None, "extra": under("test-posts", files), "locks": False}
        )

    def pack(
        name: str, extra: dict[str, Any] | None, builtin: dict[str, Any] | None = None, locks: bool = True
    ) -> None:
        packs.append({"name": name, "builtin": builtin, "extra": extra, "locks": locks})

    two = {
        **under("test-posts", skill_files()),
        **under(
            "signs",
            skill_files(
                "signs",
                clue_types=["street_sign"],
                scene_tags=["urban"],
                regions=["DE", "PL"],
                table={**TABLE, "clue": "street_sign"},
            ),
        ),
        **under(
            "anywhere",
            skill_files(
                "anywhere",
                scene_tags=["any"],
                tools=["media_crop", "geo_overpass"],
                body=BODY.format(title="a") + "\n`geo_overpass`\n",
            ),
        ),
        **under("sv", skill_files("sv", scene_tags=["streetview_meta"], regions=["FR"])),
        **under("untagged", skill_files("untagged", scene_tags=[], regions=["JP"])),
    }
    pack("pack/no-lock", two)
    pack("pack/no-lock-unchecked", two, locks=False)
    pack("pack/empty-root", {"README.md": "nothing here"})
    pack(
        "pack/hidden-and-dunder",
        {
            **under(".hidden", skill_files(".hidden")),
            **under("__pycache__", skill_files("__pycache__")),
            **under("_private", skill_files("_private")),
            **under("test-posts", skill_files()),
        },
    )
    pack("pack/bad-dir-name", {**under("Bad_Name", skill_files("Bad_Name"))})
    pack(
        "pack/lock-only", {registry.LOCK_NAME: json.dumps({"gone": {"version": "1.0.0", "sha256": "0" * 64}})}
    )
    pack(
        "pack/duplicate-builtin-wins",
        under(
            "test-posts",
            skill_files(description="The extra copy of the post skill, which loses to the builtin."),
        ),
        builtin=under("test-posts", skill_files()),
    )
    pack("pack/builtin-only", None, builtin=two)
    pack("pack/builtin-with-lock", None, builtin={**two, registry.LOCK_NAME: "{}"})
    pack(
        "pack/broken-and-good",
        {**under("test-posts", skill_files()), **under("broken", skill_files("broken", version="x"))},
    )
    # Locks over the five-skill pack: right, changed without a bump, bumped, went down, extra entry.
    tmp = Path(tempfile.mkdtemp())
    try:
        write_tree(tmp / "x", two)
        reg = registry.load(tmp / "none", tmp / "x", locks=False)
        good = json.loads(registry.render_lock(reg, "extra"))
    finally:
        shutil.rmtree(tmp)
    pack("lock/right", {**two, registry.LOCK_NAME: json.dumps(good)})
    changed = json.loads(json.dumps(good))
    changed["signs"]["sha256"] = "f" * 64
    changed["sv"]["version"] = "2.0.0"
    changed["anywhere"]["version"] = "0.9.0"
    changed["anywhere"]["sha256"] = "e" * 64
    del changed["untagged"]
    changed["retired"] = {"version": "1.0.0", "sha256": "0" * 64}
    changed["also-retired"] = {"version": "1.0.0", "sha256": "0" * 64}
    pack("lock/mixed", {**two, registry.LOCK_NAME: json.dumps(changed)})
    down = json.loads(json.dumps(good))
    down["test-posts"]["version"] = "1.10.0"
    pack("lock/semver-numeric", {**two, registry.LOCK_NAME: json.dumps(down)})
    pack("lock/not-json", {**two, registry.LOCK_NAME: "{nope"})
    pack("lock/missing-field", {**two, registry.LOCK_NAME: json.dumps({"signs": {"version": "1.0.0"}})})
    pack("lock/numbers", {**two, registry.LOCK_NAME: json.dumps({"signs": {"version": 1, "sha256": 2}})})
    pack("lock/list", {**two, registry.LOCK_NAME: "[]"})
    pack("lock/unchecked", {**two, registry.LOCK_NAME: json.dumps(changed)}, locks=False)
    return packs


MUTATIONS: list[tuple[str, dict[str, Any]]] = [
    ("version", {"version": "2.0.0"}),
    ("version", {"version": "v1"}),
    ("description", {"description": "Short."}),
    ("description", {"description": "A perfectly fine description that is long enough to pass."}),
    ("clue_types", {"clue_types": ["bollard", "roof"]}),
    ("clue_types", {"clue_types": ["other"]}),
    ("clue_types", {"clue_types": []}),
    ("clue_types", {"clue_types": ["nope"]}),
    ("scene_tags", {"scene_tags": ["any"]}),
    ("scene_tags", {"scene_tags": ["urban", "rural"]}),
    ("scene_tags", {"scene_tags": ["streetview_meta"]}),
    ("scene_tags", {"scene_tags": ["bogus"]}),
    ("scene_tags", {"scene_tags": []}),
    ("regions", {"regions": ["DE"]}),
    ("regions", {"regions": ["FR", "BE", "LU"]}),
    ("regions", {"regions": ["ZZ"]}),
    ("regions", {"regions": []}),
    ("tools", {"tools": []}),
    ("tools", {"tools": ["media_crop", "web_search"]}),
    ("tools", {"tools": ["media_crop", "nope"]}),
    ("references", {"references": []}),
    ("references", {"references": ["references/table.json", "references/x.md"]}),
    ("table", {"table": {**TABLE, "clue": "roof"}}),
    ("table", {"table": {**TABLE, "sources": []}}),
    ("table", {"table": "garbage"}),
    ("table", {"table": None}),
    ("body", {"body": "\nNo sections at all.\n"}),
    ("body", {"body": BODY.format(title="t") + "\n`geo_terrain` too.\n"}),
    ("body", {"body": BODY.format(title="t") + "\nsk-ant-SECRETSECRET\n"}),
    ("toml_extra", {"toml_extra": "extra = 1\n"}),
]


def random_skill(skill_id: str) -> dict[str, Any]:
    kwargs: dict[str, Any] = {}
    for _ in range(RNG.randint(0, 3)):
        key, change = RNG.choice(MUTATIONS)
        kwargs[key] = change[key]
    files = skill_files(skill_id, **kwargs)
    if RNG.random() < 0.15:
        files["references/notes.md"] = "notes " + RNG.choice(["ok", "AKIA" + "X" * 16, "token=" + "a" * 16])
    return files


WORDS = ["posts", "signs", "roofs", "poles", "plates", "lines", "kerbs", "trees"]


def random_pack(i: int) -> dict[str, Any]:
    ids = RNG.sample(WORDS, RNG.randint(1, 5))
    extra: dict[str, Any] = {}
    for sid in ids:
        extra.update(under(sid, random_skill(sid)))
    builtin: dict[str, Any] | None = None
    if RNG.random() < 0.3:
        builtin = {}
        for sid in RNG.sample(WORDS, RNG.randint(1, 2)):
            builtin.update(under(sid, random_skill(sid)))
    if RNG.random() < 0.5:
        lock = {
            sid: {
                "version": RNG.choice(["1.0.0", "2.0.0", "0.1.0"]),
                "sha256": RNG.choice(["0" * 64, "a" * 64]),
            }
            for sid in RNG.sample(WORDS, RNG.randint(0, 4))
        }
        extra["skills.lock.json"] = json.dumps(lock)
    return {"name": f"random/{i}", "builtin": builtin, "extra": extra, "locks": RNG.random() < 0.7}


def write_tree(root: Path, tree: dict[str, Any] | None) -> None:
    if tree is None:
        return
    root.mkdir(parents=True, exist_ok=True)
    for rel, content in tree.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, dict) and "b64" in content:
            path.write_bytes(base64.b64decode(content["b64"]))
        elif isinstance(content, dict):  # a big file: optional text, then one character repeated
            path.write_bytes((content.get("text", "") + content["repeat"] * content["times"]).encode("utf-8"))
        else:
            path.write_bytes(content.encode("utf-8"))


SELECTS: list[dict[str, Any]] = [
    {"scene_tags": [], "requested": [], "countries": None},
    {"scene_tags": ["road"], "requested": [], "countries": None},
    {"scene_tags": ["urban", "streetview_meta"], "requested": [], "countries": None},
    {"scene_tags": ["road"], "requested": ["signs", "nope", "signs", "untagged"], "countries": None},
    {"scene_tags": ["road", "urban"], "requested": [], "countries": ["de"]},
    {"scene_tags": ["rural"], "requested": ["sv"], "countries": []},
    {"scene_tags": ["any"], "requested": ["posts"], "countries": ["fr", "JP"]},
]


def run_pack(pack: dict[str, Any]) -> dict[str, Any]:
    from heimdall.geoint import registry

    tmp = Path(tempfile.mkdtemp())
    try:
        builtin, extra = tmp / "builtin", tmp / "extra"
        write_tree(builtin, pack["builtin"])
        write_tree(extra, pack["extra"])

        def clean(text: str) -> str:
            return text.replace(str(builtin), "{builtin}").replace(str(extra), "{extra}")

        out: dict[str, Any] = dict(pack)
        try:
            reg = registry.load(builtin, extra if pack["extra"] is not None else None, locks=pack["locks"])
        except Exception as exc:  # the lock reader raises on a malformed lock
            out["raises"] = type(exc).__name__
            return out
        out["issues"] = [[i.skill, clean(i.message), i.level] for i in reg.issues]
        out["skills"] = [
            {
                "id": s.id,
                "version": s.version,
                "description": s.description,
                "body": s.body,
                "clue_types": list(s.clue_types),
                "scene_tags": list(s.scene_tags),
                "regions": list(s.regions),
                "tools": list(s.tools),
                "references": list(s.references),
                "source": s.source,
                "digest": s.digest,
                "ref": s.ref,
                "always_offered": s.always_offered,
                "streetview_only": s.streetview_only,
            }
            for s in reg.catalogue()
        ]
        out["catalogue"] = reg.render_catalogue()
        out["selects"] = [
            {
                **sel,
                "out": [
                    [x.skill.id, x.reason, x.downweighted]
                    for x in reg.select(
                        sel["scene_tags"], requested=sel["requested"], countries=sel["countries"]
                    )
                ],
            }
            for sel in SELECTS
        ]
        out["rendered"] = {s.id: reg.render_skill(s.id) for s in reg.catalogue()}
        reads = []
        for s in reg.catalogue():
            for name in [
                *s.references,
                "table.json",
                "references/nope.md",
                "../skill.toml",
                "references/../SKILL.md",
            ]:
                try:
                    reads.append({"skill": s.id, "name": name, "out": reg.read_reference(s.id, name)})
                except registry.SkillError as exc:
                    reads.append({"skill": s.id, "name": name, "error": str(exc)})
                except (UnicodeDecodeError, OSError) as exc:
                    reads.append({"skill": s.id, "name": name, "raises": type(exc).__name__})
        out["reads"] = reads
        resolves = []
        for ref in [
            *(s.ref for s in reg.catalogue()),
            "test-posts",
            "test-posts@9.9.9",
            "nope@1.0.0",
            "",
            "@1.0.0",
            "signs@",
        ]:
            try:
                resolves.append({"ref": ref, "out": reg.resolve(ref).ref})
            except registry.SkillError as exc:
                resolves.append({"ref": ref, "error": str(exc)})
        out["resolves"] = resolves
        out["locks_rendered"] = {src: registry.render_lock(reg, src) for src in ("builtin", "extra")}
        return out
    finally:
        shutil.rmtree(tmp)


def registry_fixture(n: int = 120) -> dict[str, Any]:
    packs = hand_packs() + [random_pack(i) for i in range(n)]
    return {"packs": [run_pack(p) for p in packs]}


# --- scenario -------------------------------------------------------------------------------------

CASE_A, CASE_B = "01JF0000000000000000000CA1", "01JF0000000000000000000CB2"
MISSING = "01HZX0000000000000000000ZZ"
JOB1, RUN1 = "01JF000000000000000000JOB1", "01JF000000000000000000RUN1"
PNG, KEYFRAME, VIDEO, PDF, GONE, CROP, BARE, OTHER = (
    "1" * 64,
    "2" * 64,
    "3" * 64,
    "4" * 64,
    "5" * 64,
    "6" * 64,
    "7" * 64,
    "8" * 64,
)
AI_META = {"provider": "fake", "model": "vision-test", "prompt": "geolocate_round.v1"}
AGENT_ACTOR = "adapter:test_geolocate"
WARSAW = {"type": "Point", "coordinates": [21.0122, 52.2297]}
BERLIN = {"type": "Point", "coordinates": [13.405, 52.52]}
SQUARE = {
    "type": "Polygon",
    "coordinates": [[[20.0, 52.0], [21.0, 52.0], [21.0, 53.0], [20.0, 53.0], [20.0, 52.0]]],
}
SEARCHED = {
    "type": "Polygon",
    "coordinates": [[[20.8, 52.1], [21.3, 52.1], [21.3, 52.4], [20.8, 52.4], [20.8, 52.1]]],
}
MULTI = {
    "type": "MultiPolygon",
    "coordinates": [
        [[[10.0, 50.0], [11.0, 50.0], [11.0, 51.0], [10.0, 51.0], [10.0, 50.0]]],
        [[[12.0, 50.0], [12.5, 50.0], [12.5, 50.5], [12.0, 50.0]]],
    ],
}
CHURCH = {"tags": {"amenity": "place_of_worship"}, "distance_m": 200.0}
T0 = "2026-01-05 10:00:00+00"


def q(value: Any) -> str:
    """A SQL literal for a made-up seed value."""
    if value is None:
        return "NULL"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int | float):
        return repr(value)
    if isinstance(value, dict | list):
        return q(json.dumps(value, ensure_ascii=False)) + "::jsonb"
    return "'" + str(value).replace("'", "''") + "'"


def insert(table: str, row: dict[str, Any]) -> str:
    cols = ", ".join(f'"{c}"' for c in row)
    return f"INSERT INTO {table} ({cols}) VALUES ({', '.join(q(v) for v in row.values())})"


def at(minute: int) -> str:
    return f"2026-01-05 10:{minute:02d}:00+00"


def seed() -> list[str]:
    sql = [
        insert(
            'core."case"', {"id": CASE_A, "title": "Street photos", "created_at": at(1), "updated_at": at(1)}
        ),
        insert('core."case"', {"id": CASE_B, "title": "Other", "created_at": at(2), "updated_at": at(2)}),
    ]
    items = [
        (PNG, CASE_A, "image/png", "street.png", "upload", None, None),
        (KEYFRAME, CASE_A, "image/jpeg", "frame-0007.jpg", "derived", "media_keyframes", None),
        (VIDEO, CASE_A, "video/mp4", "clip.mp4", "upload", None, None),
        (PDF, CASE_A, "application/pdf", "report.pdf", "upload", None, None),
        (GONE, CASE_A, "image/png", "gone.png", "upload", None, at(9)),
        (CROP, CASE_A, "image/png", None, "derived", "media_crop", None),
        (BARE, CASE_A, "image/webp", None, "upload", None, None),
        (OTHER, CASE_B, "image/png", "other.png", "upload", None, None),
    ]
    for i, (sha, cid, mime, name, origin, adapter, deleted) in enumerate(items):
        sql.append(
            insert(
                "evidence.item",
                {
                    "sha256": sha,
                    "case_id": cid,
                    "size": 10,
                    "mime": mime,
                    "original_name": name,
                    "captured_at": at(10 + i),
                    "origin": origin,
                    "adapter": adapter,
                    "deleted_at": deleted,
                    "tombstone_reason": "wrong file" if deleted else None,
                },
            )
        )
    # The video already has a graph entity, merged into another: confirming on it cites the root.
    for eid, merged in (
        ("hd-u-01JF00000000000000000VID01", "hd-u-01JF00000000000000000VID02"),
        ("hd-u-01JF00000000000000000VID02", None),
    ):
        sql.append(
            insert(
                "graph.entity",
                {
                    "id": eid,
                    "case_id": CASE_A,
                    "schema": "Video",
                    "base_schema": "Video",
                    "caption": "clip.mp4",
                    "merged_into": merged,
                    "created_at": at(20),
                    "updated_at": at(20),
                },
            )
        )
    sql.append(
        insert(
            "graph.statement",
            {
                "id": 1000,
                "key": "0" * 40,
                "entity_id": "hd-u-01JF00000000000000000VID01",
                "case_id": CASE_A,
                "prop": "contentHash",
                "prop_type": "checksum",
                "value": VIDEO,
                "origin": "operator",
                "observed_at": T0,
                "first_seen": T0,
                "last_seen": T0,
            },
        )
    )
    sql.append(
        insert(
            "jobs.job",
            {"id": JOB1, "case_id": CASE_A, "input": {}, "status": "running", "created_at": at(30)},
        )
    )
    sql.append(
        insert(
            "jobs.adapter_run",
            {
                "id": RUN1,
                "job_id": JOB1,
                "adapter": "test_geolocate",
                "adapter_version": "1.0.0",
                "config_hash": "0" * 64,
                "input": {},
                "queue": "ai",
                "status": "running",
            },
        )
    )
    return sql


def clue(**kw: Any) -> dict[str, Any]:
    return {"type": "text", "summary": "a clue", **kw}


def steps() -> list[dict[str, Any]]:
    """The requests, in order. `{name}` in a path or body is the id an earlier answer gave."""
    s: list[dict[str, Any]] = []

    def add(
        name: str,
        method: str,
        path: str,
        *,
        json_body: Any = ...,
        raw: tuple[str, str] | None = None,
        query: list[tuple[str, str]] | None = None,
        save: str | None = None,
    ) -> None:
        s.append(
            {
                "name": name,
                "method": method,
                "path": path,
                "json": json_body,
                "raw": raw,
                "query": query or [],
                "save": save,
            }
        )

    def call(name: str, fn: str, args: dict[str, Any], *, save: str | None = None) -> None:
        add(name, "CALL", f"/{fn}", json_body=args, save=save)

    def sql(name: str, statement: str) -> None:
        add(name, "SQL", "/sql", raw=("text/plain", statement))

    inv_path = "/api/geoint/investigations/{inv}"
    full = {
        "type": "text",
        "value": {"text": "ul. Marszałkowska"},
        "summary": "street sign",
        "bbox": [0.2, 0.1, 0.5, 0.2],
        "constraints": [
            {"kind": "country_in", "value": ["pl"]},
            {"kind": "within", "value": SQUARE},
            {"kind": "near_feature", "value": {"tags": {"highway": None, "name": "Marszałkowska"}}},
            {"kind": "time_range", "value": {"earliest": "2015-01-01T00:00:00Z"}},
        ],
    }

    # Open.
    add("open/list-empty", "GET", f"/api/cases/{CASE_A}/geoint/investigations")
    add("open/list-missing-case", "GET", f"/api/cases/{MISSING}/geoint/investigations")
    add(
        "open/defaults",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG},
        save="inv",
    )
    add(
        "open/step-mode",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={
            "subject_sha256": PNG,
            "title": "  Street photo  ",
            "mode": "step",
            "budget": {"max_rounds": 3, "max_tool_calls": 0, "max_input_tokens": 1000},
        },
        save="inv2",
    )
    add(
        "open/keyframe",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": KEYFRAME, "title": "   "},
        save="kf",
    )
    add(
        "open/keyframe-as-image",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": KEYFRAME, "subject_kind": "image"},
    )
    add(
        "open/image-as-frame",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "subject_kind": "frame"},
    )
    add(
        "open/video",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": VIDEO, "subject_kind": "video"},
        save="vid",
    )
    add(
        "open/bare",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": BARE},
        save="bare",
    )
    add("open/pdf", "POST", f"/api/cases/{CASE_A}/geoint/investigations", json_body={"subject_sha256": PDF})
    add(
        "open/deleted",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": GONE},
    )
    add(
        "open/other-case-item",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": OTHER},
    )
    add(
        "open/unknown-subject",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": "9" * 64},
    )
    add(
        "open/wrong-kind",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "subject_kind": "video"},
    )
    add(
        "open/video-as-image",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": VIDEO, "subject_kind": "image"},
    )
    add(
        "open/missing-case",
        "POST",
        f"/api/cases/{MISSING}/geoint/investigations",
        json_body={"subject_sha256": PNG},
    )
    add(
        "open/missing-case-bad-body",
        "POST",
        f"/api/cases/{MISSING}/geoint/investigations",
        json_body={"title": 3},
    )
    add("open/no-subject", "POST", f"/api/cases/{CASE_A}/geoint/investigations", json_body={"title": "x"})
    add(
        "open/upper-sha",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": "A" * 64},
    )
    add(
        "open/short-sha",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": "1" * 63},
    )
    add(
        "open/sha-number",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": 11},
    )
    add(
        "open/bad-kind",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "subject_kind": "audio"},
    )
    add(
        "open/bad-mode",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "mode": "auto"},
    )
    add(
        "open/long-title",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "title": "t" * 301},
    )
    add(
        "open/title-null",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "title": None},
    )
    add(
        "open/extra",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "status": "closed", "id": "x"},
    )
    add(
        "open/bad-budget",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={
            "subject_sha256": PNG,
            "budget": {"max_rounds": 0, "max_tool_calls": 501, "max_input_tokens": 999},
        },
    )
    add(
        "open/budget-missing-field",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "budget": {"max_rounds": 2, "extra": 1}},
    )
    add(
        "open/budget-strings",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={
            "subject_sha256": PNG,
            "budget": {"max_rounds": "2", "max_tool_calls": 3.0, "max_input_tokens": "5000"},
        },
        save="lax",
    )
    add(
        "open/budget-not-object",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_sha256": PNG, "budget": [1, 2, 3]},
    )
    add(
        "open/many-errors",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body={"subject_kind": "x", "mode": 1, "title": ["t"], "budget": "b", "zzz": 1, "aaa": 2},
    )
    add(
        "open/list-body",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        json_body=[{"subject_sha256": PNG}],
    )
    add("open/no-body", "POST", f"/api/cases/{CASE_A}/geoint/investigations")
    add(
        "open/bad-json",
        "POST",
        f"/api/cases/{CASE_A}/geoint/investigations",
        raw=("application/json", '{"subject_sha256": '),
    )
    add("open/list", "GET", f"/api/cases/{CASE_A}/geoint/investigations")
    add(
        "open/list-by-subject",
        "GET",
        f"/api/cases/{CASE_A}/geoint/investigations",
        query=[("subject_sha256", KEYFRAME)],
    )
    add(
        "open/list-by-unknown-subject",
        "GET",
        f"/api/cases/{CASE_A}/geoint/investigations",
        query=[("subject_sha256", "f" * 64)],
    )
    add(
        "open/list-by-bad-subject",
        "GET",
        f"/api/cases/{CASE_A}/geoint/investigations",
        query=[("subject_sha256", "F" * 64)],
    )
    add(
        "open/list-by-empty-subject",
        "GET",
        f"/api/cases/{CASE_A}/geoint/investigations",
        query=[("subject_sha256", "")],
    )
    add("open/list-other-case", "GET", f"/api/cases/{CASE_B}/geoint/investigations")

    # Read.
    add("read/get", "GET", inv_path)
    add("read/get-no-steps", "GET", inv_path, query=[("max_steps", "0")])
    add("read/get-too-many", "GET", inv_path, query=[("max_steps", "1001")])
    add("read/get-not-int", "GET", inv_path, query=[("max_steps", "many")])
    add("read/get-missing", "GET", f"/api/geoint/investigations/{MISSING}")
    add("read/space-unconstrained", "GET", inv_path + "/space")
    add("read/space-missing", "GET", f"/api/geoint/investigations/{MISSING}/space")

    # Clues.
    add("clue/add", "POST", inv_path + "/clues", json_body=full, save="c1")
    add(
        "clue/add-plain",
        "POST",
        inv_path + "/clues",
        json_body={
            "type": "driving_side",
            "summary": "cars keep right",
            "confidence": 0.9,
            "constraints": [{"kind": "driving_side", "value": "right"}],
        },
        save="c2",
    )
    add("clue/add-minimal", "POST", inv_path + "/clues", json_body={"type": "other"}, save="c3")
    add(
        "clue/add-frame",
        "POST",
        "/api/geoint/investigations/{vid}/clues",
        json_body=clue(
            frame_sha256=KEYFRAME,
            evidence_sha256=CROP,
            skill="driving-side@1.0.0",
            value={"z": 1, "a": [1, 2.5]},
        ),
        save="vc1",
    )
    add(
        "clue/add-frame-other-case",
        "POST",
        "/api/geoint/investigations/{vid}/clues",
        json_body=clue(frame_sha256=OTHER),
    )
    add(
        "clue/add-frame-deleted",
        "POST",
        "/api/geoint/investigations/{vid}/clues",
        json_body=clue(frame_sha256=GONE),
    )
    add(
        "clue/add-evidence-unknown",
        "POST",
        "/api/geoint/investigations/{vid}/clues",
        json_body=clue(evidence_sha256="9" * 64),
    )
    add(
        "clue/add-every-kind",
        "POST",
        "/api/geoint/investigations/{inv2}/clues",
        json_body=clue(
            type="sun_shadow",
            confidence=0.25,
            constraints=[
                {"kind": "country_not_in", "value": ["gb", "IE"]},
                {
                    "kind": "not_within",
                    "value": {
                        "type": "Polygon",
                        "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 0.0]]],
                    },
                },
                {"kind": "lat_band", "value": [-10, 60.5]},
                {"kind": "biome", "value": [1, 4]},
                {
                    "kind": "near_feature",
                    "value": {**CHURCH, "co_occurs": [{"tags": {"highway": "bus_stop"}}]},
                },
                {
                    "kind": "sun",
                    "value": {
                        "azimuth_deg": 180,
                        "elevation_deg": 30,
                        "time_from": "2024-06-01T10:00:00+02:00",
                        "time_to": "2024-06-01T12:00:00",
                    },
                },
                {"kind": "driving_side", "value": "left"},
                {"kind": "time_range", "value": {"latest": "2020-01-01"}},
                {"kind": "viewpoint", "value": {"point": [21.0, 52.2], "heading_deg": 90, "fov_deg": 60}},
                {"kind": "within", "value": MULTI},
            ],
        ),
        save="e1",
    )
    add("clue/unknown-type", "POST", inv_path + "/clues", json_body={**full, "type": "vibes"})
    add(
        "clue/bad-country",
        "POST",
        inv_path + "/clues",
        json_body={"type": "text", "constraints": [{"kind": "country_in", "value": ["Poland"]}]},
    )
    add("clue/bad-box", "POST", inv_path + "/clues", json_body={**full, "bbox": [0.5, 0.5, 0.2, 0.9]})
    add("clue/box-out-of-range", "POST", inv_path + "/clues", json_body=clue(bbox=[0, 0, 1.5, 1]))
    add("clue/box-three", "POST", inv_path + "/clues", json_body=clue(bbox=[0, 0, 1]))
    add(
        "clue/box-strings",
        "POST",
        inv_path + "/clues",
        json_body=clue(bbox=["0", "0", "0.5", "0.5"]),
        save="c4",
    )
    add("clue/confidence-high", "POST", inv_path + "/clues", json_body=clue(confidence=1.5))
    add("clue/confidence-string", "POST", inv_path + "/clues", json_body=clue(confidence="0.75"), save="c5")
    add(
        "clue/too-many-constraints",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "driving_side", "value": "left"}] * 21),
    )
    add("clue/bad-skill", "POST", inv_path + "/clues", json_body=clue(skill="Driving Side"))
    add("clue/bad-frame", "POST", inv_path + "/clues", json_body=clue(frame_sha256="xyz"))
    add("clue/extra", "POST", inv_path + "/clues", json_body=clue(status="accepted"))
    add("clue/value-not-object", "POST", inv_path + "/clues", json_body=clue(value=[1]))
    add("clue/long-summary", "POST", inv_path + "/clues", json_body=clue(summary="s" * 501))
    add("clue/no-type", "POST", inv_path + "/clues", json_body={"summary": "x"})
    add(
        "clue/unknown-kind",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "vibes", "value": 1}]),
    )
    add("clue/no-kind", "POST", inv_path + "/clues", json_body=clue(constraints=[{"value": 1}]))
    add("clue/constraint-not-object", "POST", inv_path + "/clues", json_body=clue(constraints=["x"]))
    add(
        "clue/bad-side",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "driving_side", "value": "middle"}]),
    )
    add(
        "clue/bad-band",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "lat_band", "value": [60, 10]}]),
    )
    add(
        "clue/bad-ring",
        "POST",
        inv_path + "/clues",
        json_body=clue(
            constraints=[
                {"kind": "within", "value": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1]]]}}
            ]
        ),
    )
    add(
        "clue/bad-sun",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "sun", "value": {"azimuth_deg": 360}}]),
    )
    add(
        "clue/bad-time-range",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "time_range", "value": {}}]),
    )
    add(
        "clue/time-range-order",
        "POST",
        inv_path + "/clues",
        json_body=clue(
            constraints=[{"kind": "time_range", "value": {"earliest": "2020-01-01", "latest": "2019-01-01"}}]
        ),
    )
    add(
        "clue/bad-feature",
        "POST",
        inv_path + "/clues",
        json_body=clue(constraints=[{"kind": "near_feature", "value": {"tags": {}}}]),
    )
    add(
        "clue/two-bad",
        "POST",
        inv_path + "/clues",
        json_body=clue(
            confidence=-1,
            summary=5,
            constraints=[{"kind": "driving_side", "value": "x"}, {"kind": "country_in", "value": []}],
        ),
    )
    add("clue/missing-investigation", "POST", f"/api/geoint/investigations/{MISSING}/clues", json_body=full)

    # Clue decisions.
    add(
        "decide/reject-with-edits",
        "POST",
        "/api/geoint/clues/{c2}/decide",
        json_body={
            "status": "rejected",
            "summary": "cars keep left",
            "constraints": [{"kind": "driving_side", "value": "left"}],
            "confidence": 0.3,
            "bbox": [0.1, 0.1, 0.2, 0.2],
            "type": "driving_side",
        },
    )
    add("decide/accept", "POST", "/api/geoint/clues/{c2}/decide", json_body={"status": "accepted"})
    add(
        "decide/accept-nulls",
        "POST",
        "/api/geoint/clues/{c3}/decide",
        json_body={"status": "accepted", "summary": None, "value": None},
    )
    add(
        "decide/edit-value",
        "POST",
        "/api/geoint/clues/{c3}/decide",
        json_body={"status": "accepted", "value": {"note": "edited"}, "type": "landmark"},
    )
    add("decide/bad-status", "POST", "/api/geoint/clues/{c2}/decide", json_body={"status": "maybe"})
    add("decide/no-status", "POST", "/api/geoint/clues/{c2}/decide", json_body={"summary": "x"})
    add(
        "decide/bad-edit",
        "POST",
        "/api/geoint/clues/{c2}/decide",
        json_body={
            "status": "accepted",
            "constraints": [{"kind": "lat_band", "value": [1]}],
            "confidence": 2,
        },
    )
    add(
        "decide/extra",
        "POST",
        "/api/geoint/clues/{c2}/decide",
        json_body={"status": "accepted", "origin": "ai"},
    )
    add("decide/missing", "POST", f"/api/geoint/clues/{MISSING}/decide", json_body={"status": "accepted"})

    # Candidates.
    add(
        "candidate/add",
        "POST",
        inv_path + "/candidates",
        json_body={
            "geom": WARSAW,
            "radius_m": 500,
            "label": "Warsaw centre",
            "confidence": 0.6,
            "supports": ["{c1}", "{c1}"],
            "reasoning": "the street name",
        },
        save="k1",
    )
    add(
        "candidate/add-area",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": SEARCHED, "label": "South Warsaw", "contradicts": ["{c2}"]},
        save="k2",
    )
    add(
        "candidate/add-far",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": BERLIN, "radius_m": 1000, "label": "Berlin"},
        save="k3",
    )
    add("candidate/add-multi", "POST", inv_path + "/candidates", json_body={"geom": MULTI}, save="k4")
    add(
        "candidate/add-on-video",
        "POST",
        "/api/geoint/investigations/{vid}/candidates",
        json_body={"geom": WARSAW},
        save="vk1",
    )
    add(
        "candidate/unknown-clue",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": WARSAW, "supports": ["{c1}", "zz", "aa"], "contradicts": ["{vc1}"]},
    )
    add(
        "candidate/bad-geometry",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": {"type": "Polygon", "coordinates": [[[20.0, 52.0], [21.0, 52.0], [21.0, 53.0]]]}},
    )
    add(
        "candidate/line",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": {"type": "LineString", "coordinates": [[0, 0], [1, 1]]}},
    )
    add(
        "candidate/point-out-of-range",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": {"type": "Point", "coordinates": [181, 0]}},
    )
    add("candidate/no-geometry", "POST", inv_path + "/candidates", json_body={"label": "nowhere"})
    add("candidate/zero-radius", "POST", inv_path + "/candidates", json_body={"geom": WARSAW, "radius_m": 0})
    add(
        "candidate/long-label",
        "POST",
        inv_path + "/candidates",
        json_body={"geom": WARSAW, "label": "l" * 301},
    )
    add(
        "candidate/extra", "POST", inv_path + "/candidates", json_body={"geom": WARSAW, "status": "confirmed"}
    )
    add(
        "candidate/missing-investigation",
        "POST",
        f"/api/geoint/investigations/{MISSING}/candidates",
        json_body={"geom": WARSAW},
    )

    # Feedback and steps.
    add(
        "feedback/add", "POST", inv_path + "/feedback", json_body={"text": "left-hand traffic, ignore Europe"}
    )
    add("feedback/empty", "POST", inv_path + "/feedback", json_body={"text": ""})
    add("feedback/long", "POST", inv_path + "/feedback", json_body={"text": "x" * 4001})
    add(
        "feedback/missing-investigation",
        "POST",
        f"/api/geoint/investigations/{MISSING}/feedback",
        json_body={"text": "x"},
    )
    add("read/get-with-clues", "GET", inv_path)
    add("read/get-two-steps", "GET", inv_path, query=[("max_steps", "2")])
    add("read/space", "GET", inv_path + "/space")
    add("read/space-every-kind", "GET", "/api/geoint/investigations/{inv2}/space")
    add("read/steps", "GET", inv_path + "/steps")
    add("read/steps-after", "GET", inv_path + "/steps", query=[("after_seq", "3"), ("limit", "2")])
    add("read/steps-zero-limit", "GET", inv_path + "/steps", query=[("limit", "0")])
    add("read/steps-negative", "GET", inv_path + "/steps", query=[("after_seq", "-1"), ("limit", "1001")])
    add("read/steps-missing", "GET", f"/api/geoint/investigations/{MISSING}/steps")

    # What an `ai` run writes through ctx.geoint.
    call("ctx/read", "read_state", {"investigation_id": "{inv}", "case_id": CASE_A, "max_steps": 3})
    call("ctx/read-other-case", "read_state", {"investigation_id": "{inv}", "case_id": CASE_B})
    call(
        "ctx/record-running",
        "record_run",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "status": "running",
            "skills": ["driving-side@1.0.0", "signs@2.0.0"],
            "used": {"rounds": 1, "input_tokens": 1200},
        },
    )
    call(
        "ctx/record-more",
        "record_run",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "skills": ["signs@2.0.0", "posts@1.0.0"],
            "used": {"tool_calls": 2, "output_tokens": 30},
        },
    )
    call(
        "ctx/record-same-skills",
        "record_run",
        {"investigation_id": "{inv}", "case_id": CASE_A, "skills": ["posts@1.0.0"]},
    )
    call(
        "ctx/record-bad-status",
        "record_run",
        {"investigation_id": "{inv}", "case_id": CASE_A, "status": "confirmed"},
    )
    call(
        "ctx/record-other-case",
        "record_run",
        {"investigation_id": "{inv}", "case_id": CASE_B, "status": "running"},
    )
    call("ctx/record-missing", "record_run", {"investigation_id": MISSING, "case_id": CASE_A})
    call(
        "ctx/clues",
        "add_clues",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "clues": [
                {
                    "type": "driving_side",
                    "value": {"side": "right"},
                    "summary": "cars on the right",
                    "bbox": [0.1, 0.5, 0.4, 0.9],
                    "confidence": 0.8,
                    "constraints": [{"kind": "country_not_in", "value": ["gb", "ie"]}],
                    "skill": "driving-side@1.0.0",
                },
                {"type": "architecture", "confidence": 0.35, "evidence_sha256": CROP},
            ],
        },
    )
    call(
        "ctx/clues-other-case",
        "add_clues",
        {"investigation_id": "{inv}", "case_id": CASE_B, "clues": [{"type": "other"}]},
    )
    call(
        "ctx/clues-bad-frame",
        "add_clues",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "clues": [{"type": "other", "frame_sha256": PDF}, {"type": "other", "frame_sha256": GONE}],
        },
    )
    call(
        "ctx/candidates",
        "add_candidates",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "origin": None,
            "candidates": [
                {
                    "geom": WARSAW,
                    "radius_m": 250.5,
                    "label": "Warsaw again",
                    "confidence": 0.7,
                    "supports": ["{c1}"],
                },
                {"geom": SQUARE, "label": "Masovia", "contradicts": ["{c2}", "{c2}"]},
            ],
        },
    )
    call(
        "ctx/candidates-tool",
        "add_candidates",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "origin": "tool",
            "candidates": [
                {"geom": {"type": "Point", "coordinates": [21.05, 52.25]}, "label": "from a tool"}
            ],
        },
    )
    call(
        "ctx/candidates-bad-clue",
        "add_candidates",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "origin": None,
            "candidates": [{"geom": WARSAW, "supports": ["{vc1}"]}],
        },
    )
    call(
        "ctx/score",
        "score_candidates",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "scores": [
                {"id": "{k1}", "rank": 1, "score": 0.9, "score_parts": {"supports": 0.8, "model": 0.1}},
                {"id": "{k3}", "eliminated_by": "clue x: country_in"},
                {"id": "{k2}", "rank": 2, "score": 0.12345678901},
            ],
        },
    )
    call(
        "ctx/score-missing",
        "score_candidates",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "scores": [{"id": "{k1}"}, {"id": "nope"}, {"id": "{vk1}"}],
        },
    )
    call(
        "ctx/score-other-case",
        "score_candidates",
        {"investigation_id": "{inv}", "case_id": CASE_B, "scores": []},
    )
    call(
        "ctx/step-round",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "round",
            "payload": {"n": 1, "reasoning": "right-hand traffic", "nested": {"b": [1, 2], "a": None}},
        },
    )
    call(
        "ctx/step-operator",
        "run_step",
        {"investigation_id": "{inv}", "case_id": CASE_A, "kind": "operator", "payload": {}},
    )
    call(
        "ctx/step-other-case",
        "run_step",
        {"investigation_id": "{inv}", "case_id": CASE_B, "kind": "round", "payload": {}},
    )
    call(
        "ctx/clue-church",
        "add_clues",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "clues": [
                {
                    "type": "landmark",
                    "summary": "a church",
                    "confidence": 0.9,
                    "constraints": [{"kind": "near_feature", "value": CHURCH}],
                }
            ],
        },
    )
    call(
        "ctx/step-tool-call",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "tool_call",
            "payload": {"tool": "geo_overpass"},
        },
    )
    call(
        "ctx/step-tool-result",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "tool_result",
            "payload": {
                "tool": "geo_overpass",
                "solver": {
                    "near_feature": [{"value": CHURCH, "searched": SEARCHED, "points": [[21.0122, 52.2297]]}]
                },
            },
        },
    )
    call(
        "ctx/step-tool-result-same",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "tool_result",
            "payload": {"tool": "geo_overpass", "solver": {"near_feature": []}},
        },
    )
    call(
        "ctx/step-tool-result-bad",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "tool_result",
            "payload": {"solver": {"near_feature": [{"value": CHURCH}]}},
        },
    )
    call(
        "ctx/step-tool-result-bad-2",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "tool_result",
            "payload": {"solver": {"elsewhere": 1}},
        },
    )
    call(
        "ctx/step-tool-result-truncated",
        "run_step",
        {
            "investigation_id": "{inv}",
            "case_id": CASE_A,
            "kind": "tool_result",
            "payload": {
                "solver": {
                    "near_feature": [{"value": CHURCH, "searched": SEARCHED, "points": [], "truncated": True}]
                }
            },
        },
    )
    call(
        "ctx/record-waiting",
        "record_run",
        {"investigation_id": "{inv}", "case_id": CASE_A, "status": "waiting", "used": {"rounds": 1}},
    )
    call("ctx/read-after", "read_state", {"investigation_id": "{inv}", "case_id": CASE_A, "max_steps": 200})
    add("read/get-after-run", "GET", inv_path)
    add("read/space-after-run", "GET", inv_path + "/space")

    # The agent runtime's state, as heimdall-agent would leave it; closing then advances the agent.
    sql(
        "agent/round-phase",
        'UPDATE geoint.investigation SET agent = \'{"round": 2, "phase": "round", "round_job_id": "01JF000000000000000000JOB1"}\' WHERE id = \'{inv2}\'',
    )
    add("update/close-running", "PATCH", "/api/geoint/investigations/{inv2}", json_body={"status": "closed"})
    add(
        "update/close-again",
        "PATCH",
        "/api/geoint/investigations/{inv2}",
        json_body={"status": "closed", "title": None},
    )
    add(
        "update/reopen-unconfirmed",
        "PATCH",
        "/api/geoint/investigations/{inv2}",
        json_body={"status": "open"},
    )

    # Updates.
    add(
        "update/rename",
        "PATCH",
        inv_path,
        json_body={
            "title": "  Bridge photo ",
            "mode": "autopilot",
            "budget": {"max_rounds": 3, "max_tool_calls": 10, "max_input_tokens": 100000},
        },
    )
    add("update/same-mode", "PATCH", inv_path, json_body={"mode": "autopilot"})
    add("update/nothing", "PATCH", inv_path, json_body={})
    add("update/mode-step", "PATCH", inv_path, json_body={"mode": "step"})
    add("update/bad-status", "PATCH", inv_path, json_body={"status": "running"})
    add("update/empty-title", "PATCH", inv_path, json_body={"title": ""})
    add("update/blank-title", "PATCH", inv_path, json_body={"title": "   "})
    add(
        "update/bad-budget",
        "PATCH",
        inv_path,
        json_body={"budget": {"max_rounds": 101, "max_tool_calls": 1, "max_input_tokens": 1000}},
    )
    add("update/extra", "PATCH", inv_path, json_body={"skills": []})
    add("update/reopen-open", "PATCH", inv_path, json_body={"status": "open"})
    add("update/missing", "PATCH", f"/api/geoint/investigations/{MISSING}", json_body={"title": "x"})
    add("update/missing-empty", "PATCH", f"/api/geoint/investigations/{MISSING}", json_body={})

    # Candidate decisions.
    add(
        "candidate/reject",
        "POST",
        "/api/geoint/candidates/{k3}/reject",
        json_body={"reason": "wrong country"},
    )
    add("candidate/reject-again", "POST", "/api/geoint/candidates/{k3}/reject", json_body={})
    add(
        "candidate/reject-long-reason",
        "POST",
        "/api/geoint/candidates/{k3}/reject",
        json_body={"reason": "r" * 2001},
    )
    add(
        "candidate/confirm-bad-evidence",
        "POST",
        "/api/geoint/candidates/{k1}/confirm",
        json_body={"evidence_sha256": GONE},
    )
    add(
        "candidate/confirm-zero-accuracy",
        "POST",
        "/api/geoint/candidates/{k1}/confirm",
        json_body={"accuracy_m": 0},
    )
    add(
        "candidate/confirm-bad-sha",
        "POST",
        "/api/geoint/candidates/{k1}/confirm",
        json_body={"evidence_sha256": "X"},
    )
    add(
        "candidate/confirm",
        "POST",
        "/api/geoint/candidates/{k1}/confirm",
        json_body={"accuracy_m": 250, "label": " Marszałkowska corner ", "evidence_sha256": CROP},
    )
    add("candidate/confirm-again", "POST", "/api/geoint/candidates/{k1}/confirm", json_body={})
    add("candidate/reject-confirmed", "POST", "/api/geoint/candidates/{k1}/reject", json_body={})
    add("candidate/confirm-area", "POST", "/api/geoint/candidates/{k2}/confirm", json_body={})
    add("candidate/confirm-multi", "POST", "/api/geoint/candidates/{k4}/confirm", json_body={"label": ""})
    call(
        "ctx/write-confirmed",
        "add_clues",
        {"investigation_id": "{inv}", "case_id": CASE_A, "clues": [{"type": "other"}]},
    )
    call(
        "ctx/record-confirmed",
        "record_run",
        {"investigation_id": "{inv}", "case_id": CASE_A, "status": "running"},
    )
    add(
        "candidate/confirm-video",
        "POST",
        "/api/geoint/candidates/{vk1}/confirm",
        json_body={"accuracy_m": 5000000},
    )
    add("candidate/confirm-missing", "POST", f"/api/geoint/candidates/{MISSING}/confirm", json_body={})
    add("candidate/reject-missing", "POST", f"/api/geoint/candidates/{MISSING}/reject", json_body={})
    add("read/get-confirmed", "GET", inv_path)

    # Closed and reopened.
    add("update/close", "PATCH", inv_path, json_body={"status": "closed"})
    add("closed/feedback", "POST", inv_path + "/feedback", json_body={"text": "x"})
    add("closed/clue", "POST", inv_path + "/clues", json_body={"type": "other"})
    add("closed/decide", "POST", "/api/geoint/clues/{c1}/decide", json_body={"status": "rejected"})
    add("closed/candidate", "POST", inv_path + "/candidates", json_body={"geom": WARSAW})
    add("closed/reject", "POST", "/api/geoint/candidates/{k2}/reject", json_body={})
    call(
        "ctx/record-closed",
        "record_run",
        {"investigation_id": "{inv}", "case_id": CASE_A, "status": "running"},
    )
    add("update/reopen", "PATCH", inv_path, json_body={"status": "open"})
    add(
        "update/reopen-kf-not-closed",
        "PATCH",
        "/api/geoint/investigations/{kf}",
        json_body={"status": "open", "title": "renamed first"},
    )
    add("open/list-after", "GET", f"/api/cases/{CASE_A}/geoint/investigations")
    return s


class StubAgent:
    """Stands in for heimdall.jobs.agent.AgentRuntime: records which investigations were advanced."""

    def __init__(self, calls: list[str]) -> None:
        self.calls = calls

    async def advance(self, investigation_id: str) -> None:
        self.calls.append(investigation_id)


def app_for(db: Any, calls: list[str]) -> Any:
    from fastapi import FastAPI
    from fastapi.exceptions import RequestValidationError
    from starlette.exceptions import HTTPException as StarletteHTTPException

    from heimdall.api.deps import current_operator
    from heimdall.api.problems import Problem, handle_http, handle_problem, handle_validation
    from heimdall.api.routes import geoint as geoint_routes
    from heimdall.core.config import Settings

    geoint_routes._agent = lambda _state: StubAgent(calls)  # type: ignore[assignment,return-value]
    app = FastAPI()
    app.state.heimdall = SimpleNamespace(db=db, settings=Settings())
    app.add_exception_handler(Problem, handle_problem)  # type: ignore[arg-type]
    app.add_exception_handler(RequestValidationError, handle_validation)  # type: ignore[arg-type]
    app.add_exception_handler(StarletteHTTPException, handle_http)  # type: ignore[arg-type]
    app.include_router(geoint_routes.router, prefix="/api")
    app.dependency_overrides[current_operator] = lambda: None
    return app


def fill(value: Any, ids: dict[str, str]) -> Any:
    if isinstance(value, str):
        for k, v in ids.items():
            value = value.replace("{" + k + "}", v)
        return value
    if isinstance(value, list):
        return [fill(v, ids) for v in value]
    if isinstance(value, dict):
        return {k: fill(v, ids) for k, v in value.items()}
    return value


async def service_call(db: Any, fn: str, args: dict[str, Any]) -> tuple[int, bytes]:
    """One `ctx.geoint` call: its own transaction, with the run as the writer."""
    from pydantic import TypeAdapter

    from heimdall.geoint import service
    from heimdall.geoint.service import GeointError, Writer
    from heimdall.geoint.types import CandidateIn, CandidateScore, ClueIn, Usage

    w = Writer(actor=AGENT_ACTOR, run_id=RUN1, job_id=JOB1, ai_meta=AI_META)
    inv, case_id = args["investigation_id"], args["case_id"]

    def dump(views: Any) -> bytes:
        if isinstance(views, list):
            return b"[" + b",".join(v.model_dump_json().encode() for v in views) + b"]"
        return views.model_dump_json().encode()

    try:
        async with db.session() as s, s.begin():
            if fn == "read_state":
                out = dump(
                    await service.read_state(s, inv, case_id=case_id, max_steps=args.get("max_steps", 200))
                )
            elif fn == "record_run":
                used = Usage.model_validate(args["used"]) if "used" in args else None
                row = await service.record_run(
                    s,
                    inv,
                    w,
                    case_id=case_id,
                    status=args.get("status"),
                    skills=args.get("skills"),
                    used=used,
                )
                out = dump(service.investigation_view(row))
            elif fn == "run_step":
                row = await service.run_step(
                    s, inv, w, case_id=case_id, kind=args["kind"], payload=args["payload"]
                )
                out = dump(service.step_view(row))
            elif fn == "add_clues":
                rows = await service.add_clues(
                    s, inv, TypeAdapter(list[ClueIn]).validate_python(args["clues"]), w, case_id=case_id
                )
                out = dump([service.clue_view(c) for c in rows])
            elif fn == "add_candidates":
                rows = await service.add_candidates(
                    s,
                    inv,
                    TypeAdapter(list[CandidateIn]).validate_python(args["candidates"]),
                    w,
                    case_id=case_id,
                    origin=args["origin"],
                )
                out = dump([service.candidate_view(c) for c in rows])
            elif fn == "score_candidates":
                rows = await service.score_candidates(
                    s,
                    inv,
                    TypeAdapter(list[CandidateScore]).validate_python(args["scores"]),
                    w,
                    case_id=case_id,
                )
                out = dump([service.candidate_view(c) for c in rows])
            else:
                raise AssertionError(fn)
        return 200, out
    except GeointError as exc:
        return exc.status, json.dumps({"detail": exc.detail}).encode()


STATE_SQL = [
    (
        "state/investigations",
        "SELECT coalesce(json_agg(x ORDER BY x.created_at, x.id), '[]') FROM (SELECT id, case_id, subject_sha256, subject_kind, title, status, mode, budget, used, skills, agent, created_at, updated_at FROM geoint.investigation) x",
    ),
    (
        "state/clues",
        "SELECT coalesce(json_agg(x ORDER BY x.created_at, x.id), '[]') FROM (SELECT id, investigation_id, frame_sha256, type, value, summary, bbox, origin, status, confidence, constraints, skill, run_id, evidence_sha256, ai_meta, created_at, decided_at FROM geoint.clue) x",
    ),
    (
        "state/candidates",
        "SELECT coalesce(json_agg(x ORDER BY x.created_at, x.id), '[]') FROM (SELECT id, investigation_id, ST_AsGeoJSON(geom, 7)::jsonb AS geom, radius_m, label, reasoning, rank, score, score_parts, confidence, status, eliminated_by, supports, contradicts, origin, run_id, ai_meta, entity_id, created_at, decided_at FROM geoint.candidate) x",
    ),
    (
        "state/steps",
        "SELECT coalesce(json_agg(x ORDER BY x.investigation_id, x.seq), '[]') FROM (SELECT investigation_id, seq, kind, payload, run_id, job_id, ts FROM geoint.step) x",
    ),
    (
        "state/entities",
        "SELECT coalesce(json_agg(x ORDER BY x.created_at, x.schema, x.caption), '[]') FROM (SELECT id, case_id, schema, base_schema, caption, fingerprint, merged_into, created_at, updated_at FROM graph.entity WHERE id NOT LIKE 'hd-u-01JF%') x",
    ),
    (
        "state/statements",
        "SELECT coalesce(json_agg(x ORDER BY x.id), '[]') FROM (SELECT id, entity_id, case_id, prop, prop_type, value, value_norm, origin, adapter, run_id, confidence, evidence_sha256, ai_status, observed_at, first_seen, last_seen FROM graph.statement WHERE id <> 1000) x",
    ),
    (
        "state/edges",
        "SELECT coalesce(json_agg(x ORDER BY x.id), '[]') FROM (SELECT id, case_id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed FROM graph.edge) x",
    ),
    (
        "state/audit",
        "SELECT coalesce(json_agg(x ORDER BY x.id), '[]') FROM (SELECT id, actor, action, case_id, subject_type, subject_id, details FROM core.audit_log) x",
    ),
]


SCRATCH = "heimdall_parity_geoint"


def scratch(url: str) -> str:
    from sqlalchemy.engine import make_url

    return make_url(url).set(database=SCRATCH).render_as_string(hide_password=False)


async def run_steps(db: Any) -> list[Any]:
    import contract_api as rec
    import httpx
    from sqlalchemy import text

    calls: list[str] = []
    app = app_for(db, calls)
    ids: dict[str, str] = {}
    raws: list[Any] = []

    def raw_of(
        name: str,
        method: str,
        path: str,
        query: list[tuple[str, str]],
        headers: list[tuple[str, str]],
        body: dict[str, Any],
        status: int,
        ctype: str,
        data: bytes,
    ) -> Any:
        raw = rec.Raw(
            name=name, method=method, path=path, query=query, headers=headers, body=body, poll=False
        )
        raw.status = status
        raw.response_headers = [("content-type", ctype)] if ctype else []
        raw.response_body = data
        return raw

    import os

    transport = httpx.ASGITransport(app=app, raise_app_exceptions=bool(os.environ.get("GEOINT_DEBUG")))
    async with httpx.AsyncClient(transport=transport, base_url="http://test") as client:
        for st in steps():
            path = fill(st["path"], ids)
            headers: list[tuple[str, str]] = []
            content: bytes | None = None
            body: dict[str, Any] = {"kind": "none"}
            if st["raw"] is not None:
                ctype, data = st["raw"]
                data = fill(data, ids)
                headers.append(("content-type", ctype))
                content = data.encode()
                body = {"kind": "text", "text": data}
            elif st["json"] is not ...:
                filled = fill(st["json"], ids)
                headers.append(("content-type", "application/json"))
                content = json.dumps(filled).encode()
                body = {"kind": "json", "json": filled}
            before = len(calls)
            if st["name"].startswith("candidate/confirm"):
                # `confirmedAt` is written to the second: start each confirm in a second of its own,
                # so two runs agree on which confirms share one (the crate's test waits the same way).
                await asyncio.sleep(1 - time.time() % 1 + 0.01)
            if st["method"] == "SQL":
                async with db.session() as s, s.begin():
                    await s.execute(text(body["text"]))
                raws.append(raw_of(st["name"], "SQL", path, [], headers, body, 200, "", b""))
                continue
            if st["method"] == "CALL":
                status, data = await service_call(db, path.lstrip("/"), body["json"])
                raws.append(
                    raw_of(st["name"], "CALL", path, [], headers, body, status, "application/json", data)
                )
                result = json.loads(data)
            else:
                r = await client.request(
                    st["method"], path, params=st["query"] or None, headers=headers, content=content
                )
                ctype = r.headers.get("content-type", "")
                raws.append(
                    raw_of(
                        st["name"],
                        st["method"],
                        path,
                        list(st["query"]),
                        headers,
                        body,
                        r.status_code,
                        ctype,
                        r.content,
                    )
                )
                status = r.status_code
                result = r.json() if "json" in ctype else None
            if len(calls) > before:
                # The agent was asked to advance: an answer of its own, right after the request's.
                adv = {"kind": "json", "json": calls[before:]}
                raws.append(
                    raw_of(
                        st["name"] + "/advanced",
                        "ADVANCE",
                        "/advance",
                        [],
                        [],
                        {"kind": "none"},
                        200,
                        "application/json",
                        json.dumps(adv["json"]).encode(),
                    )
                )
            if st["save"] and status in (200, 201) and isinstance(result, dict):
                ids[st["save"]] = result["id"]
    async with db.session() as s:
        for name, query in STATE_SQL:
            value = (await s.execute(text(query))).scalar_one()
            data = (
                json.dumps(value, ensure_ascii=False).encode()
                if not isinstance(value, str)
                else value.encode()
            )
            raws.append(
                raw_of(
                    name,
                    "SQL",
                    "/state",
                    [],
                    [("content-type", "text/plain")],
                    {"kind": "text", "text": query},
                    200,
                    "application/json",
                    data,
                )
            )
    return raws


async def recreate_database() -> None:
    from sqlalchemy import text
    from sqlalchemy.ext.asyncio import create_async_engine
    from store_fixtures import SUPER_URL

    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
        await conn.execute(text(f'CREATE DATABASE "{SCRATCH}" OWNER heimdall'))
    await engine.dispose()
    engine = create_async_engine(scratch(SUPER_URL), isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS postgis"))
        await conn.execute(text("CREATE EXTENSION IF NOT EXISTS pg_trgm"))
        await conn.execute(text(f'REVOKE ALL ON DATABASE "{SCRATCH}" FROM PUBLIC'))
        await conn.execute(text(f'GRANT CONNECT ON DATABASE "{SCRATCH}" TO heimdall_app'))
    await engine.dispose()


async def drop_database() -> None:
    from sqlalchemy import text
    from sqlalchemy.ext.asyncio import create_async_engine
    from store_fixtures import SUPER_URL

    engine = create_async_engine(SUPER_URL, isolation_level="AUTOCOMMIT")
    async with engine.connect() as conn:
        await conn.execute(text(f'DROP DATABASE IF EXISTS "{SCRATCH}" WITH (FORCE)'))
    await engine.dispose()


def monotonic_ids() -> None:
    """Rows written in one transaction share `created_at` and are read back ordered by id. Python's
    ULIDs are random within a millisecond, so that order (and with it the solver's input order and
    digest) changes from run to run; the crate makes its ids monotonic, and so does this run."""
    from ulid import ULID

    from heimdall.geoint import service

    last = [ULID.from_int(0)]

    def new_id() -> str:
        value = ULID()
        if int(value) <= int(last[0]):
            value = ULID.from_int(int(last[0]) + 1)
        last[0] = value
        return str(value)

    service.new_id = new_id  # type: ignore[assignment]


async def one_run(seed_sql: list[str]) -> list[Any]:
    from sqlalchemy import text
    from store_fixtures import APP_URL, OWNER_URL

    from heimdall.core.db import Database
    from heimdall.geoint import solver

    owner = Database(scratch(OWNER_URL), pool_size=1)
    try:
        async with owner.session() as s, s.begin():
            for stmt in seed_sql:
                await s.execute(text(stmt))
    finally:
        await owner.dispose()
    del solver
    monotonic_ids()
    db = Database(scratch(APP_URL), pool_size=2)
    try:
        return await run_steps(db)
    finally:
        await db.dispose()


def fresh_run(seed_sql: list[str]) -> list[Any]:
    from alembic.config import Config

    from alembic import command

    asyncio.run(recreate_database())
    try:
        cfg = Config(str(ROOT / "backend" / "alembic.ini"))
        cfg.attributes["url"] = scratch(__import__("store_fixtures").OWNER_URL)
        command.upgrade(cfg, "head")
        return asyncio.run(one_run(seed_sql))
    finally:
        asyncio.run(drop_database())


def scenario_fixture() -> dict[str, Any]:
    import contract_api as rec

    seed_sql = seed()
    a, b = fresh_run(seed_sql), fresh_run(seed_sql)
    atoms_a, atoms_b = rec.Atoms(), rec.Atoms()
    for index, (ra, rb) in enumerate(zip(a, b, strict=True)):
        if (ra.name, ra.status) != (rb.name, rb.status):
            raise rec.Refused(f"{ra.name}: the two runs differ")
        rec.find_atoms(rec.body_tree(ra), rec.body_tree(rb), atoms_a, atoms_b, (index, "$"))
    out_a, out_b = rec.masked(a, atoms_a), rec.masked(b, atoms_b)
    if rec.dump_json(out_a, 1) != rec.dump_json(out_b, 1):
        import tempfile

        where = Path(tempfile.mkdtemp(prefix="geoint_parity_"))
        (where / "a.json").write_text(rec.dump_json(out_a, 1))
        (where / "b.json").write_text(rec.dump_json(out_b, 1))
        raise rec.Refused(f"the two runs still differ after masking (see {where})")
    rec.check_bound_before_use(out_a)
    return {
        "version": rec.Num("1"),
        "about": "Written by scripts/rust_parity/geoint_fixtures.py from the Python routes and service. Rerun it; don't edit.",
        "operator": {"username": "operator", "password": "unused"},
        "coverage": {},
        "seed": seed_sql,
        "exchanges": out_a,
    }


# --- output -------------------------------------------------------------------------------------


def build() -> dict[Path, str]:
    import contract_api as rec

    registry = json.dumps(registry_fixture(), indent=1, ensure_ascii=False) + "\n"
    scenario = rec.dump_json(scenario_fixture(), 1) + "\n"
    return {OUT / "registry.json": registry, OUT / "scenario.json": scenario}


def main() -> int:
    sys.path.insert(0, str(HERE))
    args = sys.argv[1:]
    if "--registry-fuzz" in args:
        n = int(args[args.index("--registry-fuzz") + 1])
        RNG.seed(int(args[args.index("--seed") + 1]) if "--seed" in args else None)
        packs = [run_pack(random_pack(i)) for i in range(n)]
        Path(args[args.index("--out") + 1]).write_text(json.dumps({"packs": packs}, ensure_ascii=False))
        return 0
    if "--only" in args:
        part = args[args.index("--only") + 1]
        import contract_api as rec

        body = (
            json.dumps(registry_fixture(), indent=1, ensure_ascii=False) + "\n"
            if part == "registry"
            else rec.dump_json(scenario_fixture(), 1) + "\n"
        )
        path = OUT / f"{part}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        sys.stdout.write(f"wrote {path.relative_to(ROOT)}\n")
        return 0
    files = build()
    if "--check" in args:
        stale = [p for p, body in files.items() if not p.exists() or p.read_text() != body]
        for p in stale:
            sys.stderr.write(
                f"{p} differs from what the Python reference gives; rerun {Path(__file__).name}\n"
            )
        return 1 if stale else 0
    for path, body in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body)
        sys.stdout.write(f"wrote {path.relative_to(ROOT)}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
