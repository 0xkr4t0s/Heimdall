"""API tests through the real app (07, 06 §5, 08 §3 Security). Adapters run inline, no network."""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator
from typing import Any

import httpx
import pyotp
import pytest
from fastapi import FastAPI
from pydantic import SecretStr
from sqlalchemy import select
from typer.testing import CliRunner

from heimdall.adapters.registry import Registry
from heimdall.ai.policy import load_providers
from heimdall.ai.providers.claude import ClaudeProvider
from heimdall.api.app import create_app
from heimdall.api.state import AppState
from heimdall.audit.models import AuditLog
from heimdall.auth.service import create_operator
from heimdall.cli import app as cli
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.models import Setting
from heimdall.core.vault import new_master_key
from heimdall.jobs.runner import Deps
from tests.integration.helpers import PNG, InlineEnqueuer

PASSWORD = "correct horse battery staple"
PUBLIC = {("GET", "/api/health"), ("POST", "/api/auth/login")}


class Api:
    def __init__(self, client: httpx.AsyncClient, totp_secret: str) -> None:
        self.client = client
        self.totp = pyotp.TOTP(totp_secret)
        self.csrf = ""

    async def login(self, code: str | None = None) -> httpx.Response:
        r = await self.client.post(
            "/api/auth/login",
            json={"username": "operator", "password": PASSWORD, "totp": code or self.totp.now()},
        )
        if r.status_code == 200:
            self.csrf = r.json()["csrf_token"]
        return r

    def h(self) -> dict[str, str]:
        return {"X-CSRF-Token": self.csrf}

    async def post(self, url: str, **kw: Any) -> httpx.Response:
        return await self.client.post(url, headers=self.h(), **kw)

    async def patch(self, url: str, **kw: Any) -> httpx.Response:
        return await self.client.patch(url, headers=self.h(), **kw)

    async def delete(self, url: str, **kw: Any) -> httpx.Response:
        return await self.client.delete(url, headers=self.h(), **kw)

    async def put(self, url: str, **kw: Any) -> httpx.Response:
        return await self.client.put(url, headers=self.h(), **kw)


@pytest.fixture
async def app_and_secret(settings: Settings, db: Database, redis: Any) -> AsyncIterator[tuple[FastAPI, str]]:
    async with db.session() as s, s.begin():
        new = await create_operator(s, username="operator", password=PASSWORD)
    enqueuer = InlineEnqueuer()
    app = create_app(settings, registry=Registry.discover(environ={}), enqueuer=enqueuer)
    async with app.router.lifespan_context(app):
        state: AppState = app.state.heimdall
        enqueuer.deps = Deps(state.db, state.redis, state.store, state.registry, settings, enqueuer)
        yield app, new.totp_secret
        await enqueuer.drain()


@pytest.fixture
async def api(app_and_secret: tuple[FastAPI, str]) -> AsyncIterator[Api]:
    app, secret = app_and_secret
    transport = httpx.ASGITransport(app=app, client=("127.0.0.1", 50000))
    async with httpx.AsyncClient(transport=transport, base_url="http://testserver") as client:
        yield Api(client, secret)


async def signed_in(api: Api) -> Api:
    assert (await api.login()).status_code == 200
    return api


async def test_08_every_non_public_route_needs_sign_in(api: Api, app_and_secret: tuple[FastAPI, str]) -> None:
    spec = (await api.client.get("/api/openapi.json")).json()
    checked = 0
    for path, ops in spec["paths"].items():
        for method in ops:
            if (method.upper(), path) in PUBLIC:
                continue
            url = path.replace("{", "").replace("}", "")  # placeholder values are fine: auth runs first
            r = await api.client.request(method.upper(), url)
            assert r.status_code == 401, (method, path, r.status_code)
            assert r.headers["content-type"].startswith("application/problem+json")
            checked += 1
    assert checked >= 20


async def test_health_is_public(api: Api) -> None:
    r = await api.client.get("/api/health")
    assert r.status_code == 200 and r.json()["database"] and r.json()["redis"]
    assert "default-src 'self'" in r.headers["content-security-policy"]


async def test_nfr002_login_sets_httponly_strict_session(api: Api, db: Database) -> None:
    r = await api.login()
    assert r.status_code == 200
    cookies = r.headers.get_list("set-cookie")
    session = next(c for c in cookies if c.startswith("heimdall_session="))
    assert "HttpOnly" in session and "SameSite=strict" in session
    me = await api.client.get("/api/auth/me")
    assert me.json()["username"] == "operator"
    async with db.session() as s:
        actions = (await s.scalars(select(AuditLog.action).where(AuditLog.action.like("auth.%")))).all()
    assert "auth.login" in actions


