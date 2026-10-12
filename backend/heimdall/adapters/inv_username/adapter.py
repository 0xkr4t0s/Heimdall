"""inv_username (M3, INV-001, INV-002): where else a username has an account.

Maigret (primary) and Sherlock (secondary) each check the username on hundreds of sites through the
run's egress route (04 §6). Their hits are merged by platform (Sherlock's site names mapped to
Maigret's through platforms.json) and become `UserAccount` entities: one statement set per tool,
each citing that tool's report, kept as evidence. Maigret's parsed profile fields (name, bio,
location, sign-up date) go on the account, and the links it found become `HdWebResult`s joined to it
by an `HdProfileLink`.

Recursion (INV-002) is done here rather than by Maigret, which follows every identifier it finds
with no limit: each hop runs Maigret on the usernames and IDs the previous hop's profiles named, up
to `depth` hops and `max_identifiers` searches per run.
"""

from __future__ import annotations

import asyncio
import json
import shutil
from collections import deque
from pathlib import Path
from typing import Any, ClassVar

from pydantic import BaseModel, Field, field_validator

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.inv_username.parse import (
    AccountHit,
    SiteLines,
    check_username,
    clean_line,
    hit_key,
    maigret_hits,
    maigret_input_line,
    merge,
    sherlock_hits,
    site_line,
)
from heimdall.adapters.tool_kit import ToolRun, run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import ParseError, SourceUnavailable, Timeout
from heimdall.evidence.types import EvidenceRef
from heimdall.fusion.fuse import domain_of
from heimdall.graph.normalize import NormalizationError, canonical_url

PARSED_CONFIDENCE = 0.8  # 03 §6: a profile Maigret parsed fields from
UNPARSED_CONFIDENCE = 0.6  # 03 §6: an enumeration hit without profile parsing
MAX_REPORT = 32 * 1024 * 1024


class UsernameInput(BaseModel):
    username: str = Field(
        title="Username", description="Searched as given; a leading @ is dropped", max_length=101
    )
    depth: int = Field(
        default=1,
        ge=0,
        le=3,
        title="Recursion depth",
        description="Also search usernames and IDs found on the profiles, this many hops (0 = off)",
    )
    sherlock: bool = Field(default=True, title="Also run Sherlock")

    @field_validator("username")
    @classmethod
    def _username(cls, value: str) -> str:
        return check_username(value)


class _Search(BaseModel):
    value: str
    id_type: str
    depth: int
    index: int  # 0 for the operator's username, then in the order searches are queued


