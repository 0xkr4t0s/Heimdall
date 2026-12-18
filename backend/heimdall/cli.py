"""`heimdall` command line (10-runbook §10)."""

from __future__ import annotations

import asyncio
import getpass
from pathlib import Path
from typing import TYPE_CHECKING, Annotated, Any

import typer

if TYPE_CHECKING:
    from heimdall.ai.policy import Providers

app = typer.Typer(help="Heimdall: API, workers and maintenance commands.", no_args_is_help=True)


@app.command()
def api(host: str = "127.0.0.1", port: int = 8080, reload: bool = False) -> None:
    """Run the API (and the built SPA, if HEIMDALL_WEB_DIST is set)."""
    import uvicorn

    uvicorn.run(
        "heimdall.api.app:create_app", factory=True, host=host, port=port, reload=reload, proxy_headers=False
    )


@app.command()
def worker(queue: Annotated[str, typer.Option(help="default | media | ai | browser")] = "default") -> None:
    """Run an arq worker for one queue."""
    from arq.worker import run_worker

    from heimdall.workers.worker import worker_settings

    run_worker(worker_settings(queue))


@app.command()
def collector() -> None:
    """Run the long-running collector (heartbeat only until M5)."""
    from heimdall.workers.collector import run_collector

    asyncio.run(run_collector())


@app.command()
def migrate(revision: str = "head") -> None:
    """Apply database migrations (runs as the owner role: HEIMDALL_DB__MIGRATION_URL)."""
    from alembic.config import Config

    from alembic import command

    cfg = Config(str(Path(__file__).resolve().parents[1] / "alembic.ini"))
    command.upgrade(cfg, revision)
    typer.echo(f"migrated to {revision}")


@app.command("create-operator")
def create_operator(username: Annotated[str, typer.Option(prompt=True)]) -> None:
    """Create the single operator account and print the TOTP secret to add to an authenticator app."""
    password = getpass.getpass("Password (12+ characters): ")
    if password != getpass.getpass("Repeat password: "):
        raise typer.BadParameter("passwords do not match")

    async def go() -> None:
        from heimdall.auth.service import create_operator as create
        from heimdall.core.config import get_settings
        from heimdall.core.db import Database

        db = Database(get_settings().db.url.get_secret_value())
        try:
            async with db.session() as s, s.begin():
                new = await create(s, username=username, password=password)
        finally:
            await db.dispose()
        _print_totp(new.totp_secret, new.provisioning_uri)

    asyncio.run(go())


@app.command("reset-totp")
def reset_totp(username: str) -> None:
    """Issue a new TOTP secret and end all sessions."""

    async def go() -> None:
        from heimdall.auth.service import reset_totp as reset
        from heimdall.core.config import get_settings
        from heimdall.core.db import Database

        db = Database(get_settings().db.url.get_secret_value())
        try:
            async with db.session() as s, s.begin():
                new = await reset(s, username)
        finally:
            await db.dispose()
        _print_totp(new.totp_secret, new.provisioning_uri)

    asyncio.run(go())


def _print_totp(secret: str, uri: str) -> None:
    typer.echo("Add this account to your authenticator app, then keep the secret offline:")
    typer.echo(f"  secret: {secret}")
    typer.echo(f"  uri:    {uri}")


@app.command()
def verify(
    all_: Annotated[bool, typer.Option("--all", help="Every evidence blob plus the audit chain")] = False,
    sha256: Annotated[str | None, typer.Option(help="One evidence blob")] = None,
) -> None:
    """Check evidence integrity and the audit hash chain (EVD-005, CORE-006)."""
    if not all_ and not sha256:
        raise typer.BadParameter("use --all or --sha256")

    async def go() -> int:
        from heimdall.audit.service import verify_chain
        from heimdall.core.config import get_settings
        from heimdall.core.db import Database
        from heimdall.evidence.blobstore import FilesystemBlobStore
        from heimdall.evidence.service import verify_all, verify_blob

        settings = get_settings()
        db = Database(settings.db.url.get_secret_value())
        store = FilesystemBlobStore(settings.evidence_dir)
        bad = 0
        try:
            async with db.session() as s, s.begin():
                outcomes = [await verify_blob(s, store, sha256)] if sha256 else await verify_all(s, store)
                for o in outcomes:
                    typer.echo(f"{'ok  ' if o.ok else 'FAIL'} {o.sha256} {o.detail or ''}".rstrip())
                    bad += 0 if o.ok else 1
                if all_:
                    chain = await verify_chain(s)
                    typer.echo(
                        f"audit chain: {'ok' if chain.ok else 'BROKEN'} ({chain.checked} rows)"
                        + (
                            f", first break at id {chain.broken_at_id}: {chain.reason}"
                            if not chain.ok
                            else ""
                        )
                    )
                    bad += 0 if chain.ok else 1
        finally:
            await db.dispose()
        return bad

    raise typer.Exit(code=1 if asyncio.run(go()) else 0)