async def test_nfr002_wrong_code_and_replayed_code_are_refused(api: Api) -> None:
    assert (await api.login("000000" if api.totp.now() != "000000" else "111111")).status_code == 401
    code = api.totp.now()
    assert (await api.login(code)).status_code == 200
    assert (await api.login(code)).status_code == 401  # same time step cannot be used twice


async def test_nfr002_failed_logins_are_rate_limited_and_audited(api: Api, db: Database) -> None:
    for _ in range(5):
        r = await api.client.post(
            "/api/auth/login", json={"username": "operator", "password": "nope", "totp": "123456"}
        )
        assert r.status_code == 401
    assert (await api.login()).status_code == 429
    async with db.session() as s:
        failed = (await s.scalars(select(AuditLog).where(AuditLog.action == "auth.login_failed"))).all()
    assert len(failed) >= 5 and all("password" not in json.dumps(f.details) for f in failed)


async def test_06_csrf_header_required_for_changes(api: Api) -> None:
    await signed_in(api)
    r = await api.client.post("/api/cases", json={"title": "No header"})
    assert r.status_code == 403
    assert (await api.post("/api/cases", json={"title": "With header"})).status_code == 201


async def test_core001_case_lifecycle_and_notes(api: Api) -> None:
    await signed_in(api)
    case = (
        await api.post("/api/cases", json={"title": "Harbour fire", "tags": ["Media", "media", " "]})
    ).json()
    assert case["status"] == "open" and case["tags"] == ["media"]
    cid = case["id"]
    renamed = (await api.patch(f"/api/cases/{cid}", json={"title": "Grain terminal fire"})).json()
    assert renamed["title"] == "Grain terminal fire"
    note = (await api.post(f"/api/cases/{cid}/notes", json={"body_md": "# Berth 7"})).json()
    assert (
        await api.patch(f"/api/notes/{note['id']}", json={"body_md": "# Berth 7 signage"})
    ).status_code == 200
    notes = (await api.client.get(f"/api/cases/{cid}/notes")).json()["items"]
    assert [n["body_md"] for n in notes] == ["# Berth 7 signage"]
    archived = (await api.patch(f"/api/cases/{cid}", json={"status": "archived"})).json()
    assert archived["status"] == "archived"
    listed = (await api.client.get("/api/cases?status=archived")).json()["items"]
    assert [c["id"] for c in listed] == [cid]
    assert (await api.delete(f"/api/cases/{cid}")).status_code == 204
    assert (await api.client.get(f"/api/cases/{cid}")).status_code == 404


async def test_07_validation_errors_are_problem_details(api: Api) -> None:
    await signed_in(api)
    r = await api.post("/api/cases", json={"title": ""})
    body = r.json()
    assert (
        r.status_code == 422 and body["title"] == "Invalid input" and body["errors"][0]["loc"][-1] == "title"
    )


