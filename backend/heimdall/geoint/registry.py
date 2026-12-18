"""Geolocation skills registry (GEO-013, docs/13-geolocation.md §5, ADR-0029).

A skill is a directory `<id>/` with `SKILL.md` (frontmatter `name`, `description`, then instructions),
`skill.toml` (Heimdall metadata) and `references/` (notes and JSON tables). Heimdall ships no skills of
its own: the operator's skill pack is a directory of packages mounted at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR`
(ADR-0029). `skills/` next to this module is still read, for packages bundled into a build.

- `lint` checks packages and returns every problem found. `load` lints and keeps the valid skills, so
  one broken operator skill never takes the workbench down.
- Progressive disclosure: triage sees only `catalogue` (id, version, description). `select` picks the
  skills for a scene, `render_skill` gives a picked skill's body, and `read_reference` one of its
  declared reference files when the agent asks for it by name.
- Every clue records `Skill.ref` (`id@version`). Each skill directory pins its own packages in a
  `skills.lock.json` at its root, by version and content hash, so a change without a version bump fails
  the lint.
"""

from __future__ import annotations

import hashlib
import json
import re
import tomllib
from collections.abc import Iterable, Sequence
from dataclasses import dataclass, field
from datetime import date
from pathlib import Path
from typing import Any, Literal

import yaml

from heimdall.geoint.vocab import ANY_SCENE, CLUE_TYPES, ISO_ALPHA2, SCENE_TAGS, STREETVIEW_META, TOOLS

BUILTIN_DIR = Path(__file__).parent / "skills"
LOCK_NAME = "skills.lock.json"

TOML_KEYS = frozenset({"id", "version", "clue_types", "scene_tags", "regions", "tools", "references"})
FRONTMATTER_KEYS = frozenset({"name", "description"})
BODY_SECTIONS = (
    "## Find it",
    "## Read it",
    "## What it implies",
    "## Confusions",
    "## When not to trust it",
    "## Sources",
)
DESCRIPTION_LEN = (40, 1024)
MAX_REFERENCE_BYTES = 512 * 1024
MAX_SKILL_MD_BYTES = 64 * 1024

_SEMVER = re.compile(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)")
_KEBAB = re.compile(r"[a-z0-9]+(-[a-z0-9]+)*")
_FRONTMATTER = re.compile(r"---\n(.*?)\n---\n(.*)", re.S)
_BODY_TOOL = re.compile(r"`((?:media|geo|web)_[a-z_]+|revimg_\*)`")
_BODY_REF = re.compile(r"`(references/[^`\s]+)`")
# Key-shaped strings. The secret guard checks every prompt before it is sent (06 §7); this catches a
# key pasted into a skill at review time instead.
_SECRET_SHAPES = re.compile(
    r"sk-ant-[A-Za-z0-9_-]{8,}|sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35}"
    r"|gh[pousr]_[A-Za-z0-9]{30,}|xox[baprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----"
    r"|(?i:(?:api[_-]?key|secret|token|password)\s*[:=]\s*['\"]?[A-Za-z0-9_\-]{16,})"
)

Source = Literal["builtin", "extra"]


class SkillError(Exception):
    pass


@dataclass(frozen=True)
class LintIssue:
    skill: str
    message: str
    level: Literal["error", "warning"] = "error"

    def __str__(self) -> str:
        return f"{self.level.upper()} {self.skill}: {self.message}"


@dataclass(frozen=True)
class Skill:
    id: str
    version: str
    description: str
    body: str
    clue_types: tuple[str, ...]
    scene_tags: tuple[str, ...]
    regions: tuple[str, ...]
    tools: tuple[str, ...]
    references: tuple[str, ...]
    path: Path
    source: Source
    digest: str

    @property
    def ref(self) -> str:
        """What a clue records as the skill it came from."""
        return f"{self.id}@{self.version}"

    @property
    def always_offered(self) -> bool:
        return not self.scene_tags or ANY_SCENE in self.scene_tags

    @property
    def streetview_only(self) -> bool:
        return STREETVIEW_META in self.scene_tags


@dataclass(frozen=True)
class Selected:
    skill: Skill
    reason: Literal["requested", "always", "scene"]
    downweighted: bool  # tagged streetview_meta, and the subject is not a Street View capture