@app.command("secrets-key")
def secrets_key() -> None:
    """Print a new HEIMDALL_SECRETS_KEY, which encrypts the keys entered in Settings (ADR-0028).

    Put it in deploy/.env. Changing it later makes the stored keys unreadable: enter them again."""
    from heimdall.core.vault import new_master_key

    typer.echo(new_master_key())


async def _providers(policy: str) -> Providers:
    """The LLM providers as the workers see them: a key stored in Settings wins, and one this shell
    can't decrypt (no or another HEIMDALL_SECRETS_KEY) fails closed. Only when the database can't
    be reached, as from a checkout, is the environment's key used, and the output says so."""
    from sqlalchemy.exc import SQLAlchemyError

    from heimdall.ai.policy import build_providers, load_providers
    from heimdall.core.config import get_settings
    from heimdall.core.db import Database

    settings = get_settings()
    db = Database(settings.db.url.get_secret_value())
    try:
        providers = await load_providers(db, settings)
    except (OSError, SQLAlchemyError) as exc:
        typer.echo(
            f"note: the database can't be reached ({type(exc).__name__}), so a key entered in Settings "
            "isn't checked"
        )
        providers = build_providers(settings)
    finally:
        await db.dispose()
    if policy == "hosted" and providers.hosted_key_source:
        where = "Settings" if providers.hosted_key_source == "settings" else "HEIMDALL_AI__ANTHROPIC_API_KEY"
        typer.echo(f"Anthropic key: from {where}")
    return providers


@app.command("ai-check")
def ai_check(
    policy: Annotated[str, typer.Option(help="hosted | local_only: which provider to try")] = "hosted",
    embed: Annotated[bool, typer.Option(help="Also try the local embedding model")] = False,
) -> None:
    """Send a fixed test prompt (no case data) to an LLM provider and report the reply (ADR-0010)."""

    async def go() -> int:
        import time

        from heimdall.ai import prompts
        from heimdall.core.errors import AdapterError

        providers = await _providers(policy)
        try:
            provider = providers.for_policy(policy)
            started = time.monotonic()
            out = await provider.complete(
                prompts.render(prompts.load("ping"), word="heimdall"), max_tokens=2000
            )
            took = time.monotonic() - started
            ok = "heimdall" in out.text.lower()
            p = out.provenance
            reply = out.text.strip()[:80]
            typer.echo(f"{'ok  ' if ok else 'ODD '} {p.provider} {p.model} {p.prompt} {took:.1f}s: {reply}")
            if embed:
                vectors = await providers.embedder_for(policy).embed(["heimdall"])
                typer.echo(f"ok   embeddings: {len(vectors[0])} dimensions")
            return 0 if ok else 1
        except AdapterError as exc:
            typer.echo(f"FAIL {exc.error_class}: {exc.message}")
            return 1
        finally:
            await providers.aclose()

    raise typer.Exit(code=asyncio.run(go()))