async def test_evd001_upload_list_download_verify_delete(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Evidence"})).json()["id"]
    up = await api.post(f"/api/cases/{cid}/evidence", files={"file": ("photo.jpg", PNG, "image/jpeg")})
    assert up.status_code == 201
    item = up.json()
    assert item["mime"] == "image/png" and item["origin"] == "upload" and len(item["sha256"]) == 64
    page = (await api.client.get(f"/api/cases/{cid}/evidence")).json()
    assert [i["sha256"] for i in page["items"]] == [item["sha256"]] and page["next_cursor"] is None
    content = await api.client.get(f"/api/evidence/{item['sha256']}/content")
    assert content.content == PNG and "sandbox" in content.headers["content-security-policy"]
    assert (await api.post(f"/api/evidence/{item['sha256']}/verify")).json()["ok"] is True
    assert (await api.delete(f"/api/evidence/{item['sha256']}", params={"case_id": cid})).status_code == 422
    gone = await api.delete(
        f"/api/evidence/{item['sha256']}", params={"case_id": cid, "reason": "wrong file"}
    )
    assert gone.status_code == 204
    assert (await api.client.get(f"/api/cases/{cid}/evidence")).json()["items"] == []
    # A case that has held evidence cannot be hard-deleted.
    assert (await api.delete(f"/api/cases/{cid}")).status_code == 409


async def test_mv014_near_duplicates_over_api(api: Api) -> None:
    await signed_in(api)
    here = (await api.post("/api/cases", json={"title": "Here"})).json()["id"]
    other = (await api.post("/api/cases", json={"title": "Elsewhere"})).json()["id"]
    from io import BytesIO

    from PIL import Image

    buf = BytesIO()
    Image.radial_gradient("L").save(buf, "PNG")
    for cid in (here, other):
        await api.post(
            f"/api/cases/{cid}/evidence", files={"file": ("photo.png", buf.getvalue(), "image/png")}
        )
    found = (await api.client.get(f"/api/cases/{here}/near-duplicates")).json()
    assert len(found) == 1 and found[0]["total"] == 1
    match = found[0]["matches"][0]
    assert match["case_id"] == other and match["case_title"] == "Elsewhere" and match["distance"] == 0
    too_far = await api.client.get(f"/api/cases/{here}/near-duplicates", params={"max_distance": 17})
    assert too_far.status_code == 422
    assert (await api.client.get("/api/cases/01K6NOCASE0000000000000000/near-duplicates")).status_code == 404


async def test_evidence_pagination(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Paging"})).json()["id"]
    for i in range(3):
        await api.post(
            f"/api/cases/{cid}/evidence", files={"file": (f"{i}.txt", f"file {i}".encode(), "text/plain")}
        )
    first = (await api.client.get(f"/api/cases/{cid}/evidence", params={"limit": 2})).json()
    second = (
        await api.client.get(
            f"/api/cases/{cid}/evidence", params={"limit": 2, "cursor": first["next_cursor"]}
        )
    ).json()
    shas = [i["sha256"] for i in first["items"] + second["items"]]
    assert len(first["items"]) == 2 and len(set(shas)) == 3 and second["next_cursor"] is None


async def test_core003_job_over_api_with_sse_stream(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Job"})).json()["id"]
    r = await api.post(
        f"/api/cases/{cid}/jobs",
        json={"adapters": ["demo_echo"], "input": {"message": "hi", "steps": 2, "delay_s": 0}},
    )
    assert r.status_code == 202
    job_id = r.json()["job_id"]
    events: list[dict[str, Any]] = []
    async with api.client.stream("GET", f"/api/jobs/{job_id}/events") as stream:
        async for line in stream.aiter_lines():
            if line.startswith("data: "):
                events.append(json.loads(line[6:]))
    types = [e["type"] for e in events]
    assert types[0] == "job_status" and events[-1]["payload"]["status"] == "succeeded"
    assert types.count("result") == 2 and "evidence" in types
    ids = [e["id"] for e in events]
    assert ids == sorted(ids) and len(set(ids)) == len(ids)
    # Reconnect with Last-Event-ID: only later events are replayed.
    async with api.client.stream(
        "GET", f"/api/jobs/{job_id}/events", headers={"Last-Event-ID": str(ids[-2])}
    ) as stream:
        replay = [json.loads(line[6:]) async for line in stream.aiter_lines() if line.startswith("data: ")]
    assert [e["id"] for e in replay] == [ids[-1]]
    job = (await api.client.get(f"/api/jobs/{job_id}")).json()
    assert job["status"] == "succeeded" and job["runs"][0]["adapter_version"] == "1.0.0"
    results = (await api.client.get(f"/api/jobs/{job_id}/results", params={"kind": "EchoResult"})).json()
    assert [x["payload"]["step"] for x in results] == [1, 2]


async def test_mv001_frames_by_engines_job_over_api(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Frames"})).json()["id"]
    r = await api.post(
        f"/api/cases/{cid}/jobs",
        json={
            "adapters": ["demo_echo"],
            "input": {"steps": 1, "delay_s": 0},
            "each": [{"message": "one"}, {"message": "two"}],
            "recipe": "reverse_video_search",
        },
    )
    assert r.status_code == 202
    job_id = r.json()["job_id"]
    async with api.client.stream("GET", f"/api/jobs/{job_id}/events") as stream:
        async for _ in stream.aiter_lines():  # until the job finishes
            pass
    job = (await api.client.get(f"/api/jobs/{job_id}")).json()
    assert job["status"] == "succeeded"
    assert sorted(run["input"]["message"] for run in job["runs"]) == ["one", "two"]
    assert job["input"]["each"] == [{"message": "one"}, {"message": "two"}]


async def test_job_input_rejected_with_locations(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Bad job"})).json()["id"]
    r = await api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["demo_echo"], "input": {"steps": 99}})
    body = r.json()
    assert r.status_code == 422 and ["input", "message"] in [e["loc"] for e in body["errors"]]


async def test_core012_adapters_listed_and_can_be_turned_off(api: Api) -> None:
    await signed_in(api)
    listed = (await api.client.get("/api/adapters")).json()
    demo = next(a for a in listed if a["name"] == "demo_echo")
    assert demo["enabled"] and demo["egress_route"] == "direct"
    assert demo["metrics"] == {
        "window_days": 7, "runs": 0, "succeeded": 0, "failed": 0,
        "success_rate": None, "latency_p50_ms": None, "latency_p95_ms": None,
    }  # fmt: skip
    off = (await api.patch("/api/adapters/demo_echo", json={"enabled": False})).json()
    assert off["enabled"] is False and off["off_reason"] == "turned off"
    cid = (await api.post("/api/cases", json={"title": "Off"})).json()["id"]
    r = await api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["demo_echo"], "input": {"message": "x"}})
    assert r.status_code == 409
    bad = await api.patch("/api/adapters/demo_echo", json={"egress_route": "nowhere"})
    assert bad.status_code == 422


def record_canaries(*outcomes: dict[str, Any]) -> tuple[int, list[dict[str, Any]]]:
    """`heimdall canaries record`, as scripts/run_canaries.py calls it (08 §5)."""
    result = CliRunner().invoke(cli, ["canaries", "record"], input=json.dumps(list(outcomes)))
    lines = [json.loads(line) for line in result.output.splitlines() if line.startswith("{")]
    return result.exit_code, lines


def canary(status: str, ran_at: str, message: str | None = None) -> dict[str, Any]:
    return {
        "adapter": "demo_echo",
        "status": status,
        "ran_at": ran_at,
        "duration_ms": 1200,
        "message": message,
    }


async def test_core012_canary_results_on_the_health_page(api: Api) -> None:
    """Canary outcomes join the adapter listing; two failures in a row raise the alert, a skipped run
    neither clears nor extends the streak, and a pass clears it."""
    await signed_in(api)

    async def demo() -> dict[str, Any]:
        listed = (await api.client.get("/api/adapters")).json()
        return next(a for a in listed if a["name"] == "demo_echo")

    assert (await demo())["canary"] is None
    code, lines = await asyncio.to_thread(record_canaries, canary("failed", "2026-10-09T03:00:00Z", "boom"))
    assert code == 0 and lines == [
        {"adapter": "demo_echo", "status": "failed", "consecutive_failures": 1, "alert": False}
    ]
    code, lines = await asyncio.to_thread(
        record_canaries,
        canary("failed", "2026-10-10T03:00:00Z", "x" * 900),
        canary("skipped", "2026-10-10T03:05:00Z", "no key"),
    )
    assert code == 0 and [line["alert"] for line in lines] == [True, True]
    state = (await demo())["canary"]
    assert state == {
        "last_status": "skipped", "last_run_at": "2026-10-10T03:05:00Z", "last_duration_ms": 1200,
        "last_pass_at": None, "last_failure_at": "2026-10-10T03:00:00Z",
        "consecutive_failures": 2, "alert": True, "message": "no key",
    }  # fmt: skip
    await asyncio.to_thread(record_canaries, canary("passed", "2026-10-11T03:00:00Z"))
    state = (await demo())["canary"]
    assert state["consecutive_failures"] == 0 and state["alert"] is False
    assert (
        state["last_pass_at"] == "2026-10-11T03:00:00Z" and state["last_failure_at"] == "2026-10-10T03:00:00Z"
    )

    code, _ = await asyncio.to_thread(
        record_canaries, {**canary("passed", "2026-10-11T03:00:00Z"), "adapter": "nope"}
    )
    assert code != 0


async def test_evd003_capture_endpoint_and_noisy_toggle(api: Api, db: Database) -> None:
    """POST /captures starts the page_capture recipe; archiving (EVD-004) is a noisy action, refused
    until the case allows it (06 §4)."""
    await signed_in(api)
    case = (await api.post("/api/cases", json={"title": "Capture"})).json()
    cid = case["id"]
    assert case["noisy_actions"] is False

    r = await api.post(f"/api/cases/{cid}/captures", json={"url": "https://example.org/a"})
    assert r.status_code == 202
    job = (await api.client.get(f"/api/jobs/{r.json()['job_id']}")).json()
    assert job["recipe"] == "page_capture"
    (run,) = job["runs"]
    assert run["adapter"] == "capture_page" and run["queue"] == "browser" and run["egress_route"] == "vpn"

    noisy = {"url": "https://example.org/a", "archive": True}
    r = await api.post(f"/api/cases/{cid}/captures", json=noisy)
    assert r.status_code == 409 and r.json()["detail"] == "noisy actions are off for this case"
    r = await api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["capture_page"], "input": noisy})
    assert r.status_code == 409  # the generic job endpoint enforces it too

    patched = await api.patch(f"/api/cases/{cid}", json={"noisy_actions": True})
    assert patched.status_code == 200 and patched.json()["noisy_actions"] is True
    assert (await api.post(f"/api/cases/{cid}/captures", json=noisy)).status_code == 202
    async with db.session() as s:
        actions = (
            await s.scalars(select(AuditLog).where(AuditLog.case_id == cid, AuditLog.action == "case.update"))
        ).all()
    assert any(a.details.get("noisy_actions") is True for a in actions)

    r = await api.post(f"/api/cases/{cid}/captures", json={"url": "http://redis:6379/"})
    assert r.status_code == 422  # internal hosts are refused before any request (06 §8)


