"""Agent runtime rules that need no database (GEO-011, GEO-014; 13 §4, §6): which adapters are
tools, which run without asking, how results are cut for the next round, and the test doubles
adapters get for `ctx.geoint` and `ctx.skills`."""

from __future__ import annotations

import json
from datetime import UTC, datetime
from pathlib import Path

import pytest

from heimdall.adapters.base import SkillInfo
from heimdall.adapters.testing import FakeGeoint, FakeSkill, FakeSkills
from heimdall.core.config import DEFAULT_AUTO_TOOLS, Settings
from heimdall.core.errors import ParseError
from heimdall.geoint import agent, registry
from heimdall.geoint.types import AgentState, StepView, ToolBox, ToolRequest, ToolResult, tool_results
from heimdall.geoint.vocab import TOOLS
from heimdall.jobs.skills import WorkerSkills
from tests.unit.test_geoint_registry import make_skill

DOC = (Path(__file__).parents[3] / "docs" / "13-geolocation.md").read_text()


def test_matches_names_and_prefixes() -> None:
    assert agent.matches("media_crop", ["media_crop"])
    assert agent.matches("revimg_yandex", ["media_crop", "revimg_*"])
    assert not agent.matches("revimg", ["revimg_*"])
    assert not agent.matches("media_crop2", ["media_crop"])
    assert not agent.matches("media_crop", [])


def test_only_the_tool_list_is_ever_a_tool() -> None:
    assert agent.is_tool("media_crop") and agent.is_tool("revimg_yandex") and agent.is_tool("web_search")
    assert not agent.is_tool("inv_username")  # installed or not, it is not in 13 §6
    assert not agent.is_tool("demo_geolocate") and not agent.is_tool("ai_geolocate")


def test_auto_tools_default_is_the_runs_without_asking_column_of_doc_13() -> None:
    auto = Settings().geoint.auto_tools
    assert auto == list(DEFAULT_AUTO_TOOLS)
    table = DOC[DOC.index("| Tool | Adapter |") : DOC.index('The "runs without asking" set')]
    lines = [line for line in table.splitlines()[2:] if line.startswith("|")]
    rows = [[c.strip() for c in line.strip("|").split("|")] for line in lines]
    # Columns: Tool, Adapter, Card, Runs without asking, Notes. A deferred tool's row has a dash.
    asks = {row[1].strip("`"): row[3].startswith("yes") for row in rows if row[3] != "—"}
    assert "geo_prior" not in asks  # deferred (GEO-018, ADR-0032): its row comes back with the tool
    assert {tool for tool, yes in asks.items() if yes} == set(auto)
    assert {tool for tool, yes in asks.items() if not yes} == {"revimg_*", "web_search"}
    # A default that names a tool the list doesn't have yet (its adapter's card adds it) offers nothing.
    assert set(auto) - TOOLS <= {"geo_streetview"}
    assert agent.is_auto("media_crop", auto) and agent.is_auto("geo_overpass", auto)
    # Sending case media or its words to a third party is never automatic (13 §6).
    assert not agent.is_auto("revimg_yandex", auto) and not agent.is_auto("web_search", auto)