@app.command("ai-eval")
def ai_eval(
    policy: Annotated[str, typer.Option(help="hosted | local_only: which provider to evaluate")] = "hosted",
    prompt_version: Annotated[
        int | None, typer.Option(help="extract_entities version (default: the latest)")
    ] = None,
    corpus: Annotated[
        Path | None, typer.Option(help="Corpus directory (default: tests/ai_eval/corpus)")
    ] = None,
    baseline: Annotated[
        Path | None, typer.Option(help="Baseline file (default: baseline.json next to the corpus)")
    ] = None,
    doc: Annotated[list[str] | None, typer.Option(help="Only these documents (repeatable)")] = None,
    out: Annotated[Path | None, typer.Option(help="Write the full report, per document, as JSON")] = None,
    interval: Annotated[
        float | None, typer.Option(help="Seconds between model calls (default: ai_extract's rate limit)")
    ] = None,
    update_baseline: Annotated[
        bool, typer.Option("--update-baseline", help="Store this run as the baseline (whole corpus only)")
    ] = False,
    accept_regression: Annotated[
        bool,
        typer.Option("--accept-regression", help="With --update-baseline: store a run that fails the gate"),
    ] = False,
) -> None:
    """Measure entity extraction on the eval corpus and check the merge gate (08 §6, AI-007).

    Exit codes: 0 the gate passes, 1 it doesn't, 2 the eval couldn't run."""

    async def go() -> int:
        from dataclasses import replace

        from heimdall.ai_eval import corpus as eval_corpus
        from heimdall.ai_eval.run import RunConfig, evaluate, read_baseline, write_baseline
        from heimdall.ai_eval.score import OVERALL, THRESHOLDS, gate
        from heimdall.core.errors import AdapterError

        directory = corpus or eval_corpus.CORPUS_DIR
        baseline_path = baseline or directory.parent / "baseline.json"
        try:
            docs = eval_corpus.load(directory)
        except eval_corpus.CorpusError as exc:
            typer.echo(f"FAIL corpus: {exc}")
            return 2
        if doc:
            unknown = sorted(set(doc) - {d.name for d in docs})
            if unknown:
                typer.echo(f"FAIL unknown documents: {', '.join(unknown)}")
                return 2
            docs = [d for d in docs if d.name in doc]
        if update_baseline and doc:
            typer.echo("FAIL --update-baseline needs the whole corpus")
            return 2

        fingerprint = eval_corpus.fingerprint(directory)
        try:
            stored = None if doc else read_baseline(baseline_path)  # a subset isn't comparable
        except (OSError, ValueError) as exc:
            typer.echo(f"FAIL baseline: {exc}")
            return 2
        same_corpus = stored is not None and stored[1].get("corpus") == fingerprint
        before = stored[0] if stored and same_corpus else None

        providers = await _providers(policy)
        try:
            provider = providers.for_policy(policy)
            config = RunConfig(prompt_version=prompt_version)
            if interval is not None:
                config = replace(config, interval_s=interval)
            report = await evaluate(provider, docs, config, progress=typer.echo)
        except AdapterError as exc:
            typer.echo(f"FAIL {exc.error_class}: {exc.message}")
            return 2
        finally:
            await providers.aclose()
        report.corpus = fingerprint

        typer.echo(f"\n{report.prompt} on {report.provider} {report.model}, {report.documents} documents")
        if stored and before:
            about = stored[1]
            typer.echo(
                f"baseline: {about['prompt']} on {about['provider']} {about['model']} ({about['ran_at']})"
            )
        elif stored:
            typer.echo("the baseline is for a different corpus: checking thresholds only")
        else:
            typer.echo(f"no baseline compared ({baseline_path}): checking thresholds only")
        for name in sorted(report.metrics, key=lambda k: (k not in OVERALL, k)):
            value, n = report.metrics[name], report.support[name]
            line = f"  {name:34} {value:6.3f}  n={n:<4}"
            if before and name in before.metrics:
                line += f" baseline {before.metrics[name]:.3f} ({value - before.metrics[name]:+.3f})"
            if name in THRESHOLDS:
                line += f"  min {THRESHOLDS[name]:.2f}"
            typer.echo(line)
        if out:
            try:
                out.write_text(report.to_json(), encoding="utf-8")
            except OSError as exc:
                typer.echo(f"FAIL report: {exc}")
                return 2
            typer.echo(f"report: {out}")
        failures = gate(report.totals, before, errors=report.errors)
        other_corpus = "the baseline is for a different corpus; store a new one with --update-baseline"
        if stored and not before:
            failures.append(other_corpus)
        if update_baseline:
            # A run that fails against a baseline on the same corpus would lower the bar: only on purpose.
            regressed = before is not None and bool(failures)
            if report.errors:
                typer.echo("not stored as the baseline: some documents could not be scored")
            elif regressed and not accept_regression:
                typer.echo(
                    "not stored as the baseline: it fails the gate (--accept-regression to store anyway)"
                )
            else:
                try:
                    write_baseline(report, baseline_path)
                except OSError as exc:
                    typer.echo(f"FAIL baseline: {exc}")
                    return 2
                typer.echo(f"stored as the baseline: {baseline_path}")
                failures = [f for f in failures if f != other_corpus]
        for failure in failures:
            typer.echo(f"FAIL {failure}")
        typer.echo("gate: " + ("FAIL" if failures else "pass"))
        return 1 if failures else 0

    raise typer.Exit(code=asyncio.run(go()))


