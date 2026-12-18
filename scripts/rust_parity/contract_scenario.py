"""The calls the API recording is made of (card R7). See contract_api.py.

One operator works through one sitting: signs in, opens cases, uploads evidence, runs `demo_echo`
jobs, builds a graph, resolves entities, searches, geolocates by hand, changes settings, signs out.
Every route of `frontend/src/api/openapi.json` is called at least once, with the answers a client
meets most: the success, a missing thing (404), a refused body (422) and a wrong state (409).

Routes whose success needs something outside the API answer here with what they say without it,
and their success stays with the crate that ports them: an LLM (extraction, summary, suggestions,
proposals, agent rounds), a search engine run (fusion, thumbnails), a browser (capture, hand-off),
basemap files and an imagery source (map files and tiles).

Every value is made up. An exchange's name is unique and says what it shows.
"""

from __future__ import annotations

import base64
from typing import Any

MISSING = "01HZX0000000000000000000ZZ"  # a well-formed id that names nothing
NO_SHA = "f" * 64

# Two 32x24 PNGs, a light box on blue and on red (Pillow wrote them once; they are bytes now).
PNG_BLUE = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAACAAAAAYCAIAAAAUMWhjAAAAQElEQVR4nGPUiFrAQEvARFPTRy0YFBaw4JK4NE2DoGa9rBsE"
    "1Qz9IBq1YARYgDMfEJPGiQFDP4hGLRi1YAhYAACFtgXGxSVt1wAAAABJRU5ErkJggg=="
)
PNG_RED = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAACAAAAAYCAIAAAAUMWhjAAAAOUlEQVR4nGM8YSPHQEvARFPTRy0YFBaw4JIw2rKKoOZzPmEE"
    "1Qz9IBq1YARYwDhamo5aMGrBMLAAAHhPBXU+pTNfAAAAAElFTkSuQmCC"
)

WARSAW = {"type": "Point", "coordinates": [21.0122, 52.2297]}
BERLIN = {"type": "Point", "coordinates": [13.405, 52.52]}
SQUARE = {
    "type": "Polygon",
    "coordinates": [[[20.0, 52.0], [21.0, 52.0], [21.0, 53.0], [20.0, 53.0], [20.0, 52.0]]],
}
TERMINAL = ("succeeded", "partial", "failed", "cancelled")


def finished(r: Any) -> bool:
    return r.status == 200 and r.json()["status"] in TERMINAL


async def scenario(c: Any) -> None:
    await signed_out(c)
    await c.login("auth/login", expect=200)
    await c.get("auth/me", "/api/auth/me", expect=200)
    await framework_answers(c)
    case = await cases_and_notes(c)
    sha = await evidence(c, case)
    await jobs(c, case)
    await adapters(c, case)
    await graph(c, case, sha)
    await resolution(c)
    await search(c, case)
    await geoint(c, case, sha)
    await ai(c, case, sha)
    await fusion_map_liveview(c, case)
    await endings(c, case)


async def signed_out(c: Any) -> None:
    await c.get("health", "/api/health", expect=200)
    await c.get("auth/me-signed-out", "/api/auth/me", expect=401)
    await c.post("auth/logout-signed-out", "/api/auth/logout", expect=401)
    await c.get("cases/list-signed-out", "/api/cases", expect=401)
    await c.get(
        "auth/me-unknown-session", "/api/auth/me", headers={"cookie": "heimdall_session=made-up"}, expect=401
    )
    bad = {"username": "operator", "password": "not the password", "totp": "000000"}
    await c.post("auth/login-wrong-password", "/api/auth/login", bad, expect=401)
    await c.post("auth/login-short-code", "/api/auth/login", {**bad, "totp": "1"}, expect=422)
    await c.post("auth/login-no-body", "/api/auth/login", expect=422)
    await c.post(
        "auth/login-not-json", "/api/auth/login", text="{", content_type="application/json", expect=422
    )


async def framework_answers(c: Any) -> None:
    """What the application says outside any one route."""
    await c.get("framework/no-route", "/api/nothing/here", expect=404)
    await c.put("framework/wrong-method", "/api/cases", {"title": "x"}, expect=404)
    await c.post("framework/no-csrf", "/api/cases", {"title": "x"}, csrf=False, expect=403)
    await c.post(
        "framework/wrong-csrf",
        "/api/cases",
        {"title": "x"},
        csrf=False,
        headers={"x-csrf-token": "nope"},
        expect=403,
    )