async def test_ai006_case_llm_policy(api: Api, db: Database) -> None:
    """Each case picks which LLM may see its material (ADR-0010); hosted by default, changes audited."""
    await signed_in(api)
    case = (await api.post("/api/cases", json={"title": "Default policy"})).json()
    assert case["llm_policy"] == "hosted"
    sensitive = (await api.post("/api/cases", json={"title": "Sensitive", "llm_policy": "local_only"})).json()
    assert sensitive["llm_policy"] == "local_only"

    patched = await api.patch(f"/api/cases/{case['id']}", json={"llm_policy": "disabled"})
    assert patched.status_code == 200 and patched.json()["llm_policy"] == "disabled"
    assert (await api.patch(f"/api/cases/{case['id']}", json={"llm_policy": "default"})).status_code == 422
    async with db.session() as s:
        actions = (
            await s.scalars(
                select(AuditLog).where(AuditLog.case_id == case["id"], AuditLog.action == "case.update")
            )
        ).all()
    assert any(a.details.get("llm_policy") == "disabled" for a in actions)


async def test_ai006_status_reports_configuration_never_keys(api: Api, settings: Settings) -> None:
    await signed_in(api)
    r = await api.client.get("/api/ai/status")
    assert r.status_code == 200
    body = r.json()
    assert body["policies"] == ["hosted", "local_only", "disabled"] and body["default_policy"] == "hosted"
    assert body["hosted"]["api_key_set"] is False and body["hosted"]["configured"] is False
    assert body["hosted"]["model"] == settings.ai.model
    assert body["local"]["configured"] is False


