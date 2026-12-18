"""Parity fixtures for the `heimdall-egress` crate (ADR-0043), written by the Python reference code.

The Rust tests in `crates/heimdall-egress/tests/parity.rs` read what this writes and must agree
with it. Run it from the repository root whenever the Python reference or the case list changes:

    PYTHONPATH=backend uv run --no-project --python 3.13 --with pydantic==2.13.5 \
        --with pydantic-settings==2.15.0 --with "httpx[socks]" --with "httpx2[socks]" --with "redis<6" \
        python scripts/rust_parity/egress_fixtures.py

Nothing here opens a connection: the route check is run with `asyncio.open_connection` replaced by
a recorder, so the fixture holds the host and port Python would have connected to. Every host,
proxy and credential is made up, and a rerun writes the same file.

IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) are left out of the URL cases, because the answer
depends on the Python patch release: 3.12.13 and later and 3.13 answer for the embedded address,
older 3.12 releases refused all of them. The crate follows the newer answer (tests/egress.rs).
"""

from __future__ import annotations

import asyncio
import json
import os
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from heimdall.core import egress, ratelimit
from heimdall.core.config import BrowserSettings, Settings
from heimdall.core.errors import AdapterError

OUT = Path(__file__).resolve().parents[2] / "crates" / "heimdall-egress" / "tests" / "fixtures"


def outcome(call: Any) -> dict[str, Any]:
    """What a call did: its value, its typed error, or the ValueError Python lets through."""
    try:
        return {"ok": call()}
    except AdapterError as exc:
        return {"error": {"class": type(exc).__name__, "message": str(exc)}}
    except ValueError:
        return {"value_error": True}


@contextmanager
def environ(values: dict[str, str]):
    with mock.patch.dict(os.environ, values, clear=True):
        yield


def route(spec: dict[str, Any]) -> egress.ResolvedRoute:
    return egress.ResolvedRoute(
        label=spec["label"], proxy=spec.get("proxy"), locale=spec.get("locale"), timezone=spec.get("timezone")
    )


# ---- route_for ----

ROUTE_ENVS: list[dict[str, Any]] = [
    {"env": {}, "names": ["direct", "vpn", "", "it's", 'say "hi"', "tab\there"]},
    {
        "env": {
            "HEIMDALL_EGRESS__ROUTES": json.dumps(
                {
                    "direct": {},
                    "tor": {"proxy": "socks5h://tor:9050"},
                    "vpn": {"proxy": "http://gluetun:8888", "locale": "de-DE", "timezone": "Europe/Berlin"},
                }
            )
        },
        "names": ["direct", "tor", "vpn", "VPN", "onion"],
    },
]


def route_for_cases() -> list[dict[str, Any]]:
    out = []
    for case in ROUTE_ENVS:
        with environ(case["env"]):
            settings = Settings()
        results = {}
        for name in case["names"]:

            def call(name: str = name) -> dict[str, Any]:
                r = egress.route_for(settings, name)
                return {"label": r.label, "proxy": r.proxy, "locale": r.locale, "timezone": r.timezone}

            results[name] = outcome(call)
        out.append({"env": case["env"], "results": results})
    return out


# ---- ensure_route_up: where it would connect ----

PROXIES = [
    None,
    "socks5h://tor:9050",
    "socks5://127.0.0.1:9",
    "http://gluetun:8888",
    "http://user:pw@gluetun:8888",
    "http://user:p%40ss@gluetun:8888/",
    "http://us@er:pw@gluetun:8888",
    "HTTP://GlueTun:8888",
    "https://proxy.example:443/path?x=1#frag",
    "http://[::1]:8080",
    "http://[FE80::1%Eth0]:8080",
    "http://user@[2001:db8::1]:3128",
    "http://hostonly",
    "http://host:",
    "http://host:0",
    "http://host:00",
    "http://host:080",
    "http://host:65535",
    "http://host:65536",
    "http://host:99999999999999999999",
    "http://host:80a",
    "http://host:-1",
    "http://host: 80",
    "http://host:٨٠",
    "http://:8080",
    "http://@:8080",
    "host:8080",
    "tor:9050",
    "//host:8080",
    "socks5h:tor:9050",
    "",
    "   http://host:8080",
    "http://ho\tst:80\n80",
    "http://[::1:8080",
    "http://::1]:8080",
    "http://[::1]8080",
    "http://x[::1]:8080",
    "http://[1.2.3.4]:8080",
    "http://[v1.fe80]:8080",
    "http://[vz.x]:8080",
    "http://[V1F.Future]:8080",
    "http://[not-an-ip]:8080",
    "http://[::1%]:8080",
    "http://[u]ser@host:8080",
    "1http://host:8080",
    "ht+tp-x.1://host:8080",
    "ht_tp://host:8080",
    "http://host:8080@other:9090",
    "http://a:b:c@host:8080",
    "ftp://host:21",
]