class InvUsername(Adapter):
    meta = load_meta(__file__)
    Input = UsernameInput
    Result = AccountHit
    _versions: ClassVar[dict[str, str]] = {}

    async def run(self, ctx: RunContext, inp: UsernameInput) -> RunSummary:
        cfg = ctx.config
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        versions = [await self._version(cfg, "maigret", env)]
        use_sherlock = inp.sherlock
        if use_sherlock:
            try:
                versions.append(await self._version(cfg, "sherlock", env))
            except (SourceUnavailable, Timeout) as exc:  # the secondary tool; Maigret goes on alone
                ctx.log.warning("inv_username.sherlock_failed", detail=str(exc))
                use_sherlock = False
        tool_versions = ", ".join(versions)

        limit = max(1, int(cfg.get("max_identifiers", 15)))
        queue: deque[_Search] = deque([_Search(value=inp.username, id_type="username", depth=0, index=0)])
        searched = {("username", inp.username.lower())}
        accounts: set[tuple[str, str]] = set()
        failed: list[str] = []
        done = results = evidence = 0
        while queue:
            if ctx.cancelled.is_set():
                return _cancelled(results, evidence, tool_versions)
            search = queue.popleft()
            total = done + 1 + len(queue)
            label = search.value if search.id_type == "username" else f"{search.id_type} {search.value}"
            base = 100 * done / total

            await ctx.progress(base, f"Maigret: searching {label}")
            found = await self._maigret(ctx, env, search, base, 100 / total)
            if found is None:
                return _cancelled(results, evidence, tool_versions)
            hits, maigret_ref = found
            if maigret_ref is None:  # the search didn't work (route down, every site failing)
                failed.append(label)
                done += 1
                continue

            evidence += 1
            refs: dict[str, EvidenceRef] = {"maigret": maigret_ref}
            if use_sherlock and search.id_type == "username":
                await ctx.progress(base + 50 / total, f"Sherlock: searching {label}")
                found_s = await self._sherlock(ctx, env, search)
                if found_s is None:
                    return _cancelled(results, evidence, tool_versions)
                sherlock_found, sherlock_ref = found_s
                if sherlock_ref is not None:
                    hits += sherlock_found
                    refs["sherlock"] = sherlock_ref
                    evidence += 1

            for hit in merge(hits):
                key = hit_key(hit)
                if key in accounts:  # found again through another identifier
                    continue
                accounts.add(key)
                hit.evidence = {tool: refs[tool].sha256 for tool in hit.found_by}
                hit.entity_id = await _emit(ctx, hit, refs)
                await ctx.result(hit)
                results += 1
                if search.depth < inp.depth:
                    for value, id_type in hit.discovered.items():
                        if len(searched) >= limit:
                            break
                        mark = (id_type, value.lower())
                        if mark in searched or not _searchable(value):
                            continue
                        searched.add(mark)
                        queue.append(
                            _Search(
                                value=value, id_type=id_type, depth=search.depth + 1, index=len(searched) - 1
                            )
                        )
            done += 1

        await ctx.progress(100, f"{results} accounts")
        message = f"{results} accounts for {inp.username}"
        if done > 1:
            message += f" ({done} identifiers searched)"
        if failed:
            message += f"; searches that failed: {', '.join(failed)}"
        return RunSummary(message=message, results=results, evidence=evidence, tool_version=tool_versions)

    # ---- Maigret ---------------------------------------------------------------------------

    async def _maigret(
        self, ctx: RunContext, env: dict[str, str], search: _Search, base: float, span: float
    ) -> tuple[list[AccountHit], EvidenceRef | None] | None:
        """Hits and the kept report, `([], None)` when the search didn't work, or None when cancelled.
        The operator's own username failing raises; a recursion hop failing is logged and skipped,
        so it never throws away (and retries) the accounts found before it."""
        try:
            return await self._maigret_search(ctx, env, search, base, span)
        except (SourceUnavailable, ParseError, Timeout) as exc:
            if search.depth == 0:
                raise
            ctx.log.warning("inv_username.search_failed", identifier=search.value, detail=str(exc))
            return [], None

    async def _maigret_search(
        self, ctx: RunContext, env: dict[str, str], search: _Search, base: float, span: float
    ) -> tuple[list[AccountHit], EvidenceRef] | None:
        cfg = ctx.config
        workdir = await _workdir(ctx, "maigret", search)
        await asyncio.to_thread(
            (workdir / "ids.txt").write_text, maigret_input_line(search.value, search.id_type) + "\n"
        )
        top = int(cfg.get("top_sites", 500))
        argv = [
            str(cfg.get("maigret_bin", "maigret")),
            "--input-file",
            "ids.txt",
            "--no-recursion",
            "--no-autoupdate",
            "--no-color",
            "--no-progressbar",
            "--print-not-found",
            "--print-errors",
            "--json",
            "simple",
            "--folderoutput",
            "reports",
            "--timeout",
            str(int(cfg.get("request_timeout_s", 20))),
            "--retries",
            str(int(cfg.get("retries", 1))),
            "--max-connections",
            str(int(cfg.get("max_connections", 50))),
            *(["--all-sites"] if top <= 0 else ["--top-sites", str(top)]),
        ]
        if ctx.egress.proxy:
            argv += ["--proxy", ctx.egress.proxy]
        lines = SiteLines()
        last = [base]

        async def on_line(raw: str) -> None:
            site_line(clean_line(raw), lines)
            if lines.total and span:
                pct = base + span * 0.5 * min(1.0, lines.checked / lines.total)
                if pct - last[0] >= 1:
                    last[0] = pct
                    await ctx.progress(
                        pct, f"Maigret: {lines.checked} of {lines.total} sites for {search.value}"
                    )

        await ctx.rate.acquire()  # Maigret's own requests bypass ctx.http (04 §6)
        run = await run_tool(ctx, argv, env=env, cwd=workdir, on_line=on_line)
        if run.cancelled:
            return None
        _raise_for_exit("Maigret", run, ctx.egress.proxy)
        report_path = workdir / "reports" / f"report_{search.value}_simple.json"  # Maigret's own name
        if not await asyncio.to_thread(report_path.is_file):
            raise ParseError("Maigret wrote no JSON report")
        raw = await asyncio.to_thread(report_path.read_bytes)
        if len(raw) > MAX_REPORT:
            raise ParseError("Maigret's report is larger than 32 MB")
        try:
            report = json.loads(raw)
        except ValueError as exc:
            raise ParseError(f"Maigret's report is not JSON: {exc}") from exc
        if not isinstance(report, dict):
            raise ParseError("Maigret's report is not a JSON object")
        hits = maigret_hits(report, searched=search.value, id_type=search.id_type, depth=search.depth)
        if not hits and lines.total and not lines.checked:
            # No site line parsed (the output format changed?): "no accounts" can't be trusted.
            raise SourceUnavailable(f"Maigret: none of its output named a site checked ({lines.total} sites)")
        if not hits and lines.error_ratio > float(ctx.config.get("max_error_ratio", 0.8)):
            detail = f"{lines.errors} of {lines.checked} site checks failed, e.g. " + "; ".join(
                _redact(s, ctx.egress.proxy) for s in lines.error_samples[:3]
            )
            raise SourceUnavailable(f"Maigret: {detail}")
        ref = await ctx.capture(
            raw,
            mime="application/json",
            origin="api",
            original_name=f"maigret_{_safe(search.value)}.json",
        )
        return hits, ref

    # ---- Sherlock --------------------------------------------------------------------------

    async def _sherlock(
        self, ctx: RunContext, env: dict[str, str], search: _Search
    ) -> tuple[list[AccountHit], EvidenceRef | None] | None:
        """Sherlock's hits for a username. It is the secondary tool, so a failure is logged and the
        run goes on with Maigret's hits; None when cancelled."""
        cfg = ctx.config
        workdir = await _workdir(ctx, "sherlock", search)
        argv = [
            str(cfg.get("sherlock_bin", "sherlock")),
            "--local",  # the site list bundled with the pinned version, not a download
            "--no-color",
            "--print-all",
            "--csv",
            "--folderoutput",
            "reports",
            "--timeout",
            str(int(cfg.get("request_timeout_s", 20))),
        ]
        if _flag(cfg.get("nsfw", False)):
            argv.append("--nsfw")
        if ctx.egress.proxy:
            argv += ["--proxy", ctx.egress.proxy]
        argv += ["--", search.value]
        await ctx.rate.acquire()
        run = await run_tool(ctx, argv, env=env, cwd=workdir)
        if run.cancelled:
            return None
        report = workdir / "reports" / f"{search.value}.csv"
        if run.returncode != 0 or not await asyncio.to_thread(report.is_file):
            ctx.log.warning(
                "inv_username.sherlock_failed",
                returncode=run.returncode,
                detail=_redact(run.stderr_tail[-500:] or run.stdout_tail[-500:], ctx.egress.proxy),
            )
            return [], None
        raw = await asyncio.to_thread(report.read_bytes)
        hits, counts = sherlock_hits(raw.decode(errors="replace"), searched=search.value, depth=search.depth)
        if not hits and counts.error_ratio > float(cfg.get("max_error_ratio", 0.8)):
            ctx.log.warning(
                "inv_username.sherlock_failed",
                detail=f"{counts.errors} of {counts.checked} site checks failed",
            )
            return [], None
        ref = await ctx.capture(
            raw, mime="text/csv", origin="api", original_name=f"sherlock_{_safe(search.value)}.csv"
        )
        return hits, ref

    # ---- versions and health ---------------------------------------------------------------

    async def _version(self, cfg: dict[str, Any], tool: str, env: dict[str, str]) -> str:
        """`maigret 0.6.6` / `sherlock 0.16.2`, cached per worker process (04 §3 rule 7)."""
        binary = str(cfg.get(f"{tool}_bin", tool))
        if binary not in InvUsername._versions:
            line = await tool_version([binary, "--version"], env=env)
            version = line.split()[-1].removeprefix("v") if line.split() else "unknown"
            InvUsername._versions[binary] = f"{tool} {version}"
        return InvUsername._versions[binary]

    async def healthcheck(self, ctx: RunContext) -> Health:
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        try:
            found = [await self._version(ctx.config, tool, env) for tool in ("maigret", "sherlock")]
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))
        return Health(ok=True, detail=", ".join(found))