@app.command()
def openapi() -> None:
    """Print the OpenAPI document (input for the frontend's `npm run gen:api`)."""
    import json

    from heimdall.adapters.registry import Registry
    from heimdall.api.app import create_app
    from heimdall.core.config import Settings

    spec = create_app(Settings(), registry=Registry([], environ={})).openapi()
    typer.echo(json.dumps(spec, indent=2, sort_keys=True))


@app.command()
def adapters() -> None:
    """List registered adapters."""
    from heimdall.adapters.registry import Registry

    for reg in Registry.discover():
        meta = reg.adapter.meta
        state = "missing " + ", ".join(reg.missing_requirements) if reg.missing_requirements else "ok"
        typer.echo(f"{meta.name:28} {meta.version:8} {meta.kind:8} {meta.queue_name:8} {state}")


canaries_app = typer.Typer(help="Live canary results (08 §5). scripts/run_canaries.py runs the canaries.")
app.add_typer(canaries_app, name="canaries")


@canaries_app.command("record")
def canaries_record() -> None:
    """Record canary outcomes read from stdin (a JSON list, as scripts/run_canaries.py writes it).
    Prints each adapter's state as a JSON line; `alert` is true after two failures in a row."""
    import json
    import sys

    from pydantic import TypeAdapter

    from heimdall.jobs.canaries import CanaryOutcome

    outcomes = TypeAdapter(list[CanaryOutcome]).validate_json(sys.stdin.read())

    async def go() -> None:
        from heimdall.adapters.registry import Registry
        from heimdall.core.config import get_settings
        from heimdall.core.db import Database
        from heimdall.jobs.canaries import record_canary

        known = {reg.name for reg in Registry.discover()}
        unknown = sorted({o.adapter for o in outcomes} - known)
        if unknown:
            raise typer.BadParameter(f"unknown adapters: {', '.join(unknown)}")
        db = Database(get_settings().db.url.get_secret_value())
        try:
            async with db.session() as s, s.begin():
                for o in outcomes:
                    state = await record_canary(s, o)
                    line = {
                        "adapter": o.adapter,
                        "status": state.last_status,
                        "consecutive_failures": state.consecutive_failures,
                        "alert": state.alert,
                    }
                    typer.echo(json.dumps(line))
        finally:
            await db.dispose()

    asyncio.run(go())


search_app = typer.Typer(help="Global search (CORE-007).")
app.add_typer(search_app, name="search")


@search_app.command("reindex")
def search_reindex() -> None:
    """Index the text of evidence captured before global search existed (M2.9). Safe to re-run."""

    async def go() -> int:
        from heimdall.core.config import get_settings
        from heimdall.core.db import Database
        from heimdall.evidence.blobstore import FilesystemBlobStore
        from heimdall.evidence.service import index_text

        settings = get_settings()
        db = Database(settings.db.url.get_secret_value())
        store = FilesystemBlobStore(settings.evidence_dir)
        total = 0
        try:
            while True:
                async with db.session() as s, s.begin():
                    done = await index_text(s, store)
                if not done:
                    return total
                total += done
                typer.echo(f"indexed {total} evidence items")
        finally:
            await db.dispose()

    typer.echo(f"done: {asyncio.run(go())} evidence items looked at")


geoint_app = typer.Typer(help="Geolocation workbench (docs/13-geolocation.md).")
app.add_typer(geoint_app, name="geoint")
skills_app = typer.Typer(help="Geolocation skills (GEO-013, 13 §5).")
geoint_app.add_typer(skills_app, name="skills")