async def cases_and_notes(c: Any) -> str:
    await c.get("cases/list-empty", "/api/cases", expect=200)
    r = await c.post(
        "cases/create",
        "/api/cases",
        {
            "title": "Harbour fire",
            "description": "Berth 7, night of the 3rd",
            "tags": ["Media", "media", " "],
        },
        expect=201,
    )
    case = r.json()["id"]
    await c.post("cases/create-empty-title", "/api/cases", {"title": ""}, expect=422)
    await c.post(
        "cases/create-wrong-types", "/api/cases", {"title": 7, "tags": "x", "llm_policy": "any"}, expect=422
    )
    await c.get("cases/get", f"/api/cases/{case}", expect=200)
    await c.get("cases/get-missing", f"/api/cases/{MISSING}", expect=404)
    await c.patch(
        "cases/update",
        f"/api/cases/{case}",
        {"title": "Grain terminal fire", "noisy_actions": True},
        expect=200,
    )
    await c.patch("cases/update-bad-policy", f"/api/cases/{case}", {"llm_policy": "default"}, expect=422)
    await c.patch("cases/update-missing", f"/api/cases/{MISSING}", {"title": "x"}, expect=404)
    r = await c.post(
        "cases/create-second", "/api/cases", {"title": "Archive me", "llm_policy": "local_only"}, expect=201
    )
    second = r.json()["id"]
    await c.patch("cases/archive", f"/api/cases/{second}", {"status": "archived"}, expect=200)
    await c.get("cases/list", "/api/cases", expect=200)
    await c.get("cases/list-archived", "/api/cases", query=[("status", "archived")], expect=200)
    await c.get("cases/list-bad-status", "/api/cases", query=[("status", "gone")], expect=422)
    await c.delete("cases/delete", f"/api/cases/{second}", expect=204)
    await c.delete("cases/delete-missing", f"/api/cases/{MISSING}", expect=404)

    r = await c.post(
        "notes/create",
        f"/api/cases/{case}/notes",
        {"body_md": "# Berth 7\nTug *Volna* left at dawn."},
        expect=201,
    )
    note = r.json()["id"]
    await c.post("notes/create-empty", f"/api/cases/{case}/notes", {"body_md": ""}, expect=422)
    await c.post("notes/create-missing-case", f"/api/cases/{MISSING}/notes", {"body_md": "x"}, expect=404)
    await c.patch(
        "notes/update",
        f"/api/notes/{note}",
        {"body_md": "# Berth 7 signage\nTug *Volna* left at dawn."},
        expect=200,
    )
    await c.patch("notes/update-missing", f"/api/notes/{MISSING}", {"body_md": "x"}, expect=404)
    r = await c.post(
        "notes/create-second", f"/api/cases/{case}/notes", {"body_md": "to be deleted"}, expect=201
    )
    await c.get("notes/list", f"/api/cases/{case}/notes", expect=200)
    await c.get("notes/list-missing-case", f"/api/cases/{MISSING}/notes", expect=404)
    await c.delete("notes/delete", f"/api/notes/{r.json()['id']}", expect=204)
    await c.delete("notes/delete-missing", f"/api/notes/{MISSING}", expect=404)
    return case


async def evidence(c: Any, case: str) -> str:
    base = f"/api/cases/{case}/evidence"
    await c.get("evidence/list-empty", base, expect=200)
    r = await c.upload("evidence/upload-image", base, "street.png", "image/png", PNG_BLUE, expect=201)
    sha = r.json()["sha256"]
    await c.upload("evidence/upload-same-again", base, "street-copy.png", "image/png", PNG_BLUE)
    await c.upload(
        "evidence/upload-text", base, "memo.txt", "text/plain", b"Tug Volna, berth 7.\n", expect=201
    )
    r = await c.upload("evidence/upload-second-image", base, "quay.png", "image/png", PNG_RED, expect=201)
    red = r.json()["sha256"]
    await c.upload(
        "evidence/upload-missing-case",
        f"/api/cases/{MISSING}/evidence",
        "a.txt",
        "text/plain",
        b"a",
        expect=404,
    )
    await c.post("evidence/upload-no-file", base, {"file": "x"}, expect=422)
    await c.get("evidence/list", base, expect=200)
    r = await c.get("evidence/list-page-1", base, query=[("limit", 2)], expect=200)
    await c.get(
        "evidence/list-page-2", base, query=[("limit", 2), ("cursor", r.json()["next_cursor"])], expect=200
    )
    await c.get("evidence/list-bad-cursor", base, query=[("cursor", "nope")], expect=400)
    await c.get("evidence/list-bad-limit", base, query=[("limit", 0)], expect=422)
    await c.get("evidence/get", f"/api/evidence/{sha}", expect=200)
    await c.get("evidence/get-in-case", f"/api/evidence/{sha}", query=[("case_id", case)], expect=200)
    await c.get("evidence/get-other-case", f"/api/evidence/{sha}", query=[("case_id", MISSING)], expect=404)
    await c.get("evidence/get-missing", f"/api/evidence/{NO_SHA}", expect=404)
    await c.get("evidence/content-image", f"/api/evidence/{sha}/content", expect=200)
    await c.get("evidence/content-missing", f"/api/evidence/{NO_SHA}/content", expect=404)
    await c.post("evidence/verify", f"/api/evidence/{sha}/verify", expect=200)
    await c.post("evidence/verify-missing", f"/api/evidence/{NO_SHA}/verify", expect=404)
    await c.get("evidence/near-duplicates", f"/api/cases/{case}/near-duplicates", expect=200)
    await c.get(
        "evidence/near-duplicates-wide",
        f"/api/cases/{case}/near-duplicates",
        query=[("max_distance", 16)],
        expect=200,
    )
    await c.get(
        "evidence/near-duplicates-too-wide",
        f"/api/cases/{case}/near-duplicates",
        query=[("max_distance", 17)],
        expect=422,
    )
    await c.get("evidence/near-duplicates-missing-case", f"/api/cases/{MISSING}/near-duplicates", expect=404)
    await c.delete("evidence/delete-no-reason", f"/api/evidence/{red}", query=[("case_id", case)], expect=422)
    await c.delete(
        "evidence/delete",
        f"/api/evidence/{red}",
        query=[("case_id", case), ("reason", "uploaded by mistake")],
        expect=204,
    )
    await c.delete(
        "evidence/delete-again",
        f"/api/evidence/{red}",
        query=[("case_id", case), ("reason", "uploaded by mistake")],
        expect=404,
    )
    await c.get("evidence/get-deleted", f"/api/evidence/{red}", expect=404)
    await c.delete("cases/delete-with-evidence", f"/api/cases/{case}")
    return sha


