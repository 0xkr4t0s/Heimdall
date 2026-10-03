"""`heimdall` command line (10-runbook §10)."""

from __future__ import annotations

import asyncio
import getpass
from pathlib import Path
from typing import Annotated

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


if __name__ == "__main__":
    app()
