"""inv_username (INV-001, INV-002): parse tests on Maigret and Sherlock reports, and contract tests
against scripted stand-ins for both tools (04 §8). Nothing here touches the network."""

from __future__ import annotations

import asyncio
import json
import sys
import time
from pathlib import Path
from typing import Any

import pytest
from pydantic import ValidationError

from heimdall.adapters.inv_username import ADAPTER
from heimdall.adapters.inv_username.adapter import UsernameInput, _Search, _workdir
from heimdall.adapters.inv_username.parse import (
    PLATFORM_ALIASES,
    AccountHit,
    SiteLines,
    check_username,
    clean_line,
    maigret_hits,
    merge,
    sherlock_hits,
    site_line,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import ParseError, SourceUnavailable

FIXTURES = Path(__file__).parent / "fixtures"
PROXY = "http://user:s3cret@gluetun:8888"


def maigret_report(name: str) -> dict[str, Any]:
    return json.loads((FIXTURES / f"2026-10-12_maigret_{name}.json").read_text())


def sherlock_csv(name: str) -> str:
    return (FIXTURES / f"2026-10-12_sherlock_{name}.csv").read_text()


# ---- parse -----------------------------------------------------------------------------------


def test_inv001_maigret_hits_carry_parsed_profile_fields() -> None:
    hits = {
        h.platform: h
        for h in maigret_hits(
            maigret_report("alice_example"), searched="alice_example", id_type="username", depth=0
        )
    }
    assert set(hits) == {"GitHub", "GitHubGist", "Launchpad", "VK"}  # the "similar" match is dropped
    github = hits["GitHub"]
    assert github.profile_url == "https://github.com/alice_example"
    assert (github.name, github.bio, github.location) == (
        "Alice Example",
        "Open source tinkerer",
        "Berlin, Germany",
    )
    assert github.avatar_url == "https://avatars.githubusercontent.com/u/583231?v=4"
    assert github.created_at == "2014-03-02T10:11:12Z"
    assert github.links == ["https://alice.example.org/", "https://twitter.com/alice_example"]
    assert github.discovered == {"alice_example": "username", "alice-dev": "username"}
    assert "_extractor" not in github.fields and "username" not in github.fields
    assert hits["GitHubGist"].fields == {} and hits["GitHubGist"].discovered == {}
    assert hits["VK"].discovered == {"12345678": "vk_id"}


def test_inv001_maigret_empty_report() -> None:
    assert maigret_hits({}, searched="nobody", id_type="username", depth=0) == []


def test_inv001_sherlock_hits_use_maigret_platform_names() -> None:
    hits, counts = sherlock_hits(sherlock_csv("alice_example"), searched="alice_example", depth=0)
    assert [h.platform for h in hits] == ["GitHub", "Launchpad", "HuggingFace"]  # "Hugging Face" in Sherlock
    assert (counts.checked, counts.found, counts.errors) == (5, 3, 1)
    assert all(h.found_by == ["sherlock"] and not h.fields for h in hits)


def test_inv001_sherlock_report_without_hits() -> None:
    header = "username,name,url_main,url_user,exists,http_status,response_time_s\n"
    hits, counts = sherlock_hits(
        header + "x,Reddit,https://r/,https://r/x,Unknown,?,\n", searched="x", depth=0
    )
    assert hits == [] and counts.error_ratio == 1.0


def test_inv001_merge_by_platform_keeps_maigret_fields() -> None:
    m = maigret_hits(maigret_report("alice_example"), searched="alice_example", id_type="username", depth=0)
    s, _ = sherlock_hits(sherlock_csv("alice_example"), searched="alice_example", depth=0)
    merged = {h.platform: h for h in merge([*s, *m])}  # Sherlock first: Maigret's fields still win
    assert set(merged) == {"GitHub", "Launchpad", "HuggingFace", "GitHubGist", "VK"}
    github = merged["GitHub"]
    assert github.found_by == ["maigret", "sherlock"]
    assert github.name == "Alice Example"
    assert github.profile_url == "https://github.com/alice_example"
    assert github.profile_urls == {
        "maigret": "https://github.com/alice_example",
        "sherlock": "https://www.github.com/alice_example",
    }
    assert merged["HuggingFace"].found_by == ["sherlock"]


def test_merge_ignores_case() -> None:
    a = AccountHit(
        platform="GitHub",
        username="Alice",
        profile_url="https://github.com/Alice",
        found_by=["maigret"],
        searched="Alice",
        depth=0,
    )
    b = a.model_copy(update={"platform": "github", "username": "alice", "found_by": ["sherlock"]})
    assert len(merge([a, b])) == 1


def test_site_lines_count_checks_errors_and_hits() -> None:
    lines = SiteLines()
    for raw in [
        "[-] Starting a search on top 4 sites from the Maigret database...",
        "[*] Checking username alice on:",
        "\x1b[1K\r\x1b[1m\x1b[32m[+] GitHubGist [GitHub]: https://gist.github.com/alice",
        " ├─fullname: Alice",
        "[-] Reddit: Not found!",
        "[?] Twitter: Unexpected error: 403, message='Forbidden'",
        "[-] Codeberg: Proxy Error ",
        "[-] JSON simple report for alice saved in /tmp/x",
        '[!] Too many errors of type "Unexpected" (50.0%)',
    ]:
        site_line(clean_line(raw), lines)
    assert (lines.total, lines.checked, lines.found, lines.errors) == (4, 4, 1, 2)
    assert lines.error_samples[0].startswith("Twitter: Unexpected error")


@pytest.mark.parametrize(("raw", "clean"), [("alice", "alice"), (" @Alice.B ", "Alice.B"), ("a:b", "a:b")])
def test_check_username_accepts(raw: str, clean: str) -> None:
    assert check_username(raw) == clean


@pytest.mark.parametrize(
    "raw", ["", "@", "a b", "#tag", "a{?}", "a/b", "a\\b", "a\x00b", "a\x1bb", "x" * 101]
)
def test_check_username_refuses(raw: str) -> None:
    with pytest.raises(ValueError, match="username"):
        check_username(raw)


def test_platform_aliases_are_names() -> None:
    assert PLATFORM_ALIASES["Codeberg"] == "codeberg.org"
    assert all(isinstance(k, str) and isinstance(v, str) and k != v for k, v in PLATFORM_ALIASES.items())


def test_input_model() -> None:
    assert ADAPTER.Input.model_validate({"username": "@alice"}).model_dump() == {
        "username": "alice",
        "depth": 1,
        "sherlock": True,
    }
    with pytest.raises(ValidationError):
        ADAPTER.Input.model_validate({"username": "alice", "depth": 4})
    with pytest.raises(ValidationError):
        ADAPTER.Input.model_validate({"username": "two words"})


def test_graph007_pivots_from_accounts() -> None:
    assert ADAPTER.meta.pivot == {"UserAccount": "username"}
    assert ADAPTER.meta.kind == "tool" and ADAPTER.meta.egress.default_route == "vpn"


# ---- contract ------------------------------------------------------------------------------


def _wrapper(tmp_path: Path, name: str, script: str, *pre: str) -> str:
    path = tmp_path / name
    args = " ".join(f'"{a}"' for a in pre)
    path.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{FIXTURES / script}" {args} "$@"\n')
    path.chmod(0o755)
    return str(path)


@pytest.fixture
def bins(tmp_path: Path) -> dict[str, str]:
    return {
        "maigret_bin": _wrapper(tmp_path, f"maigret-{tmp_path.name}", "fake_maigret.py"),
        "sherlock_bin": _wrapper(tmp_path, f"sherlock-{tmp_path.name}", "fake_sherlock.py"),
    }


def make_ctx(tmp_path: Path, bins: dict[str, str], **kw: Any) -> FakeContext:
    config = {**ADAPTER.meta.config, **bins, **kw.pop("config", {})}
    return FakeContext(ADAPTER, scratch=tmp_path / "scratch", config=config, **kw)


def calls(ctx: FakeContext, tool: str) -> list[dict[str, Any]]:
    path = ctx.scratch_dir / f"{tool}-calls.jsonl"
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def accounts(ctx: FakeContext) -> dict[str, dict[str, list[str]]]:
    return {e.props["service"][0]: e.props for e in ctx.entities.values() if e.schema == "UserAccount"}


async def test_inv001_sweep_emits_merged_accounts_with_evidence(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    summary = await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=0))

    assert summary.tool_version == "maigret 0.6.6, sherlock 0.16.2"
    assert (summary.results, summary.evidence) == (5, 2)
    hits = {h.platform: h for h in ctx.results if isinstance(h, AccountHit)}
    assert set(hits) == {"GitHub", "GitHubGist", "Launchpad", "VK", "HuggingFace"}
    assert hits["GitHub"].found_by == ["maigret", "sherlock"]
    assert set(hits["GitHub"].evidence) == {"maigret", "sherlock"}
    assert all(h.entity_id for h in hits.values())

    # The kept reports are exactly what the tools wrote.
    maigret_sha, sherlock_sha = hits["GitHub"].evidence["maigret"], hits["GitHub"].evidence["sherlock"]
    assert json.loads(ctx.blobs[maigret_sha]) == maigret_report("alice_example")
    assert ctx.blobs[sherlock_sha].decode() == sherlock_csv("alice_example")

    graph = accounts(ctx)
    assert set(graph) == set(hits)
    github = graph["GitHub"]
    assert github["username"] == ["alice_example"]
    assert github["name"] == ["Alice Example"] and github["address"] == ["Berlin, Germany"]
    assert github["createdAt"] == ["2014-03-02T10:11"]  # as FtM's date type keeps it
    assert set(github["sourceUrl"]) == {
        "https://github.com/alice_example",
        "https://www.github.com/alice_example",
    }
    assert graph["VK"]["country"] == ["de"]
    assert "createdAt" not in graph["Launchpad"]  # "not a date" is skipped, and the rest kept
    assert any(line[1] == "inv_username.value_skipped" for line in ctx.log.lines)

    # 03 §6: parsed profiles 0.8, bare hits 0.6; each tool's statements cite its own report.
    emits = [e for e in ctx.emits if e["schema"] == "UserAccount"]
    by = {(e["props"]["service"][0], e["evidence"].sha256): e["confidence"] for e in emits}
    assert by[("GitHub", maigret_sha)] == 0.8
    assert by[("GitHub", sherlock_sha)] == 0.6
    assert by[("GitHubGist", maigret_sha)] == 0.6

    # Links on the profile become web results joined to the account.
    pages = {e.props["canonicalUrl"][0]: e.id for e in ctx.entities.values() if e.schema == "HdWebResult"}
    assert set(pages) == {"https://alice.example.org/", "https://twitter.com/alice_example"}
    links = [e.props for e in ctx.entities.values() if e.schema == "HdProfileLink"]
    assert {(p["account"][0], p["page"][0]) for p in links} == {
        (hits["GitHub"].entity_id, page) for page in pages.values()
    }

    # One rate token per tool run; the tools work offline-first and never recurse on their own.
    assert ctx.tokens == 2
    (maigret,) = calls(ctx, "maigret")
    assert {"--no-recursion", "--no-autoupdate", "--print-errors", "--print-not-found"} <= set(
        maigret["argv"]
    )
    assert (Path(maigret["cwd"]) / "ids.txt").read_text() == "username:alice_example\n"
    (sherlock,) = calls(ctx, "sherlock")
    assert "--local" in sherlock["argv"] and sherlock["argv"][-2:] == ["--", "alice_example"]
    assert "--nsfw" not in sherlock["argv"]