async def jobs(c: Any, case: str) -> None:
    base = f"/api/cases/{case}/jobs"
    await c.get("jobs/list-empty", base, expect=200)
    r = await c.post(
        "jobs/create",
        base,
        {"adapters": ["demo_echo"], "input": {"message": "hi", "steps": 2, "delay_s": 0}},
        expect=202,
    )
    job = r.json()["job_id"]
    r = await c.get("jobs/get-finished", f"/api/jobs/{job}", until=finished)
    run = r.json()["runs"][0]["id"]
    r = await c.get("jobs/events", f"/api/jobs/{job}/events", expect=200)
    ids = [e["id"] for e in r.events()]
    await c.get(
        "jobs/events-after-header",
        f"/api/jobs/{job}/events",
        headers={"last-event-id": str(int(ids[-2]))},
        expect=200,
    )
    await c.get("jobs/events-after-query", f"/api/jobs/{job}/events", query=[("after", ids[-1])], expect=200)
    await c.get("jobs/events-missing", f"/api/jobs/{MISSING}/events", expect=404)
    await c.get("jobs/events-bad-after", f"/api/jobs/{job}/events", query=[("after", "x")], expect=422)
    await c.get("jobs/results", f"/api/jobs/{job}/results", expect=200)
    await c.get(
        "jobs/results-by-kind", f"/api/jobs/{job}/results", query=[("kind", "EchoResult")], expect=200
    )
    await c.get(
        "jobs/results-other-kind", f"/api/jobs/{job}/results", query=[("kind", "Nothing")], expect=200
    )
    await c.get("jobs/results-missing", f"/api/jobs/{MISSING}/results", expect=200)
    await c.get("jobs/get-missing", f"/api/jobs/{MISSING}", expect=404)
    await c.post("jobs/cancel-finished", f"/api/jobs/{job}/cancel")
    await c.post("jobs/cancel-missing", f"/api/jobs/{MISSING}/cancel", expect=404)
    await c.post("jobs/resume-not-waiting", f"/api/runs/{run}/resume")
    await c.post("jobs/resume-missing", f"/api/runs/{MISSING}/resume", expect=404)

    r = await c.post(
        "jobs/create-each",
        base,
        {
            "adapters": ["demo_echo"],
            "input": {"steps": 1, "delay_s": 0},
            # One item: runs made in the same millisecond are listed in no fixed order (ids are random
            # within a millisecond), so two would not record the same way twice.
            "each": [{"message": "one"}],
            "recipe": "reverse_video_search",
        },
        expect=202,
    )
    await c.get("jobs/get-each-finished", f"/api/jobs/{r.json()['job_id']}", until=finished)

    r = await c.post(
        "jobs/create-failing",
        base,
        {
            "adapters": ["demo_echo"],
            "input": {"message": "no", "steps": 1, "delay_s": 0, "fail_with": "ParseError"},
        },
        expect=202,
    )
    await c.get("jobs/get-failed", f"/api/jobs/{r.json()['job_id']}", until=finished)
    await c.get("jobs/events-failed", f"/api/jobs/{r.json()['job_id']}/events", expect=200)

    # A run that waits for the operator, is resumed, then hangs until the job is cancelled.
    r = await c.post(
        "jobs/create-waiting",
        base,
        {
            "adapters": ["demo_echo"],
            "input": {"message": "wait", "steps": 1, "delay_s": 0, "ask_human": True, "hang": True},
        },
        expect=202,
    )
    waiting = r.json()["job_id"]
    r = await c.get(
        "jobs/get-waiting",
        f"/api/jobs/{waiting}",
        until=lambda r: r.json()["runs"][0]["status"] == "needs_human",
    )
    run = r.json()["runs"][0]["id"]
    await c.post("jobs/handoff-no-browser", f"/api/runs/{run}/handoff")
    await c.post("jobs/resume", f"/api/runs/{run}/resume", expect=202)
    await c.get(
        "jobs/get-resumed", f"/api/jobs/{waiting}", until=lambda r: r.json()["runs"][0]["status"] == "running"
    )
    await c.post("jobs/cancel", f"/api/jobs/{waiting}/cancel", expect=200)
    await c.get("jobs/get-cancelled", f"/api/jobs/{waiting}", until=finished)

    await c.post(
        "jobs/create-bad-input", base, {"adapters": ["demo_echo"], "input": {"steps": 99}}, expect=422
    )
    await c.post("jobs/create-unknown-adapter", base, {"adapters": ["nope"], "input": {}})
    await c.post("jobs/create-no-adapters", base, {"adapters": [], "input": {}}, expect=422)
    await c.post(
        "jobs/create-missing-case",
        f"/api/cases/{MISSING}/jobs",
        {"adapters": ["demo_echo"], "input": {"message": "x"}},
        expect=404,
    )
    await c.get("jobs/list", base, expect=200)
    r = await c.get("jobs/list-page-1", base, query=[("limit", 1)], expect=200)
    await c.get(
        "jobs/list-page-2", base, query=[("limit", 1), ("cursor", r.json()["next_cursor"])], expect=200
    )
    await c.get("jobs/list-bad-limit", base, query=[("limit", 201)], expect=422)
    await c.get("jobs/list-missing-case", f"/api/cases/{MISSING}/jobs", expect=200)


async def adapters(c: Any, case: str) -> None:
    await c.get("adapters/list", "/api/adapters", expect=200)
    await c.patch("adapters/turn-off", "/api/adapters/demo_echo", {"enabled": False}, expect=200)
    await c.post(
        "adapters/job-while-off",
        f"/api/cases/{case}/jobs",
        {"adapters": ["demo_echo"], "input": {"message": "x"}},
    )
    await c.patch(
        "adapters/turn-on-with-route",
        "/api/adapters/demo_echo",
        {"enabled": True, "egress_route": "direct"},
        expect=200,
    )
    await c.patch(
        "adapters/unknown-route", "/api/adapters/demo_echo", {"egress_route": "nowhere"}, expect=422
    )
    await c.patch("adapters/unknown-adapter", "/api/adapters/nope", {"enabled": True}, expect=404)
    await c.patch("adapters/wrong-type", "/api/adapters/demo_echo", {"enabled": "perhaps"}, expect=422)