async def _emit(ctx: RunContext, hit: AccountHit, refs: dict[str, EvidenceRef]) -> str:
    """The account as each tool reported it, each tool's statements citing its own report; links
    Maigret parsed become web results joined to the account (03 §5)."""

    def skip(message: str) -> None:
        ctx.log.info("inv_username.value_skipped", platform=hit.platform, detail=message)

    account_id = ""
    for tool in hit.found_by:
        parsed = tool == "maigret" and bool(hit.fields)
        props: dict[str, Any] = {
            "username": hit.username,
            "service": hit.platform,
            "sourceUrl": hit.profile_urls.get(tool, hit.profile_url),
        }
        if tool == "maigret":
            props |= {
                "name": hit.name or [],
                "description": hit.bio or [],
                "address": hit.location or [],
                "createdAt": hit.created_at or [],
                "email": hit.fields.get("email") or [],
                "country": hit.fields.get("country") or [],
            }
        account_id = await ctx.emit_entity(
            "UserAccount",
            props,
            evidence=refs[tool],
            confidence=PARSED_CONFIDENCE if parsed else UNPARSED_CONFIDENCE,
            on_invalid=skip,
        )
    if "maigret" in hit.found_by:
        for link in hit.links:
            try:
                key = canonical_url(link)
            except NormalizationError:
                skip(f"not a URL: {link[:200]}")
                continue
            page_id = await ctx.emit_entity(
                "HdWebResult",
                {"canonicalUrl": key, "url": link, "domain": domain_of(link) or []},
                evidence=refs["maigret"],
                confidence=PARSED_CONFIDENCE,
                on_invalid=skip,
            )
            await ctx.emit_entity(
                "HdProfileLink",
                {"account": account_id, "page": page_id},
                evidence=refs["maigret"],
                confidence=PARSED_CONFIDENCE,
            )
    return account_id