async def test_inv002_recursion_follows_found_identifiers(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    summary = await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=1))

    searched = [(Path(c["cwd"]) / "ids.txt").read_text().strip() for c in calls(ctx, "maigret")]
    assert searched == ["username:alice_example", "username:alice-dev", "vk_id:12345678"]
    assert [c["argv"][-1] for c in calls(ctx, "sherlock")] == ["alice_example", "alice-dev"]  # usernames only
    assert "3 identifiers searched" in summary.message
    codeberg = next(h for h in ctx.results if isinstance(h, AccountHit) and h.platform == "codeberg.org")
    assert (codeberg.depth, codeberg.searched, codeberg.found_by) == (1, "alice-dev", ["maigret", "sherlock"])
    assert codeberg.discovered == {"alice-dev": "username", "alice3": "username"}  # depth 1 stops here


async def test_inv002_depth_and_identifier_limits(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=2, sherlock=False))
    assert [c["argv"] for c in calls(ctx, "sherlock")] == []
    searched = [(Path(c["cwd"]) / "ids.txt").read_text().strip() for c in calls(ctx, "maigret")]
    assert searched[-1] == "username:alice3"

    ctx = make_ctx(tmp_path / "limited", bins, config={"max_identifiers": 2})
    await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=3, sherlock=False))
    assert len(calls(ctx, "maigret")) == 2