def route_up_cases() -> list[dict[str, Any]]:
    out = []
    for proxy in PROXIES:
        seen: list[Any] = []

        class Writer:
            def close(self) -> None:
                pass

            async def wait_closed(self) -> None:
                pass

        async def open_connection(host: str, port: int) -> tuple[None, Writer]:
            seen.append({"host": host, "port": port})
            return None, Writer()

        def call(proxy: str | None = proxy) -> Any:
            with mock.patch.object(asyncio, "open_connection", open_connection):
                asyncio.run(egress.ensure_route_up(egress.ResolvedRoute("vpn", proxy)))
            return seen[0] if seen else None

        out.append({"proxy": proxy, "connects_to": outcome(call)})
    return out


# ---- check_public_url ----

URLS = [
    "https://example.com/",
    "https://Example.COM./path",
    "https://sub.example.co.uk:8443/x?y=1",
    "http://redis:6379/",
    "http://postgres/",
    "http://api",
    "http://localhost/",
    "http://LOCALHOST./",
    "http://foo.localhost/",
    "http://printer.local/",
    "http://db.internal/",
    "http://db.internal./",
    "http://internal.example.com/",
    "http://local/",
    "http://example.localhost.com/",
    "http://it's/",
    'http://say"hi"/',
    "http://it's\"both\"/",
    "http://back\\slash/",
    "http://münchen/",
    "http://MÜNCHEN.example/",
    "http://8.8.8.8/",
    "http://8.8.8.8./",
    "http://1.1.1.1:53/",
    "http://127.0.0.1/",
    "http://127.0.0.1:8000/",
    "http://10.0.0.5/",
    "http://172.16.0.1/",
    "http://172.15.255.255/",
    "http://172.32.0.1/",
    "http://192.168.1.1/",
    "http://169.254.169.254/latest/meta-data/",
    "http://100.64.0.1/",
    "http://100.63.255.255/",
    "http://100.128.0.0/",
    "http://0.0.0.0/",
    "http://0.1.2.3/",
    "http://192.0.0.1/",
    "http://192.0.0.9/",
    "http://192.0.0.10/",
    "http://192.0.0.170/",
    "http://192.0.0.171/",
    "http://192.0.1.1/",
    "http://192.0.2.1/",
    "http://198.18.0.1/",
    "http://198.19.255.255/",
    "http://198.20.0.1/",
    "http://198.51.100.7/",
    "http://203.0.113.7/",
    "http://224.0.0.1/",
    "http://239.255.255.250/",
    "http://240.0.0.1/",
    "http://255.255.255.255/",
    "http://010.0.0.1/",
    "http://10.0.0.01/",
    "http://127.1/",
    "http://2130706433/",
    "http://0x7f.0.0.1/",
    "http://1.2.3.4.5/",
    "http://1.2.3/",
    "http://256.1.1.1/",
    "http://١.١.١.١/",
    "http://[::1]/",
    "http://[::]/",
    "http://[2606:4700:4700::1111]/",
    "http://[2606:4700:4700::1111]:443/",
    "http://[fe80::1]/",
    "http://[fe80::1%eth0]/",
    "http://[FE80::1%Eth0]/",
    "http://[fc00::1]/",
    "http://[fd12:3456::1]/",
    "http://[2001:db8::1]/",
    "http://[2001::1]/",
    "http://[2001:1::1]/",
    "http://[2001:1::2]/",
    "http://[2001:1::3]/",
    "http://[2001:3::1]/",
    "http://[2001:4:112::1]/",
    "http://[2001:20::1]/",
    "http://[2001:30::1]/",
    "http://[2001:40::1]/",
    "http://[2001:200::1]/",
    "http://[2002::1]/",
    "http://[3fff::1]/",
    "http://[3fff:1000::1]/",
    "http://[64:ff9b::1]/",
    "http://[64:ff9b:1::1]/",
    "http://[100::1]/",
    "http://[100:0:0:1::1]/",
    "http://[ff02::1]/",
    "http://[2a00:1450:4001:81b::200e]/",
    "http://[::1.2.3.4]/",
    "http://[1::2::3]/",
    "http://[::1%]/",
    "http://[v1.x]/",
    "http://[V1.x]/",
    "http://[::1/",
    "http://::1]/",
    "http://::1/",
    "http://user:pw@example.com/",
    "http://user:pw@redis/",
    "http://example.com@127.0.0.1/",
    "http://127.0.0.1@example.com/",
    "http://example.com:80:90/",
    "http://example.com:notaport/",
    "example.com/path",
    "//example.com/path",
    "//redis/path",
    "https:/example.com",
    "https:example.com",
    "",
    "   ",
    "https://",
    "https:///path",
    "https://./",
    "https://.../",
    "https://.example.com./",
    "  https://example.com/",
    "https://exa\tmple.com/",
    "https://exam\nple/",
    "file:///etc/passwd",
    "mailto:someone@example.com",
    "HTTPS://EXAMPLE.COM",
    "https://example.com\\@127.0.0.1/",
    "https://example.com#@127.0.0.1/",
    "https://example.com?@127.0.0.1/",
    "https://a.b%2ecom/",
    "https://exa mple.com/",
    "https://xn--mnchen-3ya.de/",
    "https://example.com./.internal",
    "https://foo.INTERNAL/",
    "https://internal/",
    "https://a.localhost./",
    "https://localhost.example/",
]