async def graph(c: Any, case: str, sha: str) -> None:
    base = f"/api/cases/{case}/entities"
    await c.get("graph/entities-empty", base, expect=200)
    r = await c.post(
        "graph/create-domain",
        base,
        {"schema": "HdDomain", "properties": {"name": ["Example.com"], "registrar": ["Gandi"]}},
        expect=201,
    )
    domain = r.json()
    r = await c.post(
        "graph/create-ip",
        base,
        {"schema": "HdIpAddress", "properties": {"ipAddress": ["192.0.2.1"]}},
        expect=201,
    )
    ip = r.json()["id"]
    await c.post(
        "graph/create-link",
        base,
        {"schema": "HdResolvesTo", "properties": {"domain": [domain["id"]], "ipAddress": [ip]}},
        expect=201,
    )
    r = await c.post(
        "graph/create-image",
        base,
        {
            "schema": "Image",
            "properties": {
                "fileName": ["street.png"],
                "contentHash": [sha.upper()],
                "sourceUrl": ["https://example.com/street.png"],
            },
        },
        expect=201,
    )
    image = r.json()["id"]
    r = await c.post(
        "graph/create-person",
        base,
        {"schema": "Person", "properties": {"name": ["Jo Volna"], "nationality": ["pl"]}},
        expect=201,
    )
    person = r.json()["id"]
    await c.post(
        "graph/create-same-domain-again",
        base,
        {"schema": "HdDomain", "properties": {"name": ["example.COM"]}},
        expect=201,
    )
    await c.post(
        "graph/create-bad-value",
        base,
        {"schema": "HdDomain", "properties": {"name": ["not a domain!"]}},
        expect=422,
    )
    await c.post("graph/create-unknown-schema", base, {"schema": "Spaceship", "properties": {"name": ["x"]}})
    await c.post(
        "graph/create-unknown-property", base, {"schema": "Person", "properties": {"wingspan": ["3"]}}
    )
    await c.post(
        "graph/create-missing-case",
        f"/api/cases/{MISSING}/entities",
        {"schema": "Person", "properties": {"name": ["x"]}},
        expect=404,
    )
    await c.post(
        "graph/create-wrong-shape", base, {"schema": "Person", "properties": {"name": "x"}}, expect=422
    )

    await c.get("graph/entities", base, expect=200)
    await c.get(
        "graph/entities-by-schema", base, query=[("schema", "HdDomain"), ("schema", "Person")], expect=200
    )
    await c.get("graph/entities-by-text", base, query=[("q", "volna"), ("limit", 5)], expect=200)
    await c.get("graph/entities-bad-limit", base, query=[("limit", 1001)], expect=422)
    await c.get("graph/entities-missing-case", f"/api/cases/{MISSING}/entities", expect=404)
    await c.get("graph/entity", f"/api/entities/{domain['id']}", expect=200)
    await c.get("graph/entity-missing", f"/api/entities/{MISSING}", expect=404)

    registrar = next(st["id"] for st in domain["statements"] if st["prop"] == "registrar")
    await c.patch(
        "graph/entity-add-and-retract",
        f"/api/entities/{domain['id']}",
        {"add": {"registrar": ["Gandi SAS"]}, "retract": [registrar]},
        expect=200,
    )
    await c.patch("graph/entity-retract-again", f"/api/entities/{domain['id']}", {"retract": [registrar]})
    await c.patch("graph/entity-bad-value", f"/api/entities/{ip}", {"add": {"ipAddress": ["not an address"]}})
    await c.patch("graph/entity-update-missing", f"/api/entities/{MISSING}", {"add": {}}, expect=404)
    r = await c.post(
        "notes/create-on-entity",
        f"/api/cases/{case}/notes",
        {"body_md": "registrar changed in 2024", "entity_id": domain["id"]},
        expect=201,
    )
    await c.get(
        "notes/list-of-entity", f"/api/cases/{case}/notes", query=[("entity_id", domain["id"])], expect=200
    )
    await c.post(
        "notes/create-on-missing-entity", f"/api/cases/{case}/notes", {"body_md": "x", "entity_id": MISSING}
    )

    g = f"/api/cases/{case}/graph"
    await c.get("graph/whole-case", g, expect=200)
    await c.get("graph/neighbourhood", g, query=[("root", domain["id"]), ("depth", 2)], expect=200)
    await c.get("graph/neighbourhood-depth-0", g, query=[("root", domain["id"]), ("depth", 0)], expect=200)
    await c.get(
        "graph/by-schema-and-source",
        g,
        query=[("schema", "Person"), ("source", "operator"), ("limit", 10)],
        expect=200,
    )
    await c.get("graph/by-unused-source", g, query=[("source", "revimg_yandex")], expect=200)
    await c.get("graph/since-later", g, query=[("since", "2100-01-01T00:00:00Z")], expect=200)
    await c.get("graph/since-not-a-time", g, query=[("since", "yesterday")], expect=422)
    await c.get("graph/root-missing", g, query=[("root", MISSING)])
    await c.get("graph/depth-too-deep", g, query=[("root", domain["id"]), ("depth", 99)], expect=422)
    await c.get("graph/source-too-long", g, query=[("source", "x" * 81)], expect=422)
    await c.get("graph/missing-case", f"/api/cases/{MISSING}/graph", expect=404)
    await c.get("graph/facets", f"{g}/facets", expect=200)
    await c.get("graph/facets-missing-case", f"/api/cases/{MISSING}/graph/facets", expect=404)
    await c.get("graph/pivots-image", f"/api/entities/{image}/pivots", expect=200)
    await c.get("graph/pivots-domain", f"/api/entities/{domain['id']}/pivots", expect=200)
    await c.get("graph/pivots-person", f"/api/entities/{person}/pivots", expect=200)
    await c.get("graph/pivots-missing", f"/api/entities/{MISSING}/pivots", expect=404)


