# SPDX-License-Identifier: GPL-3.0-or-later
# This file imports holehe (GPL-3.0) and is under holehe's licence, not Heimdall's. Heimdall only
# starts it as a separate program.
"""Which services an email address is registered on, by holehe's site checks, as JSON lines.

heimdall-holehe [--loud] [--control ADDRESS] [--skip SITE,...] [--timeout 10] [--concurrency 20] ADDRESS
heimdall-holehe --version

holehe's own command isn't used: it asks PyPI for a newer release on every start and installs it with
pip, prints colours instead of data, and calls every failed check a rate limit.

Prints `{"type": "info", "holehe", "sites"}`, one `{"type": "site", ...}` per site as it finishes, then
`{"type": "end", "requests", "answered"}` (answers over HTTPS). A site's `status`:

- `registered`: it knows the address. `control` says what it answers for the `--control` address, which
  nobody should have: `not_registered`, or `unanswered`.
- `unreliable`: it says it knows the control address too, so its answer means nothing.
- `not_registered`: it says it doesn't. Some checks also end here when the site has changed.
- `unanswered`: it refused, limited or broke the check. `error` names the exception, if one got out.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import warnings
from collections.abc import Awaitable, Callable
from importlib.metadata import version
from typing import Any

import httpx
import trio
from holehe.core import get_functions, import_submodules

Check = Callable[[str, httpx.AsyncClient, list[dict[str, Any]]], Awaitable[Any]]

# Checks that the address's owner or the service can notice: password recovery, a complete or started
# sign-up, a sign-in with a wrong password. Only with --loud.
LOUD = frozenset(
    {
        "adobe",  # recovery
        "odnoklassniki",  # recovery
        "samsung",  # recovery, up to the reset request
        "aboutme",  # sign-up
        "discord",  # sign-up with a name and password; only its captcha stops it
        "pipedrive",  # sign-up
        "nutshell",  # sign-in
        "parler",  # sign-in
        "vivino",  # sign-in
    }
)
# mail_ru sends the literal text "{email}" to the recovery form (a missing f-string in 1.61).
BROKEN = frozenset({"mail_ru"})
# The characters holehe's checks can carry: they paste the address into JSON and URLs unescaped.
ADDRESS = re.compile(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z0-9-]{2,}")
SITE_LIMIT_S = 60


class Client(httpx.AsyncClient):
    """Counts what was sent and what was answered: holehe hides connection failures."""

    def __init__(self, tally: dict[str, int], **options: Any) -> None:
        super().__init__(**options)
        self.tally = tally
        self.statuses: list[int | None] = []  # None: no answer

    async def send(self, request: httpx.Request, **options: Any) -> httpx.Response:
        self.tally["requests"] += 1
        self.statuses.append(None)
        response = await super().send(request, **options)
        if request.url.scheme == "https":  # over plain HTTP a proxy that is down for us answers itself
            self.tally["answered"] += 1
        self.statuses[-1] = response.status_code
        return response


def checks(loud: bool, skip: frozenset[str] = frozenset()) -> dict[str, Check]:
    """holehe's checks by site name, without the broken ones and, unless asked for, the loud ones."""
    left_out = BROKEN | skip | (frozenset() if loud else LOUD)
    found = {f.__name__: f for f in get_functions(import_submodules("holehe.modules"))}
    return {name: found[name] for name in sorted(found) if name not in left_out}


def refused(statuses: list[int | None]) -> bool:
    """The last request got no answer, or a refusal."""
    status = statuses[-1] if statuses else None
    return status is None or status in (403, 407, 429) or status >= 500


def text(value: object) -> str | None:
    return value.strip() or None if isinstance(value, str) else None


async def ask(check: Check, address: str, client: Client) -> dict[str, Any]:
    """One site's answer about one address."""
    out: list[dict[str, Any]] = []
    error = None
    client.statuses = []
    with trio.move_on_after(SITE_LIMIT_S) as limit:
        try:
            await check(address, client, out)
        except Exception as e:  # any change of a site's page breaks its check in its own way
            error = type(e).__name__  # the text may name the proxy
    if limit.cancelled_caught:
        error = "TooSlow"
    said = out[0] if out and error is None else {}
    if not said or said.get("rateLimit") or not isinstance(said.get("exists"), bool):
        status = "unanswered"
    else:
        status = "registered" if said["exists"] else "not_registered"
    # Many checks read "no" from any page that doesn't say "yes", a refusal included, or from none.
    if status == "not_registered" and refused(client.statuses):
        status = "unanswered"
    others = said.get("others")
    others = others if isinstance(others, dict) else {}
    return {
        "domain": text(said.get("domain")),
        "method": text(said.get("method")),
        "status": status,
        "recovery_email": text(said.get("emailrecovery")),
        "recovery_phone": text(said.get("phoneNumber")),
        "name": text(others.get("FullName")),
        "created_at": text(others.get("Date, time of the creation")),
        "http": client.statuses,
        "error": error,
    }


async def look_up(
    sites: dict[str, Check],
    address: str,
    control: str | None,
    *,
    concurrency: int,
    emit: Callable[[dict[str, Any]], None],
    options: dict[str, Any],
) -> dict[str, int]:
    tally = {"requests": 0, "answered": 0}
    room = trio.CapacityLimiter(concurrency)

    async def one(name: str, check: Check) -> None:
        async with room:
            # A client per question: a site's cookies from the first would colour the second.
            async with Client(tally, **options) as client:
                answer = await ask(check, address, client)
            if answer["status"] == "registered" and control:
                async with Client(tally, **options) as client:
                    second = (await ask(check, control, client))["status"]
                if second == "registered":
                    answer["status"] = "unreliable"
                answer["control"] = second
            emit({"type": "site", "site": name, **answer})

    async with trio.open_nursery() as nursery:
        for name, check in sites.items():
            nursery.start_soon(one, name, check)
    return tally


def address(value: str) -> str:
    if not ADDRESS.fullmatch(value):
        raise argparse.ArgumentTypeError("not an address holehe can check")
    return value


def positive(value: str) -> int:
    if not value.isdecimal() or int(value) < 1:
        raise argparse.ArgumentTypeError("must be a positive whole number")
    return int(value)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="heimdall-holehe", allow_abbrev=False)
    parser.add_argument("--version", action="version", version=f"holehe {version('holehe')}")
    parser.add_argument("--loud", action="store_true", help="also run the checks that can be noticed")
    parser.add_argument("--control", type=address, help="an address nobody has, to test each hit with")
    parser.add_argument("--skip", default="", help="sites to leave out, by holehe's names")
    parser.add_argument("--timeout", type=positive, default=10, help="seconds per request")
    parser.add_argument("--concurrency", type=positive, default=20, help="sites checked at once")
    parser.add_argument("address", type=address)
    args = parser.parse_args(argv)
    warnings.simplefilter("ignore")  # holehe's use of httpx is dated

    def emit(line: dict[str, Any]) -> None:
        sys.stdout.write(json.dumps(line) + "\n")
        sys.stdout.flush()

    sites = checks(args.loud, frozenset(args.skip.split(",")))
    emit({"type": "info", "holehe": version("holehe"), "sites": len(sites)})
    # The proxy comes from the environment, as httpx reads it.
    options = {"timeout": args.timeout, "verify": httpx.create_ssl_context()}

    async def run() -> dict[str, int]:
        return await look_up(
            sites, args.address, args.control, concurrency=args.concurrency, emit=emit, options=options
        )

    emit({"type": "end", **trio.run(run)})
    return 0


if __name__ == "__main__":
    sys.exit(main())