@dataclass
class SkillRegistry:
    skills: dict[str, Skill] = field(default_factory=dict)
    issues: list[LintIssue] = field(default_factory=list)

    def get(self, skill_id: str) -> Skill:
        try:
            return self.skills[skill_id]
        except KeyError:
            raise SkillError(f"no skill named {skill_id!r}") from None

    def resolve(self, ref: str) -> Skill:
        """A clue's `id@version`. Only the current version is loaded; an older one is an error (the
        trail keeps the version that was used, not the text)."""
        skill_id, _, version = ref.partition("@")
        skill = self.get(skill_id)
        if version and version != skill.version:
            raise SkillError(f"{skill_id} is at {skill.version}, not {version}")
        return skill

    def catalogue(self) -> list[Skill]:
        return [self.skills[k] for k in sorted(self.skills)]

    def render_catalogue(self) -> str:
        """The block every triage prompt gets: one line per skill, nothing loaded yet."""
        return "\n".join(f"- {s.ref}: {s.description}" for s in self.catalogue())

    def select(
        self,
        scene_tags: Iterable[str],
        *,
        requested: Iterable[str] = (),
        countries: Iterable[str] | None = None,
    ) -> list[Selected]:
        """Triage selection: the skills the model asked for, the always-offered ones, and the ones whose
        scene tags match. Region-specific skills drop out once `countries` (the current candidate
        country set, if known) leaves their regions. Unknown requested ids are ignored."""
        tags = set(scene_tags)
        streetview = STREETVIEW_META in tags
        wanted = [r for r in dict.fromkeys(requested) if r in self.skills]
        allowed = None if countries is None else {c.upper() for c in countries}
        out: list[Selected] = []
        for skill in [self.skills[r] for r in wanted] + [s for s in self.catalogue() if s.id not in wanted]:
            if allowed is not None and "*" not in skill.regions and not allowed & set(skill.regions):
                continue
            if skill.id in wanted:
                reason: Literal["requested", "always", "scene"] = "requested"
            elif skill.always_offered:
                reason = "always"
            elif tags & set(skill.scene_tags):
                reason = "scene"
            else:
                continue
            out.append(Selected(skill, reason, downweighted=skill.streetview_only and not streetview))
        return out

    def render_skill(self, skill_id: str) -> str:
        """A picked skill's instructions, for a round prompt."""
        skill = self.get(skill_id)
        refs = ", ".join(f"`{r}`" for r in skill.references) or "none"
        tools = ", ".join(f"`{t}`" for t in skill.tools) or "none"
        return (
            f"## Skill {skill.ref}\n"
            f"Clue types: {', '.join(skill.clue_types)}. Tools: {tools}. References: {refs}.\n\n"
            f"{skill.body.strip()}\n"
        )

    def read_reference(self, skill_id: str, name: str) -> str:
        """One reference file, by the name the skill declares (`references/x.json` or `x.json`)."""
        skill = self.get(skill_id)
        wanted = name if name.startswith("references/") else f"references/{name}"
        if wanted not in skill.references:
            raise SkillError(f"{skill.id} has no reference {name!r}")
        path = _inside(skill.path, wanted)
        if path is None:
            raise SkillError(f"{skill.id}: {wanted} is outside the skill")
        return path.read_text(encoding="utf-8")


# ---------- loading and lint ----------


def skill_dirs(root: Path) -> list[Path]:
    """Package directories under `root` (hidden and dunder directories are not packages)."""
    if not root.is_dir():
        return []
    return sorted(p for p in root.iterdir() if p.is_dir() and not p.name.startswith((".", "_")))


def load(builtin: Path = BUILTIN_DIR, extra: Path | None = None, *, locks: bool = True) -> SkillRegistry:
    """Lint every package and keep the ones without errors. Built-ins win an id clash. With `locks`, each
    directory that holds skills is checked against the `skills.lock.json` at its root."""
    registry = SkillRegistry()
    roots: list[tuple[Path, Source]] = [(builtin, "builtin")]
    if extra is not None:
        roots.append((extra, "extra"))
    for root, source in roots:
        for directory in skill_dirs(root):
            skill, issues = lint_skill(directory, source)
            registry.issues.extend(issues)
            if skill is None or any(i.level == "error" for i in issues):
                continue
            if skill.id in registry.skills:
                registry.issues.append(
                    LintIssue(skill.id, f"{directory} duplicates a skill already loaded; skipped")
                )
                continue
            registry.skills[skill.id] = skill
    if locks:
        for root, source in roots:
            if skill_dirs(root) or (root / LOCK_NAME).is_file():
                registry.issues.extend(check_lock(registry, read_lock(root / LOCK_NAME), source))
    return registry