def test_auto_tools_setting_is_a_json_list(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HEIMDALL_GEOINT__AUTO_TOOLS", '["media_*", "revimg_tineye"]')
    auto = Settings().geoint.auto_tools
    assert auto == ["media_*", "revimg_tineye"]
    assert agent.is_auto("media_ocr", auto) and agent.is_auto("revimg_tineye", auto)
    assert not agent.is_auto("geo_overpass", auto) and not agent.is_auto("revimg_yandex", auto)
    monkeypatch.setenv("HEIMDALL_GEOINT__AUTO_TOOLS", "[]")
    assert Settings().geoint.auto_tools == []  # every tool asks


def test_a_round_asking_twice_for_the_same_call_gets_it_once() -> None:
    a = ToolRequest(tool="media_crop", input={"x": 1, "y": 2}, reason="first")
    same = ToolRequest(tool="media_crop", input={"y": 2, "x": 1}, reason="again")
    other = ToolRequest(tool="media_crop", input={"x": 2, "y": 2})
    tool = ToolRequest(tool="media_ocr", input={"x": 1, "y": 2})
    assert agent.unique_requests([a, same, other, tool, a]) == [a, other, tool]


def test_results_are_cut_for_the_next_round() -> None:
    short = {"text": "Ulica Marszałkowska"}
    assert agent.cut_result("OcrText", short) == {"kind": "OcrText", "payload": short}
    long = agent.cut_result("OcrText", {"text": "x" * 10_000})
    assert long["kind"] == "OcrText" and long["truncated"] is True and "payload" not in long
    assert len(long["text"]) == agent.RESULT_CHARS and long["text"].startswith('{"text":"xxx')
    assert agent.cut("  fine  ") == "fine" and agent.cut(None) == ""
    assert len(agent.cut("y" * 2000)) == agent.DETAIL_CHARS and agent.cut("y" * 2000).endswith("…")


def _step(seq: int, kind: str, payload: dict[str, object]) -> StepView:
    return StepView(
        id=seq,
        investigation_id="inv",
        seq=seq,
        kind=kind,
        payload=payload,
        run_id=None,
        job_id=None,
        ts=datetime.now(UTC),
    )


def test_tool_results_reads_the_trail() -> None:
    def result(call: str, round: int, status: str) -> dict[str, object]:
        return {"call_id": call, "round": round, "tool": "media_crop", "input": {}, "status": status}

    steps = [
        _step(1, "round", {"n": 1}),
        _step(2, "tool_call", {"call_id": "1.1"}),
        _step(3, "tool_result", result("1.1", 1, "succeeded")),
        _step(4, "tool_result", result("1.2", 1, "refused")),
        _step(5, "tool_result", result("2.1", 2, "failed")),
    ]
    assert [r.call_id for r in tool_results(steps)] == ["1.1", "1.2", "2.1"]
    assert [(r.call_id, r.status) for r in tool_results(steps, round=1)] == [
        ("1.1", "succeeded"),
        ("1.2", "refused"),
    ]
    assert tool_results(steps, round=3) == []
    assert isinstance(tool_results(steps, round=2)[0], ToolResult)


def test_agent_state_starts_idle_and_tolerates_newer_fields() -> None:
    blank = AgentState.model_validate({})
    assert (blank.round, blank.phase, blank.outside_tools, blank.wait) == (0, "idle", "ask", None)
    assert AgentState.model_validate({"round": 2, "added_later": True}).round == 2


async def test_fake_geoint_records_how_a_round_ends() -> None:
    box = ToolBox(
        round=1,
        mode="autopilot",
        tools=[],
        outside_tools="ask",
        rounds_left=7,
        tool_calls_left=30,
        input_tokens_left=400_000,
    )
    g = FakeGeoint(box)
    assert await g.tools("inv") == box
    call = ToolRequest(tool="media_crop", input={"x": 0})
    await g.finish_round("inv", tool_calls=[call])
    assert g.calls[-1] == ("finish_round", "inv", {"tool_calls": [call], "done": None})
    with pytest.raises(ParseError, match="asks for no more tools"):
        await g.finish_round("inv", tool_calls=[call], done="shortlist")


def _info(skill_id: str, *, scene_tags: list[str], regions: list[str] | None = None) -> SkillInfo:
    return SkillInfo(
        id=skill_id,
        version="1.0.0",
        ref=f"{skill_id}@1.0.0",
        description=f"Use when testing {skill_id}.",
        clue_types=["other"],
        scene_tags=scene_tags,
        regions=regions or ["*"],
        tools=[],
        references=["references/table.json"],
    )


async def test_fake_skills_select_like_the_registry() -> None:
    skills = FakeSkills(
        [
            FakeSkill(_info("always-on", scene_tags=["any"]), body="Always."),
            FakeSkill(
                _info("road-only", scene_tags=["road"]),
                body="## Find it\nLook.",
                references={"references/table.json": '{"clue": "bollard"}'},
            ),
            FakeSkill(_info("japan-only", scene_tags=["road"], regions=["JP"])),
            FakeSkill(_info("nature-only", scene_tags=["nature"])),
        ]
    )
    assert [s.id for s in await skills.catalogue()] == ["always-on", "japan-only", "nature-only", "road-only"]
    assert (await skills.catalogue_text()).splitlines()[0] == "- always-on@1.0.0: Use when testing always-on."
    picked = {c.skill.id: c.reason for c in await skills.select(["road"], countries=["de"])}
    assert picked == {"always-on": "always", "road-only": "scene"}
    first = (await skills.select(["urban"], requested=["nature-only", "made-up"]))[0]
    assert (first.skill.id, first.reason) == ("nature-only", "requested")
    assert (await skills.render("road-only")).startswith("## Skill road-only@1.0.0\n")
    assert json.loads(await skills.reference("road-only", "table.json")) == {"clue": "bollard"}
    with pytest.raises(ParseError, match="no skill named"):
        await skills.render("nope")
    with pytest.raises(ParseError, match="no reference"):
        await skills.reference("road-only", "secret.txt")


async def test_worker_skills_is_a_read_only_view_of_the_registry(tmp_path: Path) -> None:
    make_skill(tmp_path, "always-on", scene_tags=("any",))
    make_skill(tmp_path, "road-only", scene_tags=("road",))
    make_skill(tmp_path, "japan-only", scene_tags=("road",), regions=("JP",))
    loads: list[int] = []

    def load() -> registry.SkillRegistry:
        loads.append(1)
        return registry.load(tmp_path, locks=False)

    skills = WorkerSkills(load)
    catalogue = await skills.catalogue()
    assert [s.ref for s in catalogue] == ["always-on@1.0.0", "japan-only@1.0.0", "road-only@1.0.0"]
    assert catalogue[2].tools == ["media_crop"] and catalogue[2].references == ["references/table.json"]
    assert (await skills.catalogue_text()).startswith("- always-on@1.0.0: ")
    picked = {c.skill.id: (c.reason, c.downweighted) for c in await skills.select(["road"], countries=["DE"])}
    assert picked == {"always-on": ("always", False), "road-only": ("scene", False)}
    assert "## Find it" in await skills.render("road-only")
    assert json.loads(await skills.reference("road-only", "table.json"))["clue"] == "bollard"
    with pytest.raises(ParseError, match=r"skills: .*no skill named"):
        await skills.render("nope")
    with pytest.raises(ParseError, match=r"skills: .*no reference"):
        await skills.reference("road-only", "../SKILL.md")
    assert loads == [1]  # read once, however often it is asked


async def test_worker_skills_with_no_pack_is_empty(tmp_path: Path) -> None:
    skills = WorkerSkills(lambda: registry.load(tmp_path / "none", locks=False))
    assert await skills.catalogue() == [] and await skills.catalogue_text() == ""
    assert await skills.select(["road"]) == []