@skills_app.command("lint")
def geoint_skills_lint(
    extra: Annotated[
        Path | None,
        typer.Option(help="The skill pack to lint (default: HEIMDALL_GEOINT__EXTRA_SKILLS_DIR)"),
    ] = None,
    update_lock: Annotated[
        bool, typer.Option("--update-lock", help="Pin the pack's versions and hashes in its skills.lock.json")
    ] = False,
) -> None:
    """Check every skill package: format, closed lists, ISO codes, references, tools, secrets, versions.

    Exit codes: 0 clean (warnings allowed), 1 errors."""
    from heimdall.core.config import get_settings
    from heimdall.geoint import registry

    extra_dir = extra or get_settings().geoint.extra_skills_dir
    loaded = registry.load(extra=extra_dir, locks=not update_lock)
    if update_lock:
        if any(i.level == "error" for i in loaded.issues):
            for issue in loaded.issues:
                typer.echo(str(issue))
            typer.echo("FAIL fix the errors before updating the lock")
            raise typer.Exit(code=1)
        roots: list[tuple[Path, registry.Source]] = [(registry.BUILTIN_DIR, "builtin")]
        if extra_dir is not None:
            roots.append((extra_dir, "extra"))
        for root, source in roots:
            count = sum(s.source == source for s in loaded.catalogue())
            if count:
                (root / registry.LOCK_NAME).write_text(registry.render_lock(loaded, source), encoding="utf-8")
                typer.echo(f"locked {count} skills in {root / registry.LOCK_NAME}")
    for issue in loaded.issues:
        typer.echo(str(issue))
    errors = sum(i.level == "error" for i in loaded.issues)
    typer.echo(f"{len(loaded.skills)} skills loaded, {errors} errors")
    raise typer.Exit(code=1 if errors else 0)


@skills_app.command("list")
def geoint_skills_list() -> None:
    """The skill catalogue as triage sees it."""
    from heimdall.geoint.registry import get_registry

    for skill in get_registry().catalogue():
        tags = ",".join(skill.scene_tags) or "any"
        typer.echo(f"{skill.ref:45} {skill.source:8} [{tags}] {', '.join(skill.clue_types)}")


@skills_app.command("show")
def geoint_skills_show(skill_id: str) -> None:
    """A skill as a round prompt gets it."""
    from heimdall.geoint.registry import SkillError, get_registry

    try:
        typer.echo(get_registry().render_skill(skill_id))
    except SkillError as exc:
        raise typer.BadParameter(str(exc)) from exc


map_app = typer.Typer(help="The map (13 §8): local basemap and imagery tile cache.")
app.add_typer(map_app, name="map")


@map_app.command("fetch-basemap")
def map_fetch_basemap(
    bbox: Annotated[
        str | None,
        typer.Option(help="Area to fetch to street level: west,south,east,north in degrees"),
    ] = None,
    url: Annotated[
        str | None, typer.Option(help="PMTiles archive to cut from (default: the newest Protomaps build)")
    ] = None,
    world_zoom: Annotated[int | None, typer.Option(help="Whole world down to this zoom (default 6)")] = None,
    max_zoom: Annotated[
        int | None, typer.Option(help="Inside --bbox, down to this zoom (default 15)")
    ] = None,
    assets: Annotated[bool, typer.Option(help="Also fetch label fonts and sprites")] = True,
) -> None:
    """Fetch the basemap once through the egress route (`map.route`). Re-run to change area or update."""
    from heimdall.core.config import get_settings
    from heimdall.core.errors import AdapterError
    from heimdall.core.tilemath import BBox
    from heimdall.maps.basemap import fetch_basemap
    from heimdall.maps.extract import ExtractError

    try:
        box = BBox.parse(bbox) if bbox else None
    except ValueError as exc:
        raise typer.BadParameter(str(exc), param_hint="--bbox") from None
    try:
        manifest = asyncio.run(
            fetch_basemap(
                get_settings(),
                url=url,
                bbox=box,
                world_zoom=world_zoom,
                max_zoom=max_zoom,
                assets=assets,
                progress=typer.echo,
            )
        )
    except (AdapterError, ExtractError) as exc:
        typer.echo(f"failed: {exc}", err=True)
        raise typer.Exit(1) from None
    typer.echo(
        f"basemap {manifest['build']}: {manifest['tiles']:,} tiles, {manifest['bytes'] / 1e6:,.1f} MB, "
        f"z{manifest['min_zoom']}-{manifest['max_zoom']}, sha256 {manifest['sha256'][:16]}…"
    )