async def resolution(c: Any) -> None:
    r = await c.post("resolution/case", "/api/cases", {"title": "People"}, expect=201)
    case = r.json()["id"]
    base = f"/api/cases/{case}/entities"

    async def person(name: str, props: dict[str, list[str]]) -> dict[str, Any]:
        r = await c.post(f"resolution/{name}", base, {"schema": "Person", "properties": props}, expect=201)
        return r.json()

    jane = await person("create-jane", {"name": ["Jane Doe"], "birthDate": ["1980-02-03"]})
    twin = await person("create-twin", {"name": ["Jane Doe"], "birthDate": ["1980-02-03"], "alias": ["JD"]})
    by_mail = await person("create-by-mail", {"name": ["J"], "email": ["jd@example.com"]})
    await person("create-same-mail-auto-merges", {"name": ["Jay"], "email": ["JD@example.com"]})
    ann = await person("create-ann", {"name": ["Ann Lee"], "birthDate": ["1975-05-06"]})
    ann2 = await person("create-ann-twin", {"name": ["Ann Lee"], "birthDate": ["1975-05-06"]})

    s = f"/api/cases/{case}/merge-suggestions"
    r = await c.get("resolution/suggestions", s, expect=200)
    by_pair = {frozenset((x["entity_a"]["id"], x["entity_b"]["id"])): x["id"] for x in r.json()["items"]}
    jane_pair, ann_pair = (
        by_pair[frozenset((jane["id"], twin["id"]))],
        by_pair[frozenset((ann["id"], ann2["id"]))],
    )
    await c.get("resolution/suggestions-limit", s, query=[("limit", 1)], expect=200)
    await c.get("resolution/suggestions-missing-case", f"/api/cases/{MISSING}/merge-suggestions", expect=404)
    await c.post("resolution/suggestion-accept", f"{s}/{jane_pair}/accept", expect=204)
    await c.post("resolution/suggestion-reject-decided", f"{s}/{jane_pair}/reject", expect=409)
    await c.post("resolution/suggestion-reject", f"{s}/{ann_pair}/reject", expect=204)
    await c.post("resolution/suggestion-accept-missing", f"{s}/{MISSING}/accept", expect=404)
    await c.post("resolution/suggestion-reject-missing", f"{s}/{MISSING}/reject", expect=404)
    await c.get("resolution/suggestions-after", s, expect=200)
    await c.get("resolution/merged-entity", f"/api/entities/{twin['id']}", expect=200)

    r = await c.post(
        "resolution/create-company", base, {"schema": "Company", "properties": {"name": ["Acme"]}}, expect=201
    )
    await c.post(
        "resolution/merge-incompatible",
        "/api/entities/merge",
        {"keep": jane["id"], "merge": [r.json()["id"]]},
        expect=422,
    )
    r = await c.post(
        "resolution/merge", "/api/entities/merge", {"keep": jane["id"], "merge": [by_mail["id"]]}, expect=200
    )
    detail = r.json()
    await c.post(
        "resolution/merge-missing",
        "/api/entities/merge",
        {"keep": jane["id"], "merge": [MISSING]},
        expect=404,
    )
    await c.post(
        "resolution/merge-nothing", "/api/entities/merge", {"keep": jane["id"], "merge": []}, expect=422
    )
    r = await c.get("resolution/merges", f"/api/entities/{jane['id']}/merges", expect=200)
    merge = r.json()["items"][0]["id"]
    await c.get("resolution/merges-missing", f"/api/entities/{MISSING}/merges", expect=404)
    await c.post("resolution/undo", f"/api/merges/{merge}/undo", expect=200)
    await c.post("resolution/undo-again", f"/api/merges/{merge}/undo", expect=409)
    await c.post("resolution/undo-missing", f"/api/merges/{MISSING}/undo", expect=404)
    alias = next(st["id"] for st in detail["statements"] if st["prop"] == "alias")
    await c.post(
        "resolution/split", f"/api/entities/{jane['id']}/split", {"statement_ids": [alias]}, expect=201
    )
    await c.post(
        "resolution/split-again", f"/api/entities/{jane['id']}/split", {"statement_ids": [alias]}, expect=422
    )
    await c.post(
        "resolution/split-missing", f"/api/entities/{MISSING}/split", {"statement_ids": [alias]}, expect=404
    )
    await c.post(
        "resolution/split-nothing", f"/api/entities/{jane['id']}/split", {"statement_ids": []}, expect=422
    )
    await c.get("resolution/entity-after", f"/api/entities/{jane['id']}", expect=200)

    # The same mailbox in another case is a cross-case match.
    r = await c.post("resolution/other-case", "/api/cases", {"title": "Elsewhere"}, expect=201)
    other = r.json()["id"]
    r = await c.post(
        "resolution/create-in-other-case",
        f"/api/cases/{other}/entities",
        {"schema": "Person", "properties": {"name": ["Jay D"], "email": ["jd@example.com"]}},
        expect=201,
    )
    await c.get("resolution/cross-case", f"/api/cases/{case}/cross-case-matches", expect=200)
    await c.get("resolution/cross-case-none", f"/api/cases/{MISSING}/cross-case-matches", expect=404)
    await c.get(
        "resolution/cross-case-of-entity", f"/api/entities/{r.json()['id']}/cross-case-matches", expect=200
    )
    await c.get(
        "resolution/cross-case-of-missing-entity", f"/api/entities/{MISSING}/cross-case-matches", expect=404
    )