def public_url_cases() -> list[dict[str, Any]]:
    return [{"url": url, "result": outcome(lambda url=url: egress.check_public_url(url))} for url in URLS]


# ---- tool_env ----

TOOL_ENVS: list[dict[str, Any]] = [
    {"process_env": {}, "route": {"label": "direct"}, "home": "/scratch/run-1", "extra": None},
    {
        "process_env": {"PATH": "/opt/tools/bin:/usr/bin", "HEIMDALL_SECRETS_KEY": "made-up", "HOME": "/root"},
        "route": {"label": "direct"},
        "home": "/scratch/run-2",
        "extra": None,
    },
    {
        "process_env": {
            "PATH": "/usr/bin",
            "SSL_CERT_FILE": "/etc/ssl/certs/ca.pem",
            "SSL_CERT_DIR": "/etc/ssl/certs",
            "REQUESTS_CA_BUNDLE": "/etc/ssl/certs/bundle.pem",
            "HTTP_PROXY": "http://ambient:3128",
            "https_proxy": "http://ambient:3128",
        },
        "route": {"label": "vpn", "proxy": "http://user:pw@gluetun:8888"},
        "home": "/scratch/run-3",
        "extra": None,
    },
    {
        "process_env": {"PATH": "/usr/bin"},
        "route": {"label": "tor", "proxy": "socks5h://tor:9050"},
        "home": "/scratch/run-4",
        "extra": {"HOME": "/elsewhere", "ALL_PROXY": "socks5://other:1", "XDG_CACHE_HOME": "/scratch/run-4/.cache"},
    },
    {"process_env": {"PATH": ""}, "route": {"label": "direct"}, "home": "", "extra": {}},
]


def tool_env_cases() -> list[dict[str, Any]]:
    out = []
    for case in TOOL_ENVS:
        with environ(case["process_env"]):
            env = egress.tool_env(route(case["route"]), home=case["home"], extra=case["extra"])
        out.append({**case, "env": env})
    return out


# ---- browser_launch_options ----

BROWSERS: list[dict[str, Any]] = [
    {"route": {"label": "direct"}, "browser": {}},
    {"route": {"label": "direct"}, "browser": {"headless": True, "sandbox": False, "viewport_width": 800, "viewport_height": 600}},
    {"route": {"label": "direct", "locale": "", "timezone": ""}, "browser": {"locale": "fr-FR", "timezone": "Europe/Paris"}},
    {
        "route": {"label": "vpn", "proxy": "http://user:pw@gluetun:8888", "locale": "de-DE", "timezone": "Europe/Berlin"},
        "browser": {},
    },
    {"route": {"label": "tor", "proxy": "socks5h://tor:9050"}, "browser": {}},
    {"route": {"label": "s5", "proxy": "socks5://Proxy.Example:1080"}, "browser": {}},
    {"route": {"label": "tls", "proxy": "https://user@proxy.example:443/ignored"}, "browser": {}},
    {"route": {"label": "tls", "proxy": "https://user:@proxy.example:443"}, "browser": {}},
    {"route": {"label": "tls", "proxy": "https://:pw@proxy.example:443"}, "browser": {}},
    {"route": {"label": "enc", "proxy": "http://us%20er:p%40ss:word@proxy.example:8080"}, "browser": {}},
    {"route": {"label": "v6", "proxy": "http://[2001:db8::1]:3128"}, "browser": {}},
    {"route": {"label": "caps", "proxy": "HTTP://GlueTun:08888"}, "browser": {}},
    {"route": {"label": "x", "proxy": "socks5://u:p@host:1080"}, "browser": {}},
    {"route": {"label": "x", "proxy": "socks5h://u@host:1080"}, "browser": {}},
    {"route": {"label": "x", "proxy": "socks5://:p@host:1080"}, "browser": {}},
    {"route": {"label": "x", "proxy": "ftp://host:21"}, "browser": {}},
    {"route": {"label": "x", "proxy": "socks4://host:1080"}, "browser": {}},
    {"route": {"label": "x", "proxy": "http://hostonly"}, "browser": {}},
    {"route": {"label": "x", "proxy": "http://host:0"}, "browser": {}},
    {"route": {"label": "x", "proxy": "http://:8080"}, "browser": {}},
    {"route": {"label": "x", "proxy": "host:8080"}, "browser": {}},
    {"route": {"label": "x", "proxy": ""}, "browser": {}},
    {"route": {"label": "x", "proxy": "http://host:port"}, "browser": {}},
    {"route": {"label": "x", "proxy": "http://host:70000"}, "browser": {}},
    {"route": {"label": "x", "proxy": "http://[::1:8080"}, "browser": {}},
    {"route": {"label": "x", "proxy": "ftp://host:port"}, "browser": {}},
    {"route": {"label": "x", "proxy": "ftp://[::1:21"}, "browser": {}},
]