def lint(builtin: Path = BUILTIN_DIR, extra: Path | None = None, *, locks: bool = True) -> list[LintIssue]:
    return load(builtin, extra, locks=locks).issues


def lint_skill(directory: Path, source: Source = "builtin") -> tuple[Skill | None, list[LintIssue]]:
    name = directory.name
    issues: list[LintIssue] = []

    def err(message: str) -> None:
        issues.append(LintIssue(name, message))

    def warn(message: str) -> None:
        issues.append(LintIssue(name, message, "warning"))

    if not _KEBAB.fullmatch(name):
        err("directory name is not kebab-case")

    # SKILL.md
    skill_md = directory / "SKILL.md"
    if not skill_md.is_file():
        err("no SKILL.md")
        return None, issues
    if skill_md.stat().st_size > MAX_SKILL_MD_BYTES:
        err(f"SKILL.md is over {MAX_SKILL_MD_BYTES} bytes")
    text = skill_md.read_text(encoding="utf-8")
    m = _FRONTMATTER.match(text)
    if not m:
        err("SKILL.md has no YAML frontmatter")
        return None, issues
    try:
        meta: Any = yaml.safe_load(m[1])
    except yaml.YAMLError as exc:
        err(f"SKILL.md frontmatter is not YAML: {exc}")
        return None, issues
    body = m[2]
    if not isinstance(meta, dict):
        err("SKILL.md frontmatter is not a mapping")
        return None, issues
    front: dict[str, Any] = {str(k): v for k, v in meta.items()}  # pyright: ignore[reportUnknownVariableType, reportUnknownArgumentType]
    if set(front) != FRONTMATTER_KEYS:
        err(f"frontmatter keys must be {sorted(FRONTMATTER_KEYS)}, not {sorted(front)}")
    if front.get("name") != name:
        err(f"frontmatter name {front.get('name')!r} is not the directory name")
    description = front.get("description")
    if not isinstance(description, str) or not (
        DESCRIPTION_LEN[0] <= len(description.strip()) <= DESCRIPTION_LEN[1]
    ):
        err(f"description must be text of {DESCRIPTION_LEN[0]} to {DESCRIPTION_LEN[1]} characters")
        description = ""

    # skill.toml
    toml_path = directory / "skill.toml"
    if not toml_path.is_file():
        err("no skill.toml")
        return None, issues
    try:
        toml = tomllib.loads(toml_path.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as exc:
        err(f"skill.toml: {exc}")
        return None, issues
    if set(toml) != TOML_KEYS:
        missing, extra = TOML_KEYS - set(toml), set(toml) - TOML_KEYS
        err(
            "skill.toml keys: "
            + "; ".join(
                p
                for p in (
                    f"missing {', '.join(sorted(missing))}" if missing else "",
                    f"unknown {', '.join(sorted(extra))}" if extra else "",
                )
                if p
            )
        )
    if toml.get("id") != name:
        err(f"skill.toml id {toml.get('id')!r} is not the directory name")
    version = toml.get("version")
    if not isinstance(version, str) or not _SEMVER.fullmatch(version):
        err(f"version {version!r} is not semver (MAJOR.MINOR.PATCH)")
        version = "0.0.0"

    clue_types = _str_list(toml, "clue_types", err)
    if not clue_types:
        err("clue_types is empty")
    for c in clue_types:
        if c not in CLUE_TYPES:
            err(f"unknown clue type {c!r} (docs/13 §5.3)")
    scene_tags = _str_list(toml, "scene_tags", err)
    for t in scene_tags:
        if t not in SCENE_TAGS:
            err(f"unknown scene tag {t!r}")
    regions = _str_list(toml, "regions", err)
    if regions != ["*"]:
        if not regions:
            err('regions is empty; use ["*"] for everywhere')
        for r in regions:
            if r not in ISO_ALPHA2:
                err(f"region {r!r} is not an ISO 3166-1 alpha-2 code")
    tools = _str_list(toml, "tools", err)
    for t in tools:
        if t not in TOOLS:
            err(f"unknown tool {t!r} (docs/13 §6)")
    references = _str_list(toml, "references", err)
    if not references:
        err("references is empty")

    # body
    if clue_types != ["other"]:  # an orchestrator (emits only `other`) has its own shape
        for section in BODY_SECTIONS:
            if section not in body:
                err(f"SKILL.md is missing {section!r}")
    named_tools = set(_BODY_TOOL.findall(body))
    if undeclared := sorted(named_tools - set(tools)):
        err(f"SKILL.md names tools skill.toml does not declare: {', '.join(undeclared)}")
    named_refs = set(_BODY_REF.findall(body))
    if undeclared := sorted(named_refs - set(references)):
        err(f"SKILL.md names references skill.toml does not declare: {', '.join(undeclared)}")

    # references
    for ref in references:
        if not ref.startswith("references/"):
            err(f"reference {ref!r} is not under references/")
            continue
        path = _inside(directory, ref)
        if path is None:
            err(f"reference {ref!r} points outside the skill")
            continue
        if not path.is_file():
            err(f"reference {ref} is missing")
            continue
        if path.stat().st_size > MAX_REFERENCE_BYTES:
            err(f"reference {ref} is over {MAX_REFERENCE_BYTES} bytes")
            continue
        if path.suffix == ".json":
            for message in _lint_table(path, clue_types):
                err(f"{ref}: {message}")
    ref_dir = directory / "references"
    if ref_dir.is_dir():
        for path in sorted(p for p in ref_dir.rglob("*") if p.is_file()):
            rel = path.relative_to(directory).as_posix()
            if rel not in references:
                warn(f"{rel} is not declared in skill.toml, so the agent can't ask for it")

    # secrets
    for path in _content_files(directory):
        try:
            content = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            err(f"{path.relative_to(directory).as_posix()} is not UTF-8 text")
            continue
        if _SECRET_SHAPES.search(content):
            err(f"{path.relative_to(directory).as_posix()} contains something shaped like a key or secret")

    if any(i.level == "error" for i in issues):
        return None, issues
    return (
        Skill(
            id=name,
            version=version,
            description=" ".join(str(description).split()),
            body=body,
            clue_types=tuple(clue_types),
            scene_tags=tuple(scene_tags),
            regions=tuple(regions),
            tools=tuple(tools),
            references=tuple(references),
            path=directory,
            source=source,
            digest=digest(directory),
        ),
        issues,
    )


def _str_list(toml: dict[str, Any], key: str, err: Any) -> list[str]:
    value = toml.get(key, [])
    if not isinstance(value, list) or not all(isinstance(v, str) for v in value):  # pyright: ignore[reportUnknownVariableType]
        err(f"{key} must be a list of strings")
        return []
    items: list[str] = value  # pyright: ignore[reportUnknownVariableType]
    if len(set(items)) != len(items):
        err(f"{key} has duplicates")
    return items


def _lint_table(path: Path, clue_types: Sequence[str]) -> list[str]:
    """A JSON reference table maps clue values to ISO alpha-2 country sets (ADR-0029)."""
    try:
        doc: Any = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        return [f"not JSON: {exc}"]
    if not isinstance(doc, dict):
        return ["not a JSON object"]
    out: list[str] = []
    clue = doc.get("clue")  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
    if clue not in CLUE_TYPES:
        out.append(f"clue {clue!r} is not a clue type")
    elif clue not in clue_types:
        out.append(f"clue {clue!r} is not in the skill's clue_types")
    checked = doc.get("checked")  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
    try:
        date.fromisoformat(str(checked))  # pyright: ignore[reportUnknownArgumentType]
    except ValueError:
        out.append(f"checked {checked!r} is not an ISO date")
    if not doc.get("sources"):  # pyright: ignore[reportUnknownMemberType]
        out.append("no sources")
    values: Any = doc.get("values")  # pyright: ignore[reportUnknownMemberType]
    if not isinstance(values, list) or not values:
        return [*out, "no values"]
    seen: set[str] = set()
    for entry in values:  # pyright: ignore[reportUnknownVariableType]
        if not isinstance(entry, dict) or not isinstance(entry.get("value"), str):  # pyright: ignore[reportUnknownMemberType]
            out.append("an entry has no text `value`")
            continue
        value: str = entry["value"]  # pyright: ignore[reportUnknownVariableType]
        if value in seen:
            out.append(f"{value}: listed twice")
        seen.add(value)
        sets = [k for k in ("country_in", "country_not_in") if k in entry]
        if len(sets) != 1:
            out.append(f"{value}: needs exactly one of country_in, country_not_in")
            continue
        countries: Any = entry[sets[0]]
        if not isinstance(countries, list) or not countries:
            out.append(f"{value}: empty country set")
            continue
        if bad := sorted({str(c) for c in countries if c not in ISO_ALPHA2}):  # pyright: ignore[reportUnknownVariableType]
            out.append(f"{value}: not ISO 3166-1 alpha-2: {', '.join(bad)}")
        if len(set(countries)) != len(countries):  # pyright: ignore[reportUnknownArgumentType]
            out.append(f"{value}: duplicate country")
    return out


def _inside(directory: Path, rel: str) -> Path | None:
    path = (directory / rel).resolve()
    return path if path.is_relative_to(directory.resolve()) else None


def _content_files(directory: Path) -> list[Path]:
    """What a skill's version covers: SKILL.md, skill.toml and references/ (not examples/)."""
    files = [directory / "SKILL.md", directory / "skill.toml"]
    ref_dir = directory / "references"
    if ref_dir.is_dir():
        files += sorted(p for p in ref_dir.rglob("*") if p.is_file())
    return [f for f in files if f.is_file()]


def digest(directory: Path) -> str:
    """SHA-256 over the skill's content files, path and bytes, in path order."""
    h = hashlib.sha256()
    for path in _content_files(directory):
        rel = path.relative_to(directory).as_posix().encode()
        data = path.read_bytes()
        h.update(len(rel).to_bytes(4, "big") + rel + len(data).to_bytes(8, "big") + data)
    return h.hexdigest()


# ---------- version lock ----------


def read_lock(path: Path) -> dict[str, dict[str, str]]:
    if not path.is_file():
        return {}
    doc: Any = json.loads(path.read_text(encoding="utf-8"))
    return {str(k): {"version": str(v["version"]), "sha256": str(v["sha256"])} for k, v in doc.items()}  # pyright: ignore[reportUnknownVariableType, reportUnknownMemberType]


def render_lock(registry: SkillRegistry, source: Source = "extra") -> str:
    doc = {
        s.id: {"version": s.version, "sha256": s.digest} for s in registry.catalogue() if s.source == source
    }
    return json.dumps(doc, indent=2, sort_keys=True) + "\n"


def _semver(v: str) -> tuple[int, ...]:
    return tuple(int(p) for p in v.split("."))


def check_lock(
    registry: SkillRegistry, locked: dict[str, dict[str, str]], source: Source = "extra"
) -> list[LintIssue]:
    """A skill from `source` whose content changed must have a higher version, and that directory's
    lock must say so."""
    out: list[LintIssue] = []
    pinned = {s.id: s for s in registry.catalogue() if s.source == source}
    for skill_id, skill in pinned.items():
        entry = locked.get(skill_id)
        if entry is None:
            out.append(
                LintIssue(
                    skill_id, "not in skills.lock.json; run `heimdall geoint skills lint --update-lock`"
                )
            )
        elif entry["sha256"] != skill.digest and entry["version"] == skill.version:
            out.append(LintIssue(skill_id, f"changed without a version bump (still {skill.version})"))
        elif _semver(skill.version) < _semver(entry["version"]):
            out.append(LintIssue(skill_id, f"version went down from {entry['version']} to {skill.version}"))
        elif entry["version"] != skill.version or entry["sha256"] != skill.digest:
            out.append(
                LintIssue(
                    skill_id,
                    f"bumped to {skill.version}; run `heimdall geoint skills lint --update-lock`",
                )
            )
    for skill_id in sorted(set(locked) - set(pinned)):
        out.append(LintIssue(skill_id, "in skills.lock.json but not loaded; update the lock", "warning"))
    return out


# ---------- the process-wide registry ----------

_cached: SkillRegistry | None = None


def get_registry() -> SkillRegistry:
    """The skill pack at `HEIMDALL_GEOINT__EXTRA_SKILLS_DIR` (plus any bundled skills), loaded once per
    process. Problems are logged; the lock isn't checked here (that is the lint's and CI's job)."""
    global _cached
    if _cached is None:
        from heimdall.core.config import get_settings
        from heimdall.core.logging import get_logger

        registry = load(extra=get_settings().geoint.extra_skills_dir, locks=False)
        log = get_logger(component="geoint.skills")
        for issue in registry.issues:
            (log.warning if issue.level == "error" else log.info)(
                "skill_lint", skill=issue.skill, level=issue.level, problem=issue.message
            )
        log.info("skills_loaded", count=len(registry.skills))
        _cached = registry
    return _cached


def reset_registry() -> None:
    global _cached
    _cached = None