def _cancelled(results: int, evidence: int, tool_versions: str) -> RunSummary:
    return RunSummary(message="cancelled", results=results, evidence=evidence, tool_version=tool_versions)


def _raise_for_exit(tool: str, run: ToolRun, proxy: str | None) -> None:
    if run.returncode == 0:
        return
    tail = _redact((run.stderr_tail.strip() or run.stdout_tail.strip())[-500:], proxy)
    raise SourceUnavailable(f"{tool} exited with {run.returncode}: {tail or 'no output'}")


def _redact(text: str, proxy: str | None) -> str:
    """Tool output without the proxy URL, which may carry credentials (04 §6)."""
    return text.replace(proxy, "<proxy>") if proxy else text


def _searchable(value: str) -> bool:
    try:
        check_username(value)
    except ValueError:
        return False
    return True


def _safe(value: str) -> str:
    return "".join(c if c.isalnum() or c in "._-" else "_" for c in value)[:80] or "id"


def _flag(value: Any) -> bool:
    return value if isinstance(value, bool) else str(value).strip().lower() in {"1", "true", "yes", "on"}


async def _workdir(ctx: RunContext, tool: str, search: _Search) -> Path:
    """A new directory per tool invocation (numbered by the search's place in the run), so a report
    is only ever read from the run that wrote it. A leftover from an earlier attempt of the same run
    is cleared first."""
    path = ctx.scratch_dir / f"{tool}-{search.index:02d}"

    def fresh() -> None:
        if path.exists():
            shutil.rmtree(path)
        path.mkdir(parents=True)

    await asyncio.to_thread(fresh)
    return path