@map_app.command("info")
def map_info() -> None:
    """Show the basemap that is installed and the imagery sources that are configured."""
    from heimdall.core.config import get_settings
    from heimdall.maps.basemap import MapPaths, basemap_info

    settings = get_settings()
    info = basemap_info(MapPaths.of(settings))
    if info is None:
        typer.echo(f"no basemap in {settings.map_dir}: run `heimdall map fetch-basemap`")
    else:
        typer.echo(
            f"basemap {info.build or '?'} fetched {info.fetched_at or '?'}: "
            f"z{info.min_zoom}-{info.max_zoom}, "
            f"detail {info.detail_bbox or 'none'}, fonts {'yes' if info.fonts else 'no'}, "
            f"sprites {', '.join(info.sprites) or 'none'}"
        )
    for name, source in settings.map.imagery.items():
        typer.echo(f"imagery {name}: z{source.min_zoom}-{source.max_zoom} via route {source.route}")


profiles_app = typer.Typer(help="Browser profiles (10-runbook §6). Run in the browser-worker container.")
app.add_typer(profiles_app, name="profiles")


def _profile_pool() -> tuple[Any, Any]:
    from redis.asyncio import Redis

    from heimdall.browser.profiles import ProfilePool, ProfileStore
    from heimdall.core.config import get_settings

    settings = get_settings()
    store = ProfileStore(settings.browser.profiles_dir, archive_keep_days=settings.browser.archive_keep_days)
    redis = Redis.from_url(settings.redis_url.get_secret_value())
    return ProfilePool(store, redis, settings.browser), redis


@profiles_app.command("list")
def profiles_list() -> None:
    """Every profile with its age, run count, failures in a row and current lease."""

    async def go() -> None:
        from heimdall.browser.profiles import describe

        pool, redis = _profile_pool()
        try:
            for key in pool.store.source_keys():
                for index in pool.store.indexes(key):
                    profile = pool.store.get(key, index)
                    info = describe(pool.store, profile)
                    stats = await pool.stats(profile)
                    leased = await pool.leased_by(profile)
                    created_at = info["created_at"]
                    created = created_at.isoformat(timespec="seconds") if created_at else "?"
                    use = f"in use by run {leased}" if leased else ""
                    typer.echo(
                        f"{profile.label:24} created {created:25} runs {stats.runs:<5} "
                        f"failures {stats.consecutive_failures:<3} {use}"
                    )
        finally:
            await redis.aclose()

    asyncio.run(go())


@profiles_app.command("add")
def profiles_add(source_key: str) -> None:
    """Add a profile for a source (more possible concurrency; the rate limit still applies)."""
    pool, _redis = _profile_pool()
    typer.echo(f"created {pool.store.add(source_key).label}")


@profiles_app.command("recycle")
def profiles_recycle(
    source_key: str,
    index: Annotated[int | None, typer.Option(help="One profile; default all of the source")] = None,
    force: Annotated[bool, typer.Option(help="Even while a run is using it")] = False,
) -> None:
    """Archive a profile (kept for archive_keep_days) and start a fresh one. Warm it up again."""

    async def go() -> int:
        pool, redis = _profile_pool()
        busy = 0
        try:
            indexes = [index] if index is not None else pool.store.indexes(source_key)
            for i in indexes:
                profile = pool.store.get(source_key, i)
                holder = await pool.leased_by(profile)
                if holder and not force:
                    typer.echo(f"{profile.label} is in use by run {holder}; skipped (use --force)")
                    busy += 1
                    continue
                archived = await pool.recycle(profile)
                typer.echo(
                    f"recycled {profile.label}" + (f" (old profile in {archived})" if archived else "")
                )
        finally:
            await redis.aclose()
        return busy

    raise typer.Exit(code=1 if asyncio.run(go()) else 0)


@app.command("selectors-lock")
def selectors_lock(adapter: str) -> None:
    """Record an adapter's selectors.yaml in its selectors.lock after bumping its version (04 §5.2)."""
    import heimdall.adapters
    from heimdall.adapters.browser_kit import write_lock

    directory = Path(heimdall.adapters.__file__).parent / adapter
    try:
        lock = write_lock(directory)
    except (FileNotFoundError, ValueError) as exc:
        raise typer.BadParameter(str(exc)) from exc
    typer.echo(f"{adapter}: selectors version {lock['version']} locked")


if __name__ == "__main__":
    app()