def browser_cases() -> list[dict[str, Any]]:
    out = []
    for case in BROWSERS:
        browser = BrowserSettings(**case["browser"])
        out.append(
            {
                **case,
                "options": outcome(lambda case=case, browser=browser: egress.browser_launch_options(route(case["route"]), browser)),
            }
        )
    return out


# ---- rate limits: what is sent to Redis ----

LIMITS = [
    {"rate": 2, "per_seconds": 1, "burst": 1},
    {"rate": 1, "per_seconds": 60, "burst": 1},
    {"rate": 10, "per_seconds": 60, "burst": 5},
    {"rate": 1, "per_seconds": 3, "burst": 2},
    {"rate": 100, "per_seconds": 86400, "burst": 10},
    {"rate": 1, "per_seconds": 15.4, "burst": 1},
    {"rate": 0.5, "per_seconds": 0.1, "burst": 3},
]


class RecordingRedis:
    """Stands in for Redis: keeps what the limiter's script is called with."""

    def __init__(self) -> None:
        self.calls: list[dict[str, Any]] = []

    def register_script(self, script: str) -> Any:
        async def run(keys: list[str], args: list[Any]) -> str:
            self.calls.append({"keys": keys, "args": args})
            return "0"

        return run


def limit_cases() -> list[dict[str, Any]]:
    out = []
    for spec in LIMITS:
        limit = ratelimit.RateLimit(**spec)
        redis = RecordingRedis()
        limiter = ratelimit.RateLimiter(redis, "src.example", limit)  # type: ignore[arg-type]
        asyncio.run(limiter.try_acquire())
        (call,) = redis.calls
        out.append(
            {
                **spec,
                "tokens_per_second": limit.tokens_per_second,
                "key": call["keys"][0],
                "capacity": call["args"][0],
                "ttl": call["args"][2],
            }
        )
    return out


def timeout_messages() -> dict[str, Any]:
    class Busy:
        def register_script(self, script: str) -> Any:
            async def run(keys: list[str], args: list[Any]) -> Any:
                return "5" if script == ratelimit._TAKE else 0  # pyright: ignore[reportPrivateUsage]

            return run

    def message(coro: Any) -> str:
        try:
            asyncio.run(coro)
        except AdapterError as exc:
            return f"{type(exc).__name__}: {exc}"
        raise AssertionError("expected a timeout")

    rate = ratelimit.RateLimiter(Busy(), "src.example", ratelimit.RateLimit(1, 60), max_wait_s=2.5)  # type: ignore[arg-type]
    slots = ratelimit.ConcurrencyLimiter(Busy(), "src.example", 1, lease_s=30.0)  # type: ignore[arg-type]
    return {
        "rate": {"max_wait_s": 2.5, "message": message(rate.acquire())},
        "concurrency": {"max_wait_s": 0.0, "message": message(slots.acquire("holder", poll_s=0.01, max_wait_s=0.0))},
    }


def main() -> None:
    fixture = {
        "default_user_agent": egress.DEFAULT_USER_AGENT,
        "browser_args": list(egress.BROWSER_ARGS),
        "route_for": route_for_cases(),
        "route_up": route_up_cases(),
        "public_url": public_url_cases(),
        "tool_env": tool_env_cases(),
        "browser": browser_cases(),
        "ratelimit": {
            "take_script": ratelimit._TAKE,  # pyright: ignore[reportPrivateUsage]
            "lease_script": ratelimit._LEASE,  # pyright: ignore[reportPrivateUsage]
            "limits": limit_cases(),
            "timeouts": timeout_messages(),
        },
    }
    OUT.mkdir(parents=True, exist_ok=True)
    path = OUT / "egress.json"
    path.write_text(json.dumps(fixture, indent=2, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {path.relative_to(OUT.parents[3])}")


if __name__ == "__main__":
    main()
