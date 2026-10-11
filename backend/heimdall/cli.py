"""`heimdall` command line (10-runbook §10)."""

from __future__ import annotations

import asyncio
import getpass
from pathlib import Path
from typing import Annotated, Any

import typer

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


@app.command("ai-check")
def ai_check(
    policy: Annotated[str, typer.Option(help="hosted | local_only: which provider to try")] = "hosted",
    embed: Annotated[bool, typer.Option(help="Also try the local embedding model")] = False,
) -> None:
    """Send a fixed test prompt (no case data) to an LLM provider and report the reply (ADR-0010)."""

    async def go() -> int:
        import time

        from heimdall.ai import prompts
        from heimdall.ai.policy import build_providers
        from heimdall.core.config import get_settings
        from heimdall.core.errors import AdapterError

        providers = build_providers(get_settings())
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