async def test_tools_get_the_route_and_nothing_else(
    tmp_path: Path, bins: dict[str, str], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("HEIMDALL_SECRET_KEY", "do-not-leak")
    ctx = make_ctx(tmp_path, bins, route=ResolvedRoute(label="vpn", proxy=PROXY))
    await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=0))
    for call in [*calls(ctx, "maigret"), *calls(ctx, "sherlock")]:
        argv, env = call["argv"], call["env"]
        assert argv[argv.index("--proxy") + 1] == PROXY
        assert env["HTTPS_PROXY"] == PROXY
        assert not any(k.startswith("HEIMDALL_") for k in env)


async def test_direct_route_passes_no_proxy(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    await ADAPTER.run(ctx, UsernameInput(username="nobody", depth=0))
    assert "--proxy" not in calls(ctx, "maigret")[0]["argv"]
    assert ctx.results == [] and ctx.entities == {}


@pytest.mark.parametrize("username", ["offline", "crash"])
async def test_a_failed_search_fails_closed_without_the_proxy(
    tmp_path: Path, bins: dict[str, str], username: str
) -> None:
    ctx = make_ctx(tmp_path, bins, route=ResolvedRoute(label="vpn", proxy=PROXY))
    with pytest.raises(SourceUnavailable) as err:
        await ADAPTER.run(ctx, UsernameInput(username=username, depth=0))
    assert "s3cret" not in str(err.value) and "<proxy>" in str(err.value)
    assert ctx.results == []


async def test_missing_report_is_a_parse_error(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    with pytest.raises(ParseError):
        await ADAPTER.run(ctx, UsernameInput(username="noreport", depth=0))


async def test_sherlock_failing_keeps_maigret_hits(tmp_path: Path, bins: dict[str, str]) -> None:
    failing = _wrapper(tmp_path, "sherlock-fail", "fake_sherlock.py", "--fail")
    ctx = make_ctx(tmp_path, {**bins, "sherlock_bin": failing})
    summary = await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=0))
    assert summary.results == 4 and summary.evidence == 1
    assert all(h.found_by == ["maigret"] for h in ctx.results if isinstance(h, AccountHit))
    assert any(line[1] == "inv_username.sherlock_failed" for line in ctx.log.lines)