async def test_nfr008_anthropic_key_entered_in_settings_is_write_only_and_encrypted(
    api: Api, settings: Settings, db: Database
) -> None:
    await signed_in(api)
    key = "sk-ant-api03-" + "k" * 40 + "Q7rT"
    settings.ai.anthropic_api_key = SecretStr("sk-ant-from-the-environment")

    # Without HEIMDALL_SECRETS_KEY nothing can be stored; the environment's key is in use.
    hosted = (await api.client.get("/api/ai/status")).json()["hosted"]
    assert hosted["key_storage_ready"] is False and hosted["api_key_source"] == "environment"
    assert (await api.put("/api/ai/anthropic-key", json={"api_key": key})).status_code == 409

    master = SecretStr(new_master_key())
    settings.secrets_key = master
    assert (await api.put("/api/ai/anthropic-key", json={"api_key": "too short"})).status_code == 422
    near_miss = "sk-ant-api03-" + "z" * 30 + " tail"  # a real key with a typo is still a secret
    r = await api.put("/api/ai/anthropic-key", json={"api_key": near_miss})
    assert r.status_code == 422 and "zzzz" not in r.text
    r = await api.put("/api/ai/anthropic-key", json={"api_key": f"  {key}\n"})
    assert r.status_code == 200 and key not in r.text
    hosted = r.json()["hosted"]
    assert hosted["api_key_source"] == "settings" and hosted["api_key_hint"] == "Q7rT"
    assert hosted["configured"] is True and hosted["api_key_problem"] is None
    status = await api.client.get("/api/ai/status")
    assert key not in status.text and "sk-ant-from-the-environment" not in status.text

    async with db.session() as s:
        row = await s.get(Setting, "secret:anthropic_api_key")
        assert row is not None and key not in json.dumps(row.value)
        audits = (await s.scalars(select(AuditLog).where(AuditLog.action.like("settings.secret%")))).all()
    assert [a.subject_id for a in audits] == ["anthropic_api_key"]
    assert all(key not in json.dumps(a.details) for a in audits)

    # The workers use the stored key over the environment's.
    providers = await load_providers(db, settings, {})
    assert isinstance(providers.hosted, ClaudeProvider)
    assert providers.hosted._client.api_key == key  # pyright: ignore[reportPrivateUsage]
    await providers.aclose()

    # Another HEIMDALL_SECRETS_KEY, or none, can't read it: no hosted provider and no quiet fallback,
    # in the workers and in `heimdall ai-check` alike.
    for other in (SecretStr(new_master_key()), None):
        settings.secrets_key = other
        hosted = (await api.client.get("/api/ai/status")).json()["hosted"]
        assert hosted["configured"] is False and hosted["api_key_problem"]
        providers = await load_providers(db, settings, {})
        assert providers.hosted is None and providers.hosted_problem and key not in providers.hosted_problem
    checked = await asyncio.to_thread(CliRunner().invoke, cli, ["ai-check"])
    assert checked.exit_code == 1 and "HEIMDALL_SECRETS_KEY" in checked.output
    assert "from HEIMDALL_AI__ANTHROPIC_API_KEY" not in checked.output

    # A damaged row reads as unusable rather than failing the status or a run.
    settings.secrets_key = master
    async with db.session() as s, s.begin():
        row = await s.get(Setting, "secret:anthropic_api_key")
        assert row is not None
        row.value = {"key_id": row.value["key_id"], "hint": "Q7rT"}
    hosted = (await api.client.get("/api/ai/status")).json()["hosted"]
    assert hosted["configured"] is False and hosted["api_key_problem"]
    assert (await load_providers(db, settings, {})).hosted is None

    assert (await api.delete("/api/ai/anthropic-key")).status_code == 204
    hosted = (await api.client.get("/api/ai/status")).json()["hosted"]
    assert hosted["api_key_source"] == "environment" and hosted["api_key_hint"] is None
    assert (await api.delete("/api/ai/anthropic-key")).status_code == 204