async def search(c: Any, case: str) -> None:
    await c.get("search/words", "/api/search", query=[("q", "volna")], expect=200)
    r = await c.get("search/page-1", "/api/search", query=[("q", "volna"), ("limit", 1)], expect=200)
    cursor = r.json()["next_cursor"]
    await c.get(
        "search/page-2", "/api/search", query=[("q", "volna"), ("limit", 1), ("cursor", cursor)], expect=200
    )
    await c.get(
        "search/cursor-of-other-query", "/api/search", query=[("q", "tug"), ("cursor", cursor)], expect=400
    )
    await c.get(
        "search/kinds-in-case",
        "/api/search",
        query=[("q", "volna"), ("kind", "note"), ("kind", "entity"), ("case_id", case)],
        expect=200,
    )
    await c.get("search/phrase-and-minus", "/api/search", query=[("q", '"berth 7" -tug')], expect=200)
    await c.get("search/results", "/api/search", query=[("q", "hi"), ("kind", "result")], expect=200)
    await c.get("search/nothing", "/api/search", query=[("q", "zzzzqqqq")], expect=200)
    await c.get("search/empty-query", "/api/search", query=[("q", "")], expect=422)
    await c.get("search/no-query", "/api/search", expect=422)
    await c.get("search/unknown-kind", "/api/search", query=[("q", "x"), ("kind", "dream")], expect=422)