async def test_core005_cancel_stops_the_tool(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    task = asyncio.create_task(ADAPTER.run(ctx, UsernameInput(username="hang", depth=0)))
    await asyncio.sleep(1.0)
    started = time.monotonic()
    ctx.cancelled.set()
    summary = await asyncio.wait_for(task, timeout=10)
    assert summary.message == "cancelled"
    assert time.monotonic() - started < 5


async def test_healthcheck_reports_both_versions(tmp_path: Path, bins: dict[str, str]) -> None:
    health = await ADAPTER.healthcheck(make_ctx(tmp_path, bins))
    assert health.ok and health.detail == "maigret 0.6.6, sherlock 0.16.2"

    missing = await ADAPTER.healthcheck(
        make_ctx(tmp_path, {"maigret_bin": str(tmp_path / "nope"), "sherlock_bin": "x"})
    )
    assert not missing.ok


@pytest.mark.live
async def test_live_canary(tmp_path: Path) -> None:
    """A real sweep with the pinned tools on PATH: a username known to exist on GitHub."""
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch", config={**ADAPTER.meta.config, "top_sites": 50})
    await ADAPTER.run(ctx, UsernameInput(username="torvalds", depth=0))
    platforms = {h.platform.lower() for h in ctx.results if isinstance(h, AccountHit)}
    assert platforms & {"github", "githubgist", "gitlab"}


async def test_sherlock_missing_runs_maigret_alone(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, {**bins, "sherlock_bin": str(tmp_path / "not-installed")})
    summary = await ADAPTER.run(ctx, UsernameInput(username="alice_example", depth=0))
    assert summary.tool_version == "maigret 0.6.6" and summary.results == 4


async def test_inv002_a_failing_hop_is_skipped_and_reports_never_mix(
    tmp_path: Path, bins: dict[str, str]
) -> None:
    ctx = make_ctx(tmp_path, bins)
    summary = await ADAPTER.run(ctx, UsernameInput(username="bob_example", depth=1, sherlock=False))

    searched = [(Path(c["cwd"]) / "ids.txt").read_text().strip() for c in calls(ctx, "maigret")]
    assert searched == [
        "username:bob_example",
        "username:crash",
        "username:noreport",
        "username:a+b",
        "username:a_b",
    ]
    assert len({c["cwd"] for c in calls(ctx, "maigret")}) == 5  # one directory per search
    found = {(h.searched, h.username) for h in ctx.results if isinstance(h, AccountHit)}
    assert found == {("bob_example", "bob_example"), ("a_b", "a_b")}  # a_b's own report, not a+b's
    assert "searches that failed: crash, noreport" in summary.message
    assert sum(1 for line in ctx.log.lines if line[1] == "inv_username.search_failed") == 2
    assert summary.evidence == 3  # the reports of the searches that worked


async def test_output_without_site_lines_fails_closed(tmp_path: Path, bins: dict[str, str]) -> None:
    ctx = make_ctx(tmp_path, bins)
    with pytest.raises(SourceUnavailable, match="none of its output named a site"):
        await ADAPTER.run(ctx, UsernameInput(username="garbled", depth=0))


async def test_a_leftover_workdir_from_an_earlier_attempt_is_cleared(
    tmp_path: Path, bins: dict[str, str]
) -> None:
    ctx = make_ctx(tmp_path, bins)
    search = _Search(value="bob_example", id_type="username", depth=0, index=0)
    stale = ctx.scratch_dir / "maigret-00" / "reports" / "report_bob_example_simple.json"
    stale.parent.mkdir(parents=True)
    stale.write_text("{}")
    path = await _workdir(ctx, "maigret", search)
    assert path == ctx.scratch_dir / "maigret-00"
    assert list(path.iterdir()) == []