async def test_graph002_operator_entities_statements_graph_and_notes(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Graph"})).json()["id"]
    other = (await api.post("/api/cases", json={"title": "Other"})).json()["id"]
    r = await api.post(
        f"/api/cases/{cid}/entities",
        json={"schema": "HdDomain", "properties": {"name": ["Example.com"], "registrar": ["Gandi"]}},
    )
    assert r.status_code == 201
    domain = r.json()
    assert domain["schema"] == "HdDomain" and domain["caption"] == "Example.com"
    assert {st["origin"] for st in domain["statements"]} == {"operator"}
    ip = (
        await api.post(
            f"/api/cases/{cid}/entities",
            json={"schema": "HdIpAddress", "properties": {"ipAddress": ["192.0.2.1"]}},
        )
    ).json()
    link = (
        await api.post(
            f"/api/cases/{cid}/entities",
            json={
                "schema": "HdResolvesTo",
                "properties": {"domain": [domain["id"]], "ipAddress": [ip["id"]]},
            },
        )
    ).json()
    bad = await api.post(
        f"/api/cases/{cid}/entities", json={"schema": "HdDomain", "properties": {"name": ["not a domain!"]}}
    )
    assert bad.status_code == 422 and "domain" in bad.json()["detail"]

    graph = (await api.client.get(f"/api/cases/{cid}/graph", params={"root": domain["id"]})).json()
    assert {n["id"] for n in graph["nodes"]} == {domain["id"], ip["id"]}
    assert graph["edges"] == [
        {
            "source_id": domain["id"],
            "target_id": ip["id"],
            "rel_entity_id": link["id"],
            "schema": "HdResolvesTo",
            "prop": None,
            "directed": True,
        }
    ]
    assert (
        await api.client.get(f"/api/cases/{other}/graph", params={"root": domain["id"]})
    ).status_code == 404

    registrar = next(st["id"] for st in domain["statements"] if st["prop"] == "registrar")
    patched = (
        await api.patch(
            f"/api/entities/{domain['id']}",
            json={"add": {"nameservers": ["ns1.example.net"]}, "retract": [registrar]},
        )
    ).json()
    assert patched["properties"] == {"name": ["Example.com"], "nameservers": ["ns1.example.net"]}
    listed = (await api.client.get(f"/api/cases/{cid}/entities", params={"schema": "HdDomain"})).json()[
        "items"
    ]
    assert [e["id"] for e in listed] == [domain["id"]]

    note = await api.post(
        f"/api/cases/{cid}/notes", json={"body_md": "registered last week", "entity_id": domain["id"]}
    )
    assert note.status_code == 201
    await api.post(f"/api/cases/{cid}/notes", json={"body_md": "case note"})
    on_entity = (await api.client.get(f"/api/cases/{cid}/notes", params={"entity_id": domain["id"]})).json()[
        "items"
    ]
    assert [n["body_md"] for n in on_entity] == ["registered last week"]
    foreign = await api.post(f"/api/cases/{other}/notes", json={"body_md": "x", "entity_id": domain["id"]})
    assert foreign.status_code == 422


async def test_core007_search_endpoint(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Harbour fire"})).json()["id"]
    await api.post(f"/api/cases/{cid}/notes", json={"body_md": "Tug *Volna* left berth 7 at dawn."})
    for i in range(2):
        await api.post(
            f"/api/cases/{cid}/evidence",
            files={"file": (f"log{i}.txt", f"Harbour log {i}: tug Volna sighted".encode(), "text/plain")},
        )
    first = (await api.client.get("/api/search", params={"q": "volna", "limit": 2})).json()
    assert len(first["items"]) == 2 and first["next_cursor"]
    rest = (
        await api.client.get("/api/search", params={"q": "volna", "limit": 2, "cursor": first["next_cursor"]})
    ).json()
    hits = first["items"] + rest["items"]
    assert sorted(h["kind"] for h in hits) == ["evidence", "evidence", "note"] and rest["next_cursor"] is None
    assert all(h["case_id"] == cid and h["case_title"] == "Harbour fire" for h in hits)
    assert any(p["match"] and p["text"].lower() == "volna" for p in hits[0]["snippet"])
    notes = (
        await api.client.get("/api/search", params={"q": "volna", "kind": ["note"], "case_id": cid})
    ).json()
    assert [h["kind"] for h in notes["items"]] == ["note"]
    evidence = next(h for h in hits if h["kind"] == "evidence")
    assert evidence["mime"] == "text/plain" and evidence["title"].startswith("log")
    # A cursor belongs to its query; an empty query is invalid input.
    bad = await api.client.get("/api/search", params={"q": "tug", "cursor": first["next_cursor"]})
    assert bad.status_code == 400
    assert (await api.client.get("/api/search", params={"q": ""})).status_code == 422


async def test_graph005_graph_view_filters_and_graph007_pivots(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Pivots"})).json()["id"]
    sha = (
        await api.post(f"/api/cases/{cid}/evidence", files={"file": ("photo.png", PNG, "image/png")})
    ).json()["sha256"]
    image = (
        await api.post(
            f"/api/cases/{cid}/entities",
            json={
                "schema": "Image",
                "properties": {
                    "fileName": ["photo.png"],
                    "contentHash": [sha.upper()],
                    "sourceUrl": ["https://example.com/photo.png"],
                },
            },
        )
    ).json()
    person = (
        await api.post(
            f"/api/cases/{cid}/entities", json={"schema": "Person", "properties": {"name": ["Jo"]}}
        )
    ).json()

    whole = (await api.client.get(f"/api/cases/{cid}/graph")).json()
    assert {n["id"] for n in whole["nodes"]} == {image["id"], person["id"]} and whole["truncated"] is False
    assert all(n["depth"] == 0 for n in whole["nodes"])
    none = await api.client.get(f"/api/cases/{cid}/graph", params={"source": "revimg_yandex"})
    assert none.json()["nodes"] == []
    filtered = await api.client.get(
        f"/api/cases/{cid}/graph", params={"source": ["operator"], "since": "2000-01-01T00:00:00Z"}
    )
    assert len(filtered.json()["nodes"]) == 2
    facets = (await api.client.get(f"/api/cases/{cid}/graph/facets")).json()
    assert facets["schemata"] == {"Image": 1, "Person": 1} and facets["sources"] == {"operator": 2}

    pivots = (await api.client.get(f"/api/entities/{image['id']}/pivots")).json()
    offered = {(p["adapter"], p["kind"]) for p in pivots}
    assert {
        ("revimg_yandex", "Image"),
        ("revimg_google_lens", "Image"),
        ("media_ocr", "Image"),
        ("media_metadata", "Image"),
        ("capture_page", "Url"),
        ("media_ingest", "Url"),
    } <= offered
    assert not any(p["adapter"] == "media_keyframes" for p in pivots)  # a video pivot; this is an image
    yandex = next(p for p in pivots if p["adapter"] == "revimg_yandex")
    assert yandex["input"] == {"image_sha256": sha} and yandex["noisy"] is False
    assert (await api.client.get(f"/api/entities/{person['id']}/pivots")).json() == []
    domain = (
        await api.post(
            f"/api/cases/{cid}/entities", json={"schema": "HdDomain", "properties": {"name": ["example.com"]}}
        )
    ).json()
    crtsh = [
        p
        for p in (await api.client.get(f"/api/entities/{domain['id']}/pivots")).json()
        if p["adapter"] == "ti_crtsh"
    ]
    assert [(p["kind"], p["input"]) for p in crtsh] == [("HdDomain", {"domain": "example.com"})]  # TI-001
    assert (await api.client.get("/api/entities/nope/pivots")).status_code == 404
    domain = (
        await api.post(
            f"/api/cases/{cid}/entities",
            json={"schema": "HdDomain", "properties": {"name": ["www.example.com"]}},
        )
    ).json()
    domain_pivots = (await api.client.get(f"/api/entities/{domain['id']}/pivots")).json()
    assert {(p["adapter"], p["kind"]) for p in domain_pivots} >= {
        ("ti_dns", "HdDomain"),
        ("ti_rdap", "HdDomain"),
    }
    assert all(
        p["input"] == {"domain": "www.example.com"} for p in domain_pivots if p["adapter"].startswith("ti_")
    )

    # One click: the pivot's input is a job input as it stands.
    job = await api.post(f"/api/cases/{cid}/jobs", json={"adapters": ["media_ocr"], "input": yandex["input"]})
    assert job.status_code == 202


async def test_graph005_source_values_are_capped(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "Caps"})).json()["id"]
    r = await api.client.get(f"/api/cases/{cid}/graph", params={"source": "x" * 81})
    assert r.status_code == 422


async def test_graph003_graph004_merge_suggestions_merge_split_undo(api: Api) -> None:
    await signed_in(api)
    cid = (await api.post("/api/cases", json={"title": "People"})).json()["id"]

    async def person(props: dict[str, list[str]]) -> dict[str, Any]:
        r = await api.post(f"/api/cases/{cid}/entities", json={"schema": "Person", "properties": props})
        assert r.status_code == 201
        return r.json()

    jane = await person({"name": ["Jane Doe"], "birthDate": ["1980-02-03"]})
    twin = await person({"name": ["Jane Doe"], "birthDate": ["1980-02-03"], "alias": ["JD"]})
    by_mail = await person({"name": ["J"], "email": ["jd@example.com"]})
    same_mail = await person({"name": ["Jay"], "email": ["JD@example.com"]})
    assert same_mail["id"] == by_mail["id"] and same_mail["merged_into"] is None  # auto-merged
    assert len({st["entity_id"] for st in same_mail["statements"]}) == 2  # each keeps its statements

    suggestions = (await api.client.get(f"/api/cases/{cid}/merge-suggestions")).json()["items"]
    assert [(s["reason"], {s["entity_a"]["id"], s["entity_b"]["id"]}) for s in suggestions] == [
        ("same name and birth date", {jane["id"], twin["id"]})
    ]
    accepted = await api.post(f"/api/cases/{cid}/merge-suggestions/{suggestions[0]['id']}/accept")
    assert accepted.status_code == 204
    again = await api.post(f"/api/cases/{cid}/merge-suggestions/{suggestions[0]['id']}/reject")
    assert again.status_code == 409
    merged_twin = (await api.client.get(f"/api/entities/{twin['id']}")).json()
    assert merged_twin["merged_into"] == jane["id"]

    company = (
        await api.post(
            f"/api/cases/{cid}/entities", json={"schema": "Company", "properties": {"name": ["Acme"]}}
        )
    ).json()
    bad = await api.post("/api/entities/merge", json={"keep": jane["id"], "merge": [company["id"]]})
    assert bad.status_code == 422
    merged = await api.post("/api/entities/merge", json={"keep": jane["id"], "merge": [by_mail["id"]]})
    assert merged.status_code == 200
    detail = merged.json()
    assert detail["properties"]["email"] == ["jd@example.com", "JD@example.com"]
    assert detail["properties"]["alias"] == ["JD"]

    history = (await api.client.get(f"/api/entities/{jane['id']}/merges")).json()["items"]
    assert [(m["merged"]["id"], m["actor"]) for m in history][:2] == [
        (by_mail["id"], "operator"),
        (twin["id"], "operator"),
    ]
    undone = await api.post(f"/api/merges/{history[0]['id']}/undo")
    assert undone.status_code == 200 and undone.json()["undone_at"]
    assert (await api.post(f"/api/merges/{history[0]['id']}/undo")).status_code == 409
    assert (await api.post("/api/merges/nope/undo")).status_code == 404

    alias = next(st["id"] for st in detail["statements"] if st["prop"] == "alias")
    split = await api.post(f"/api/entities/{jane['id']}/split", json={"statement_ids": [alias]})
    assert split.status_code == 201
    new = split.json()
    assert new["schema"] == "Person" and new["caption"] == "JD"
    after = (await api.client.get(f"/api/entities/{jane['id']}")).json()
    assert "alias" not in after["properties"]
    bad_split = await api.post(f"/api/entities/{jane['id']}/split", json={"statement_ids": [alias]})
    assert bad_split.status_code == 422


async def test_graph006_cross_case_matches_over_api(api: Api) -> None:
    api = await signed_in(api)
    cids = []
    for title in ("Harbour fire", "Grain fraud"):
        cids.append((await api.post("/api/cases", json={"title": title})).json()["id"])
    ids = []
    for cid in cids:
        made = await api.post(
            f"/api/cases/{cid}/entities",
            json={"schema": "Vessel", "properties": {"name": ["Grain Runner"], "imoNumber": ["9074729"]}},
        )
        ids.append(made.json()["id"])

    listed = (await api.client.get(f"/api/cases/{cids[0]}/cross-case-matches")).json()["items"]
    assert listed == [
        {
            "entity": {"id": ids[0], "schema": "Vessel", "caption": "Grain Runner"},
            "matches": [
                {
                    "entity": {"id": ids[1], "schema": "Vessel", "caption": "Grain Runner"},
                    "case_id": cids[1],
                    "case_title": "Grain fraud",
                    "reason": "same strong identifier",
                }
            ],
        }
    ]
    links = (await api.client.get(f"/api/entities/{ids[1]}/cross-case-matches")).json()["items"]
    assert [(m["entity"]["id"], m["case_id"]) for m in links] == [(ids[0], cids[0])]
    assert (await api.client.get("/api/cases/nope/cross-case-matches")).status_code == 404
    assert (await api.client.get("/api/entities/nope/cross-case-matches")).status_code == 404
