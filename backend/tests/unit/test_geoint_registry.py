"""Skills registry, triage selection, progressive loading and lint (GEO-013, docs/13-geolocation.md §5)."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from typer.testing import CliRunner

from heimdall.geoint import registry
from heimdall.geoint.registry import SkillError
from heimdall.geoint.vocab import CLUE_TYPES, ISO_ALPHA2, TOOLS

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

TABLE = {
    "clue": "bollard",
    "checked": "2026-12-18",
    "sources": ["own notes"],
    "values": [
        {"value": "black_top_white_post", "country_in": ["DE", "AT"]},
        {"value": "red_reflector", "country_not_in": ["GB"]},
    ],
}


def make_skill(
    root: Path,
    skill_id: str = "test-posts",
    *,
    version: str = "1.0.0",
    description: str = "Use when posts line a road edge; their shape and colours point to a country.",
    clue_types: tuple[str, ...] = ("bollard",),
    scene_tags: tuple[str, ...] = ("road",),
    regions: tuple[str, ...] = ("*",),
    tools: tuple[str, ...] = ("media_crop",),
    references: tuple[str, ...] = ("references/table.json",),
    body: str | None = None,
    table: object = TABLE,
    toml_extra: str = "",
) -> Path:
    d = root / skill_id
    (d / "references").mkdir(parents=True)

    def toml_list(xs: tuple[str, ...]) -> str:
        return "[" + ", ".join(json.dumps(x) for x in xs) + "]"

    (d / "SKILL.md").write_text(
        f"---\nname: {skill_id}\ndescription: {description}\n---\n"
        + (BODY.format(title=skill_id) if body is None else body),
        encoding="utf-8",
    )
    (d / "skill.toml").write_text(
        f'id = "{skill_id}"\nversion = "{version}"\nclue_types = {toml_list(clue_types)}\n'
        f"scene_tags = {toml_list(scene_tags)}\nregions = {toml_list(regions)}\n"
        f"tools = {toml_list(tools)}\nreferences = {toml_list(references)}\n{toml_extra}",
        encoding="utf-8",
    )
    (d / "references" / "table.json").write_text(json.dumps(table), encoding="utf-8")
    return d


def errors(directory: Path) -> list[str]:
    _, issues = registry.lint_skill(directory)
    return [i.message for i in issues if i.level == "error"]


# ---------- vocabulary ----------


def test_vocabulary_matches_doc_13() -> None:
    assert len(CLUE_TYPES) == 32 and {"house_number_address", "change_over_time", "other"} <= CLUE_TYPES
    assert {"geo_overpass", "geo_suncalc", "revimg_*", "web_search"} <= TOOLS
    assert len(ISO_ALPHA2) == 250  # 249 assigned codes plus XK
    assert {"GB", "XK", "SS", "CW"} <= ISO_ALPHA2
    assert not {"UK", "EU", "SU", "ZZ", "DD"} & ISO_ALPHA2


# ---------- lint ----------


def test_a_good_skill_loads(tmp_path: Path) -> None:
    d = make_skill(tmp_path)
    skill, issues = registry.lint_skill(d)
    assert issues == []
    assert skill is not None
    assert skill.ref == "test-posts@1.0.0"
    assert skill.clue_types == ("bollard",) and skill.tools == ("media_crop",)
    assert skill.digest == registry.digest(d)


@pytest.mark.parametrize(
    ("kwargs", "expected"),
    [
        ({"version": "1.0"}, "not semver"),
        ({"description": "Too short."}, "description must be"),
        ({"clue_types": ("bollards",)}, "unknown clue type 'bollards'"),
        ({"clue_types": ()}, "clue_types is empty"),
        ({"scene_tags": ("beach",)}, "unknown scene tag"),
        ({"regions": ("UK",)}, "'UK' is not an ISO"),
        ({"regions": ()}, "regions is empty"),
        ({"tools": ("media_crop", "geo_googlemaps")}, "unknown tool 'geo_googlemaps'"),
        ({"tools": ()}, "names tools skill.toml does not declare: media_crop"),
        ({"references": ()}, "references is empty"),
        (
            {"references": ("references/missing.md", "references/table.json")},
            "references/missing.md is missing",
        ),
        ({"references": ("../outside.md", "references/table.json")}, "not under references/"),
        ({"references": ("references/../../x.md", "references/table.json")}, "points outside the skill"),
        ({"toml_extra": "priority = 1\n"}, "unknown priority"),
        ({"body": "# no sections\n"}, "missing '## Find it'"),
        (
            {"body": BODY.format(title="x") + "\nSee `references/other.md`.\n"},
            "references skill.toml does not declare",
        ),
        ({"table": {**TABLE, "clue": "vehicle"}}, "not in the skill's clue_types"),
        ({"table": {**TABLE, "clue": "cars"}}, "is not a clue type"),
        ({"table": {**TABLE, "checked": "last week"}}, "not an ISO date"),
        ({"table": {**TABLE, "sources": []}}, "no sources"),
        ({"table": {**TABLE, "values": []}}, "no values"),
        ({"table": {**TABLE, "values": [TABLE["values"][0], TABLE["values"][0]]}}, "listed twice"),
        (
            {"table": {**TABLE, "values": [{"value": "x", "country_in": ["DE", "UK"]}]}},
            "not ISO 3166-1 alpha-2: UK",
        ),
        ({"table": {**TABLE, "values": [{"value": "x", "country_in": ["DE", "DE"]}]}}, "duplicate country"),
        ({"table": {**TABLE, "values": [{"value": "x"}]}}, "exactly one of"),
        ({"body": BODY.format(title="x") + "\napi_key = 'abcdefghijklmnopqrstuvwx'\n"}, "shaped like a key"),
        ({"body": BODY.format(title="x") + "\nsk-ant-api03-abcdefghijkl\n"}, "shaped like a key"),
    ],
)
def test_lint_catches(tmp_path: Path, kwargs: dict[str, object], expected: str) -> None:
    d = make_skill(tmp_path, **kwargs)  # pyright: ignore[reportArgumentType]
    found = errors(d)
    assert any(expected in e for e in found), found
    skill, _ = registry.lint_skill(d)
    assert skill is None


def test_lint_catches_identity_mismatches(tmp_path: Path) -> None:
    d = make_skill(tmp_path)
    md = d / "SKILL.md"
    md.write_text(md.read_text().replace("name: test-posts", "name: other\nextra: 1"), encoding="utf-8")
    toml = d / "skill.toml"
    toml.write_text(toml.read_text().replace('id = "test-posts"', 'id = "posts"'), encoding="utf-8")
    found = errors(d)
    assert any("frontmatter keys" in e for e in found)
    assert any("frontmatter name 'other'" in e for e in found)
    assert any("skill.toml id 'posts'" in e for e in found)


def test_lint_catches_bad_names_and_missing_files(tmp_path: Path) -> None:
    assert any("kebab-case" in e for e in errors(make_skill(tmp_path, "Bad_Name")))
    empty = tmp_path / "empty-skill"
    empty.mkdir()
    assert errors(empty) == ["no SKILL.md"]
    no_front = make_skill(tmp_path, "no-front")
    (no_front / "SKILL.md").write_text("# just text\n", encoding="utf-8")
    assert errors(no_front) == ["SKILL.md has no YAML frontmatter"]
    no_toml = make_skill(tmp_path, "no-toml")
    (no_toml / "skill.toml").unlink()
    assert errors(no_toml) == ["no skill.toml"]


def test_an_orchestrator_has_its_own_shape(tmp_path: Path) -> None:
    d = make_skill(
        tmp_path,
        clue_types=("other",),
        body="# Workflow\nRun the others. Ask `media_crop`.\n",
        table={**TABLE, "clue": "other"},
    )
    assert errors(d) == []


def test_undeclared_reference_files_are_a_warning(tmp_path: Path) -> None:
    d = make_skill(tmp_path)
    (d / "references" / "draft.md").write_text("notes", encoding="utf-8")
    skill, issues = registry.lint_skill(d)
    assert skill is not None
    assert [(i.level, i.message) for i in issues] == [
        ("warning", "references/draft.md is not declared in skill.toml, so the agent can't ask for it")
    ]


def test_examples_are_not_part_of_the_version(tmp_path: Path) -> None:
    d = make_skill(tmp_path)
    before = registry.digest(d)
    (d / "examples").mkdir()
    (d / "examples" / "a.jpg").write_bytes(b"\xff\xd8")
    assert registry.digest(d) == before
    (d / "references" / "table.json").write_text(json.dumps({**TABLE, "checked": "2026-12-19"}))
    assert registry.digest(d) != before


# ---------- loading ----------


def test_broken_and_duplicate_skills_are_skipped(tmp_path: Path) -> None:
    builtin, extra = tmp_path / "builtin", tmp_path / "extra"
    make_skill(builtin, "test-posts")
    make_skill(extra, "test-posts", version="2.0.0")
    make_skill(extra, "broken-one", clue_types=("nope",))
    make_skill(extra, "operator-skill")
    (extra / ".hidden").mkdir()
    (extra / "__pycache__").mkdir()
    loaded = registry.load(builtin, extra, locks=False)
    assert sorted(loaded.skills) == ["operator-skill", "test-posts"]
    assert loaded.get("test-posts").source == "builtin" and loaded.get("test-posts").version == "1.0.0"
    assert loaded.get("operator-skill").source == "extra"
    messages = [str(i) for i in loaded.issues]
    assert any("broken-one" in m and "unknown clue type" in m for m in messages)
    assert any("duplicates a skill already loaded" in m for m in messages)


def test_missing_extra_dir_is_empty(tmp_path: Path) -> None:
    make_skill(tmp_path / "builtin")
    loaded = registry.load(tmp_path / "builtin", tmp_path / "nope", locks=False)
    assert list(loaded.skills) == ["test-posts"]


def test_get_registry_uses_the_extra_dir_setting(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from heimdall.core.config import get_settings

    make_skill(tmp_path, "operator-skill")
    monkeypatch.setenv("HEIMDALL_GEOINT__EXTRA_SKILLS_DIR", str(tmp_path))
    get_settings.cache_clear()
    registry.reset_registry()
    try:
        loaded = registry.get_registry()
        assert loaded.get("operator-skill").source == "extra"
        assert registry.get_registry() is loaded
    finally:
        get_settings.cache_clear()
        registry.reset_registry()


# ---------- version lock ----------


def test_the_lock_requires_a_version_bump(tmp_path: Path) -> None:
    pack = tmp_path / "pack"
    d = make_skill(pack)
    lock = pack / registry.LOCK_NAME
    unlocked = registry.load(tmp_path / "none", pack, locks=False)
    lock.write_text(registry.render_lock(unlocked), encoding="utf-8")
    assert registry.load(tmp_path / "none", pack).issues == []

    body = d / "SKILL.md"
    body.write_text(body.read_text() + "\nMore advice.\n", encoding="utf-8")
    assert [i.message for i in registry.load(tmp_path / "none", pack).issues] == [
        "changed without a version bump (still 1.0.0)"
    ]

    toml = d / "skill.toml"
    toml.write_text(toml.read_text().replace('"1.0.0"', '"1.1.0"'), encoding="utf-8")
    assert (
        "run `heimdall geoint skills lint --update-lock`"
        in registry.load(tmp_path / "none", pack).issues[0].message
    )

    toml.write_text(toml.read_text().replace('"1.1.0"', '"0.9.0"'), encoding="utf-8")
    assert "version went down" in registry.load(tmp_path / "none", pack).issues[0].message


def test_each_directory_has_its_own_lock(tmp_path: Path) -> None:
    builtin, pack = tmp_path / "builtin", tmp_path / "pack"
    make_skill(builtin, "bundled-one")
    make_skill(pack)
    (pack / registry.LOCK_NAME).write_text(
        json.dumps({"gone-skill": {"version": "1.0.0", "sha256": "0" * 64}}), encoding="utf-8"
    )
    issues = registry.load(builtin, pack).issues
    assert [(i.skill, i.level) for i in issues] == [
        ("bundled-one", "error"),  # no lock next to the bundled skills
        ("test-posts", "error"),
        ("gone-skill", "warning"),
    ]
    assert registry.load(tmp_path / "none", tmp_path / "also-none").issues == []


# ---------- triage selection and progressive loading ----------


@pytest.fixture
def reg(tmp_path: Path) -> registry.SkillRegistry:
    make_skill(tmp_path, "always-on", scene_tags=("any",))
    make_skill(tmp_path, "no-tags", scene_tags=())
    make_skill(tmp_path, "road-only", scene_tags=("road",))
    make_skill(tmp_path, "nature-only", scene_tags=("nature",))
    make_skill(tmp_path, "japan-only", scene_tags=("road",), regions=("JP",))
    make_skill(tmp_path, "streetview-cams", scene_tags=("any", "streetview_meta"))
    return registry.load(tmp_path, locks=False)


def picked(selection: list[registry.Selected]) -> dict[str, tuple[str, bool]]:
    return {s.skill.id: (s.reason, s.downweighted) for s in selection}


def test_catalogue_is_what_triage_sees(reg: registry.SkillRegistry) -> None:
    lines = reg.render_catalogue().splitlines()
    assert len(lines) == 6
    assert lines[0].startswith("- always-on@1.0.0: Use when posts line a road edge")
    assert "Find it" not in reg.render_catalogue()  # bodies load only when picked


def test_select_by_scene(reg: registry.SkillRegistry) -> None:
    assert picked(reg.select(["road"])) == {
        "always-on": ("always", False),
        "japan-only": ("scene", False),
        "no-tags": ("always", False),
        "road-only": ("scene", False),
        "streetview-cams": ("always", True),
    }
    assert "streetview-cams" in picked(reg.select(["streetview_meta"]))
    assert picked(reg.select(["streetview_meta"]))["streetview-cams"] == ("always", False)


def test_select_honours_requests_and_regions(reg: registry.SkillRegistry) -> None:
    selection = reg.select(["urban"], requested=["nature-only", "made-up", "nature-only"])
    assert selection[0].skill.id == "nature-only" and selection[0].reason == "requested"
    assert "made-up" not in picked(selection)
    assert "japan-only" not in picked(reg.select(["road"], countries=["de", "AT"]))
    assert "japan-only" in picked(reg.select(["road"], countries=["JP"]))


def test_render_skill_and_references(reg: registry.SkillRegistry) -> None:
    text = reg.render_skill("road-only")
    assert text.startswith("## Skill road-only@1.0.0\n")
    assert "`references/table.json`" in text and "## Find it" in text
    table = json.loads(reg.read_reference("road-only", "table.json"))
    assert table["clue"] == "bollard"
    assert reg.read_reference("road-only", "references/table.json")
    with pytest.raises(SkillError, match="no reference"):
        reg.read_reference("road-only", "../SKILL.md")
    with pytest.raises(SkillError, match="no reference"):
        reg.read_reference("road-only", "secret.txt")
    with pytest.raises(SkillError, match="no skill named"):
        reg.render_skill("nope")


def test_resolve_a_clue_ref(reg: registry.SkillRegistry) -> None:
    assert reg.resolve("road-only@1.0.0").id == "road-only"
    assert reg.resolve("road-only").id == "road-only"
    with pytest.raises(SkillError, match=r"is at 1\.0\.0, not 0\.9\.0"):
        reg.resolve("road-only@0.9.0")


# ---------- CLI ----------


def test_cli_lint(tmp_path: Path) -> None:
    from heimdall.cli import app

    ok = CliRunner().invoke(app, ["geoint", "skills", "lint"])
    assert ok.exit_code == 0, ok.output
    assert "0 errors" in ok.output

    make_skill(tmp_path, "broken-one", tools=("geo_googlemaps", "media_crop"))
    bad = CliRunner().invoke(app, ["geoint", "skills", "lint", "--extra", str(tmp_path)])
    assert bad.exit_code == 1
    assert "ERROR broken-one: unknown tool 'geo_googlemaps'" in bad.output


def test_cli_update_lock(tmp_path: Path) -> None:
    from heimdall.cli import app

    make_skill(tmp_path)
    unlocked = CliRunner().invoke(app, ["geoint", "skills", "lint", "--extra", str(tmp_path)])
    assert unlocked.exit_code == 1 and "not in skills.lock.json" in unlocked.output
    locked = CliRunner().invoke(app, ["geoint", "skills", "lint", "--extra", str(tmp_path), "--update-lock"])
    assert locked.exit_code == 0, locked.output
    assert json.loads((tmp_path / registry.LOCK_NAME).read_text())["test-posts"]["version"] == "1.0.0"
    clean = CliRunner().invoke(app, ["geoint", "skills", "lint", "--extra", str(tmp_path)])
    assert clean.exit_code == 0 and "1 skills loaded, 0 errors" in clean.output


def test_cli_show(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from heimdall.cli import app
    from heimdall.core.config import get_settings

    make_skill(tmp_path, "road-only")
    monkeypatch.setenv("HEIMDALL_GEOINT__EXTRA_SKILLS_DIR", str(tmp_path))
    get_settings.cache_clear()
    registry.reset_registry()
    try:
        shown = CliRunner().invoke(app, ["geoint", "skills", "show", "road-only"])
        assert shown.exit_code == 0, shown.output
        assert "## Skill road-only@" in shown.output
        missing = CliRunner().invoke(app, ["geoint", "skills", "show", "nope"])
        assert missing.exit_code != 0
    finally:
        get_settings.cache_clear()
        registry.reset_registry()