async def geoint(c: Any, case: str, sha: str) -> None:
    base = f"/api/cases/{case}/geoint/investigations"
    await c.get("geoint/list-empty", base, expect=200)
    r = await c.post(
        "geoint/open", base, {"subject_sha256": sha, "title": "Street photo", "mode": "step"}, expect=201
    )
    inv = r.json()["id"]
    await c.post("geoint/open-unknown-subject", base, {"subject_sha256": NO_SHA}, expect=422)
    await c.post("geoint/open-wrong-kind", base, {"subject_sha256": sha, "subject_kind": "video"}, expect=422)
    await c.post(
        "geoint/open-missing-case",
        f"/api/cases/{MISSING}/geoint/investigations",
        {"subject_sha256": sha},
        expect=404,
    )
    await c.post("geoint/open-no-subject", base, {"title": "x"}, expect=422)
    await c.get("geoint/list", base, expect=200)
    await c.get("geoint/list-by-subject", base, query=[("subject_sha256", NO_SHA)], expect=200)
    await c.get("geoint/list-missing-case", f"/api/cases/{MISSING}/geoint/investigations")
    one = f"/api/geoint/investigations/{inv}"
    await c.get("geoint/get", one, expect=200)
    await c.get("geoint/get-missing", f"/api/geoint/investigations/{MISSING}", expect=404)
    await c.get("geoint/space-unconstrained", f"{one}/space", expect=200)
    await c.get("geoint/space-missing", f"/api/geoint/investigations/{MISSING}/space", expect=404)

    clue = {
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
    r = await c.post("geoint/clue-add", f"{one}/clues", clue, expect=201)
    first_clue = r.json()["id"]
    await c.post("geoint/clue-unknown-type", f"{one}/clues", {**clue, "type": "vibes"}, expect=422)
    await c.post(
        "geoint/clue-bad-country",
        f"{one}/clues",
        {**clue, "constraints": [{"kind": "country_in", "value": ["Poland"]}]},
        expect=422,
    )
    await c.post("geoint/clue-bad-box", f"{one}/clues", {**clue, "bbox": [0.5, 0.5, 0.2, 0.9]}, expect=422)
    await c.post(
        "geoint/clue-missing-investigation", f"/api/geoint/investigations/{MISSING}/clues", clue, expect=404
    )
    r = await c.post(
        "geoint/clue-add-plain",
        f"{one}/clues",
        {
            "type": "driving_side",
            "summary": "cars keep right",
            "confidence": 0.9,
            "constraints": [{"kind": "driving_side", "value": "right"}],
        },
        expect=201,
    )
    second_clue = r.json()["id"]
    await c.post(
        "geoint/clue-reject-with-edits",
        f"/api/geoint/clues/{second_clue}/decide",
        {"status": "rejected", "summary": "misread"},
        expect=200,
    )
    await c.post(
        "geoint/clue-accept", f"/api/geoint/clues/{second_clue}/decide", {"status": "accepted"}, expect=200
    )
    await c.post(
        "geoint/clue-decide-bad-status",
        f"/api/geoint/clues/{second_clue}/decide",
        {"status": "maybe"},
        expect=422,
    )
    await c.post(
        "geoint/clue-decide-missing",
        f"/api/geoint/clues/{MISSING}/decide",
        {"status": "accepted"},
        expect=404,
    )

    r = await c.post(
        "geoint/candidate-add",
        f"{one}/candidates",
        {
            "geom": WARSAW,
            "radius_m": 500,
            "label": "Warsaw centre",
            "confidence": 0.6,
            "supports": [first_clue],
            "reasoning": "the street name",
        },
        expect=201,
    )
    warsaw = r.json()["id"]
    r = await c.post(
        "geoint/candidate-add-far",
        f"{one}/candidates",
        {"geom": BERLIN, "label": "Berlin", "confidence": 0.8},
        expect=201,
    )
    berlin = r.json()["id"]
    await c.post(
        "geoint/candidate-bad-geometry",
        f"{one}/candidates",
        {"geom": {"type": "Polygon", "coordinates": [[[20.0, 52.0], [21.0, 52.0], [21.0, 53.0]]]}},
        expect=422,
    )
    await c.post("geoint/candidate-no-geometry", f"{one}/candidates", {"label": "nowhere"}, expect=422)
    await c.post(
        "geoint/candidate-missing-investigation",
        f"/api/geoint/investigations/{MISSING}/candidates",
        {"geom": WARSAW},
        expect=404,
    )
    await c.post(
        "geoint/feedback", f"{one}/feedback", {"text": "right-hand traffic, ignore the islands"}, expect=201
    )
    await c.post("geoint/feedback-empty", f"{one}/feedback", {"text": ""}, expect=422)
    await c.post(
        "geoint/feedback-missing-investigation",
        f"/api/geoint/investigations/{MISSING}/feedback",
        {"text": "x"},
        expect=404,
    )
    await c.get("geoint/get-with-clues", one, query=[("max_steps", 3)], expect=200)
    await c.get("geoint/space", f"{one}/space", expect=200)
    await c.get("geoint/steps", f"{one}/steps", expect=200)
    await c.get("geoint/steps-after", f"{one}/steps", query=[("after_seq", 2), ("limit", 2)], expect=200)
    await c.get("geoint/steps-bad-limit", f"{one}/steps", query=[("limit", 0)], expect=422)
    await c.get("geoint/steps-missing", f"/api/geoint/investigations/{MISSING}/steps", expect=404)

    # The agent's controls, with no model configured and nothing running.
    await c.get("geoint/tools", f"{one}/tools", expect=200)
    await c.get("geoint/tools-missing", f"/api/geoint/investigations/{MISSING}/tools", expect=404)
    for action in (
        "run",
        "next",
        "pause",
        "resume",
        "cancel",
        "outside-tools/allow",
        "outside-tools/withdraw",
    ):
        name = action.replace("/", "-")
        await c.post(f"geoint/agent-{name}", f"{one}/{action}")
        await c.post(
            f"geoint/agent-{name}-missing", f"/api/geoint/investigations/{MISSING}/{action}", expect=404
        )
    await c.get("geoint/tools-after", f"{one}/tools", expect=200)

    await c.patch(
        "geoint/update",
        one,
        {
            "title": "Bridge photo",
            "mode": "autopilot",
            "budget": {"max_rounds": 3, "max_tool_calls": 10, "max_input_tokens": 100000},
        },
        expect=200,
    )
    await c.patch("geoint/update-bad-status", one, {"status": "running"}, expect=422)
    await c.patch(
        "geoint/update-missing", f"/api/geoint/investigations/{MISSING}", {"title": "x"}, expect=404
    )
    await c.post(
        "geoint/candidate-reject",
        f"/api/geoint/candidates/{berlin}/reject",
        {"reason": "left of the constraint"},
        expect=200,
    )
    await c.post("geoint/candidate-reject-again", f"/api/geoint/candidates/{berlin}/reject", {})
    r = await c.post(
        "geoint/candidate-confirm",
        f"/api/geoint/candidates/{warsaw}/confirm",
        {"accuracy_m": 250, "label": "Marszałkowska corner"},
        expect=200,
    )
    await c.post("geoint/candidate-confirm-again", f"/api/geoint/candidates/{warsaw}/confirm", {}, expect=409)
    await c.post(
        "geoint/candidate-confirm-missing", f"/api/geoint/candidates/{MISSING}/confirm", {}, expect=404
    )
    await c.post(
        "geoint/candidate-reject-missing", f"/api/geoint/candidates/{MISSING}/reject", {}, expect=404
    )
    await c.get("geoint/confirmed-entity", f"/api/entities/{r.json()['entity_id']}", expect=200)
    await c.get("geoint/get-confirmed", one, expect=200)
    await c.patch("geoint/close", one, {"status": "closed"}, expect=200)
    await c.post("geoint/feedback-when-closed", f"{one}/feedback", {"text": "x"})
    await c.post("geoint/agent-run-when-closed", f"{one}/run")
    await c.patch("geoint/reopen", one, {"status": "open"}, expect=200)
    await c.get("geoint/list-after", base, query=[("subject_sha256", sha)], expect=200)


async def ai(c: Any, case: str, sha: str) -> None:
    await c.get("ai/status", "/api/ai/status", expect=200)
    key = "made-up-key-for-the-contract-Q7rT"  # the route takes any 20 to 500 characters without spaces
    await c.put("ai/key-too-short", "/api/ai/anthropic-key", {"api_key": "too short"}, expect=422)
    await c.put("ai/key-set", "/api/ai/anthropic-key", {"api_key": f"  {key}\n"}, expect=200)
    await c.get("ai/status-with-key", "/api/ai/status", expect=200)
    await c.delete("ai/key-clear", "/api/ai/anthropic-key", expect=204)
    await c.delete("ai/key-clear-again", "/api/ai/anthropic-key", expect=204)
    await c.get("ai/status-after", "/api/ai/status", expect=200)

    await c.get("ai/usage", "/api/ai/usage", expect=200)
    await c.put(
        "ai/limits-set", "/api/ai/spend-limits", {"case_tokens": 150000, "day_tokens": 1000000}, expect=200
    )
    await c.put("ai/limits-dollars-without-price", "/api/ai/spend-limits", {"day_usd": 5})
    await c.put(
        "ai/limits-dollars-with-price",
        "/api/ai/spend-limits",
        {"day_usd": 5, "case_usd": 0.5, "prices": {"claude-opus-5-5": {"input": 0.00001, "output": 0.00005}}},
    )
    await c.put("ai/limits-negative", "/api/ai/spend-limits", {"case_tokens": -1}, expect=422)
    await c.get("ai/usage-with-limits", "/api/ai/usage", expect=200)
    await c.get("ai/case-usage", f"/api/cases/{case}/ai/usage", expect=200)
    await c.get("ai/case-usage-missing", f"/api/cases/{MISSING}/ai/usage", expect=404)
    await c.delete("ai/limits-clear", "/api/ai/spend-limits", expect=204)
    await c.get("ai/usage-after", "/api/ai/usage", expect=200)

    a = f"/api/cases/{case}/ai"
    await c.get("ai/proposals-empty", f"{a}/proposals", expect=200)
    await c.get("ai/proposals-bad-limit", f"{a}/proposals", query=[("limit", 0)], expect=422)
    await c.get("ai/proposals-missing-case", f"/api/cases/{MISSING}/ai/proposals", expect=404)
    await c.post("ai/proposal-accept-missing", f"/api/ai/proposals/{MISSING}/accept", {})
    await c.post("ai/proposal-reject-missing", f"/api/ai/proposals/{MISSING}/reject")
    await c.get("ai/summary-none", f"{a}/summary", expect=200)
    await c.get("ai/summary-missing-case", f"/api/cases/{MISSING}/ai/summary", expect=404)
    await c.get("ai/suggestions-none", f"{a}/suggestions", expect=200)
    await c.get("ai/suggestions-missing-case", f"/api/cases/{MISSING}/ai/suggestions", expect=404)
    await c.post(
        "ai/extract-two-sources", f"{a}/extract", {"evidence_sha256": sha, "note_id": MISSING}, expect=422
    )
    await c.post("ai/extract-no-source", f"{a}/extract", {}, expect=422)
    await c.post("ai/extract-missing-note", f"{a}/extract", {"note_id": MISSING}, expect=404)
    await c.post("ai/extract-missing-evidence", f"{a}/extract", {"evidence_sha256": NO_SHA}, expect=404)
    await c.post(
        "ai/extract-missing-case", f"/api/cases/{MISSING}/ai/extract", {"note_id": MISSING}, expect=404
    )
    await c.post("ai/summary-missing-case-start", f"/api/cases/{MISSING}/ai/summary", {}, expect=404)
    await c.post("ai/suggestions-missing-case-start", f"/api/cases/{MISSING}/ai/suggestions", {}, expect=404)
    # With the case's policy at `disabled`, AI work is refused before any job exists.
    await c.patch("ai/case-policy-disabled", f"/api/cases/{case}", {"llm_policy": "disabled"}, expect=200)
    await c.post("ai/summary-when-disabled", f"{a}/summary", {}, expect=409)
    await c.post("ai/suggestions-when-disabled", f"{a}/suggestions", expect=409)
    await c.post("ai/extract-when-disabled", f"{a}/extract", {"evidence_sha256": sha}, expect=409)
    await c.patch("ai/case-policy-hosted", f"/api/cases/{case}", {"llm_policy": "hosted"}, expect=200)
    # With no model configured the jobs are accepted and fail on their own.
    r = await c.post("ai/summary-start", f"{a}/summary", {})
    await c.get("ai/summary-job", f"/api/jobs/{r.json()['job_id']}", until=finished)
    r = await c.post("ai/suggestions-start", f"{a}/suggestions")
    await c.get("ai/suggestions-job", f"/api/jobs/{r.json()['job_id']}", until=finished)
    r = await c.post("ai/extract-start", f"{a}/extract", {"evidence_sha256": sha})
    await c.get("ai/extract-job", f"/api/jobs/{r.json()['job_id']}", until=finished)
    await c.get("ai/summary-after", f"{a}/summary", expect=200)
    await c.get("ai/suggestions-after", f"{a}/suggestions", expect=200)


async def fusion_map_liveview(c: Any, case: str) -> None:
    r = await c.get("fusion/a-job", f"/api/cases/{case}/jobs", query=[("limit", 1)], expect=200)
    job = r.json()["items"][0]["id"]
    await c.get("fusion/of-a-job-without-engines", f"/api/fusion/{job}")
    await c.get("fusion/missing-job", f"/api/fusion/{MISSING}", expect=404)
    await c.post("fusion/add-unknown-group", f"/api/fusion/{job}/graph", {"key": "nope"})
    await c.post("fusion/add-missing-job", f"/api/fusion/{MISSING}/graph", {"key": "nope"}, expect=404)
    await c.post("fusion/add-no-key", f"/api/fusion/{job}/graph", {}, expect=422)
    await c.get(
        "fusion/thumb-unknown",
        "/api/thumbs",
        query=[("case_id", case), ("url", "https://example.com/t.jpg")],
        expect=404,
    )
    await c.get("fusion/thumb-no-url", "/api/thumbs", query=[("case_id", case)], expect=422)

    await c.post("captures/internal-address", f"/api/cases/{case}/captures", {"url": "http://redis:6379/"})
    await c.post("captures/not-a-url", f"/api/cases/{case}/captures", {"url": "not a url"}, expect=422)
    await c.post(
        "captures/missing-case",
        f"/api/cases/{MISSING}/captures",
        {"url": "https://example.org/a"},
        expect=404,
    )

    await c.get("map/config", "/api/map/config", expect=200)
    await c.get("map/basemap-not-fetched", "/api/map/basemap.pmtiles", expect=404)
    await c.get("map/glyphs-missing", "/api/map/fonts/Noto%20Sans%20Regular/0-255.pbf", expect=404)
    await c.get("map/glyphs-bad-range", "/api/map/fonts/Noto%20Sans%20Regular/..%2Fx.pbf")
    await c.get("map/sprite-missing", "/api/map/sprites/light.json", expect=404)
    await c.get("map/tile-unknown-source", "/api/map/tiles/nowhere/1/0/0", expect=404)
    await c.get("map/tile-not-numbers", "/api/map/tiles/nowhere/a/b/c", expect=422)
    await c.post("liveview/handoff-missing-run", f"/api/runs/{MISSING}/handoff", expect=404)


async def endings(c: Any, case: str) -> None:
    await c.get("adapters/list-after-runs", "/api/adapters", expect=200)
    await c.get("cases/get-at-the-end", f"/api/cases/{case}", expect=200)
    await c.post("auth/logout", "/api/auth/logout", expect=204)
    await c.get("auth/me-after-logout", "/api/auth/me", expect=401)
    await c.login("auth/login-again", expect=200)
    await c.post("auth/logout-again", "/api/auth/logout", expect=204)
