"""Parity fixtures for the `heimdall-auth` crate (ADR-0043), written by the Python reference code.

Files the crate reads:

- `crates/heimdall-auth/src/pydigit.rs`: every non-ASCII character `str.isdigit()` accepts on this
  Python (a TOTP code is checked with `isdigit()` before it is compared).
- `crates/heimdall-auth/tests/fixtures/argon2.json`: what argon2-cffi's `PasswordHasher` (the
  reference's `_hasher`) says of encoded hashes: hashes it made with fixed salts, hashes with other
  parameters, types and versions, hand-broken and randomly mutated hashes. For each: the outcome of
  `verify` (`ok`, `mismatch` for `VerifyMismatchError`, `invalid` for any other
  `VerificationError` or `InvalidHashError`) and, when it verified, `check_needs_rehash`.
- `totp.json`: pyotp codes for secrets and time steps, `_totp_counter` answers (with `error` where
  Python raises), provisioning URIs, and `_failure_key` for usernames, plus `str.lower()` of every
  code point it changes.
- `http.json`: the `Set-Cookie` headers Starlette writes for the login and logout routes, and the
  422 errors FastAPI gives for login bodies (hand-written and generated).

From the repository root, on the backend's Python (3.12):

    PYTHONPATH=backend uv run --project backend python scripts/rust_parity/auth_fixtures.py

`--check` writes nothing and fails when the committed files differ. Every value is made up and the
generated inputs come from a fixed seed, so a rerun writes the same files. For a review,
`--seed S --out DIR` writes the three fixture files for another seed into DIR, and
`AUTH_PARITY_DIR=DIR cargo test -p heimdall-auth --test parity` checks the crate against them. TOTP time steps are
computed with `TZ=UTC` (pyotp goes through local time; see the crate README).
"""

# Test inputs: look-alike characters on purpose, a seeded RNG.
# ruff: noqa: E501, RUF001, S311

from __future__ import annotations

import argparse
import json
import os
import random
import re
import sys
import time
from pathlib import Path
from typing import Any

os.environ["TZ"] = "UTC"
time.tzset()

import pyotp  # noqa: E402
from argon2 import PasswordHasher, Type  # noqa: E402
from argon2.exceptions import InvalidHashError, VerificationError, VerifyMismatchError  # noqa: E402
from argon2.low_level import hash_secret  # noqa: E402
from fastapi.exceptions import RequestValidationError  # noqa: E402
from pydantic import ValidationError  # noqa: E402
from starlette.responses import Response  # noqa: E402

from heimdall.api.routes.auth import LoginIn  # noqa: E402
from heimdall.auth import service  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
CRATE = ROOT / "crates" / "heimdall-auth"
FIXTURES = CRATE / "tests" / "fixtures"
SEED = 11

# --- Argon2 -------------------------------------------------------------------------------------


def outcome(hasher: PasswordHasher, hash_: str, password: str) -> dict[str, Any]:
    try:
        hasher.verify(hash_, password)
    except VerifyMismatchError:
        return {"verify": "mismatch"}
    except (VerificationError, InvalidHashError):
        return {"verify": "invalid"}
    return {"verify": "ok", "needs_rehash": hasher.check_needs_rehash(hash_)}


def cheap(password: str, salt: bytes, *, type_: Type = Type.ID, version: int = 19, hash_len: int = 16) -> str:
    return hash_secret(
        password.encode(),
        salt,
        time_cost=1,
        memory_cost=8,
        parallelism=1,
        hash_len=hash_len,
        type=type_,
        version=version,
    ).decode()


def argon2_cases(rng: random.Random) -> list[dict[str, Any]]:
    hasher = service._hasher
    cases: list[dict[str, Any]] = []

    def add(label: str, hash_: str, password: str) -> None:
        cases.append(
            {"label": label, "hash": hash_, "password": password, **outcome(hasher, hash_, password)}
        )

    # Made by the service's own hasher (Argon2id, t=3, m=65536, p=4), with fixed salts.
    passwords = [
        "correct horse battery staple",
        "",
        "Ünïcødé pässwörd ✓",
        "a" * 300,
        "tab\tnul\x00end",
        "😀🙈 emoji",
    ]
    for i, pw in enumerate(passwords):
        h = hasher.hash(pw, salt=bytes(range(i, i + 16)))
        add(f"service-{i}", h, pw)
        add(f"service-{i}-wrong", h, pw + "x")
    # Other parameters: verify, but need a rehash.
    salt = b"saltsaltsaltsalt"
    for label, ph in [
        ("t2", PasswordHasher(time_cost=2, memory_cost=1024, parallelism=1)),
        ("m-other", PasswordHasher(time_cost=3, memory_cost=2048, parallelism=4)),
        ("p1", PasswordHasher(time_cost=3, memory_cost=1024, parallelism=1)),
        ("hash16", PasswordHasher(time_cost=1, memory_cost=1024, parallelism=1, hash_len=16)),
        ("salt8", PasswordHasher(time_cost=1, memory_cost=1024, parallelism=1, salt_len=8)),
        ("argon2i", PasswordHasher(time_cost=1, memory_cost=1024, parallelism=1, type=Type.I)),
        ("argon2d", PasswordHasher(time_cost=1, memory_cost=1024, parallelism=1, type=Type.D)),
    ]:
        h = ph.hash("pw", salt=salt[: ph.salt_len] if ph.salt_len <= 16 else None)
        add(label, h, "pw")
        add(label + "-wrong", h, "pW")
    # The service's parameters with an odd salt or hash length (needs a rehash: lengths differ).
    for slen, hlen in [(17, 32), (16, 33), (15, 32), (16, 31), (18, 34), (19, 35)]:
        h = hash_secret(
            b"pw", bytes(slen), time_cost=3, memory_cost=65536, parallelism=4, hash_len=hlen, type=Type.ID
        ).decode()
        add(f"lengths-{slen}-{hlen}", h, "pw")
    # Version 1.0, with and without the v= field (libargon2 reads a missing one as 1.0).
    v10 = cheap("pw", b"saltsalt", version=16)
    add("v16", v10, "pw")
    add("v16-no-field", v10.replace("$v=16", ""), "pw")
    add("v19-no-field", cheap("pw", b"saltsalt").replace("$v=19", ""), "pw")
    add("v-other", cheap("pw", b"saltsalt").replace("$v=19", "$v=20"), "pw")
    base = cheap("pw", b"saltsalt")
    # Hand-broken hashes.
    broken = [
        "",
        "plain",
        "$argon2id",
        "$argon2id$",
        "$argon2x$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2ID$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        base + "$",
        base + "=",
        base + "\n",
        " " + base,
        base.replace("m=8", "m=08"),
        base.replace("t=1", "t=01"),
        base.replace("m=8,t=1,p=1", "t=1,m=8,p=1"),
        base.replace("m=8", "m=+8"),
        base.replace("m=8", "m=7"),
        base.replace("t=1", "t=0"),
        base.replace("p=1", "p=0"),
        base.replace("p=1", "p=2"),
        base.replace("m=8", "m=4294967296"),
        base.replace("$v=19", "$v=4294967296"),
        base.replace("$v=19", "$v=019"),
        base.replace("$v=19", "$v="),
        "$argon2id$v=19$m=8,t=1,p=1$c2FsdA$aGFzaGhhc2hoYXNoaGFzaA",  # salt of 4 bytes
        "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFz",  # hash of 3 bytes
        "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHQ=$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHR$aGFzaGhhc2hoYXNoaGFzaA",  # nonzero trailing bits
        "$argon2id$v=19$m=8,t=1,p=1$$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$",
        "$argon2id$v=19$m=8,t=1,p=1$c2Fs-HNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2id$v=19$m=8,t=1,p=1$c2Fs+HNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2id$v=19$m=8,t=1,p=1,x=2$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2id$v=19$m=8,t=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2i$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2d$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
        "$argon2$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
    ]
    for i, h in enumerate(broken):
        add(f"broken-{i}", h, "pw")
    # A hash made as another type, relabelled.
    add("relabel-i-as-id", cheap("pw", b"saltsalt", type_=Type.I).replace("$argon2i$", "$argon2id$"), "pw")
    add("relabel-id-as-d", cheap("pw", b"saltsalt").replace("$argon2id$", "$argon2d$"), "pw")
    # Random mutations of cheap hashes: one character changed, inserted or removed.
    alphabet = "$=,+/0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZmtpv"
    for i in range(400):
        t = rng.choice([Type.ID, Type.I, Type.D])
        h = cheap(
            "pw",
            bytes(rng.randrange(256) for _ in range(rng.choice([8, 9, 10, 16]))),
            type_=t,
            hash_len=rng.choice([4, 5, 16, 32]),
        )
        pos = rng.randrange(len(h) + 1)
        op = rng.randrange(3)
        if op == 0 and pos < len(h):
            h = h[:pos] + rng.choice(alphabet) + h[pos + 1 :]
        elif op == 1:
            h = h[:pos] + rng.choice(alphabet) + h[pos:]
        elif pos < len(h):
            h = h[:pos] + h[pos + 1 :]
        # Keep the cost small: a mutation must not ask for much memory or many passes.
        try:
            params = h.split("$")
            kv = dict(p.split("=") for p in ",".join(params[2:4]).split(",") if "=" in p)
            if (
                int(kv.get("m", "0") or 0) > 4096
                or int(kv.get("t", "0") or 0) > 8
                or int(kv.get("p", "0") or 0) > 64
            ):
                continue
        except ValueError:
            pass
        add(f"mutated-{i}", h, "pw")
    return cases


# --- TOTP ---------------------------------------------------------------------------------------


def try_(fn: Any) -> Any:
    try:
        return fn()
    except Exception as exc:
        return {"error": type(exc).__name__}


def totp_cases(rng: random.Random) -> dict[str, Any]:
    b32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"
    secrets_ = ["".join(rng.choice(b32) for _ in range(32)) for _ in range(20)]
    secrets_ += [
        "JBSWY3DPEHPK3PXP",
        "jbswy3dpehpk3pxp",
        "JBSWY3DPEHPK3PX",  # 15 characters: 1 padding character added
        "JBSWY3DPEHPK3P",  # 14: 2 added, not a valid padding count
        "JBSWY3DPEHPK3",  # 13: 3
        "JBSWY3DPEHPK",  # 12: 4
        "JBSWY3DPEH",  # 10: 6
        "JBSWY3DPE",  # 9: 7, invalid
        "JBSWY3DP",
        "A",
        "",
        "========",
        "JBSWY3DPEHPK3PX=",
        "JBSWY3DPEHPK3P==",
        "JBSWY3DP========",
        "JBSWY3D1EHPK3PXP",
        "JBSWY3D EHPK3PXP",
        "JBSWY3DPÉHPK3PXP",
        "JBSWY3DPEHPK3PXQ",  # nonzero trailing bits are fine in Python
        "JB=WY3DPEHPK3PXP",
    ]
    counters = [0, 1, 29, 30, 59_000_000, 59_000_001, 2**31, 2**40 + 7, 65_000_000] + [
        rng.randrange(2**34) for _ in range(10)
    ]
    codes = []
    for s in secrets_:
        for c in counters:
            codes.append({"secret": s, "counter": c, "code": try_(lambda s=s, c=c: pyotp.TOTP(s).at(c * 30))})

    # _totp_counter: matches within one step either way, used steps refused, odd codes.
    checks = []
    for s in [*secrets_[:6], "JBSWY3DPEHPK3PXP", "JBSWY3DPE", "JBSWY3DPÉHPK3PXP"]:
        now = 1_766_083_210.5 + rng.randrange(10**6)
        cur = int(now // 30)
        right = try_(lambda s=s, cur=cur: pyotp.TOTP(s).at(cur * 30))
        prev = try_(lambda s=s, cur=cur: pyotp.TOTP(s).at((cur - 1) * 30))
        nxt = try_(lambda s=s, cur=cur: pyotp.TOTP(s).at((cur + 1) * 30))
        far = try_(lambda s=s, cur=cur: pyotp.TOTP(s).at((cur + 2) * 30))
        codes_to_try: list[str] = []
        for code in (right, prev, nxt, far):
            if isinstance(code, str):
                codes_to_try.append(code)
                codes_to_try.append(code.translate(str.maketrans("0123456789", "٠١٢٣٤٥٦٧٨٩")))
                codes_to_try.append(code.translate(str.maketrans("0123456789", "０１２３４５６７８９")))
                codes_to_try.append(code.translate(str.maketrans("0123456789", "⁰¹²³⁴⁵⁶⁷⁸⁹")))
                codes_to_try.append(code[:5])
                codes_to_try.append(code + "0")
                codes_to_try.append(" " + code[1:])
                codes_to_try.append(code[:5] + "x")
                codes_to_try.append(code[:5] + "½")
                codes_to_try.append(code[:5] + "Ⅷ")
        codes_to_try += ["000000", "", "12345678", "①②③④⑤⑥", "-12345", "+12345", "12 345"]
        for code in codes_to_try:
            for last in (0, cur - 2, cur - 1, cur, cur + 1, cur + 5):
                checks.append(
                    {
                        "secret": s,
                        "code": code,
                        "now": now,
                        "last_counter": last,
                        "counter": try_(
                            lambda s=s, code=code, now=now, last=last: service._totp_counter(
                                s, code, now, last
                            )
                        ),
                    }
                )

    names = [
        "operator",
        "a b",
        "x@y.z",
        "slash/name",
        "q?x#y%z&w=v",
        "ÜnÏ",
        "😀",
        "tab\tnew\nline",
        "~-._!*'()",
        ":colon:",
        "+plus+",
    ]
    uris = [
        {
            "name": n,
            "secret": "JBSWY3DPEHPK3PXP",
            "uri": pyotp.TOTP("JBSWY3DPEHPK3PXP").provisioning_uri(name=n, issuer_name=service.ISSUER),
        }
        for n in names
    ]

    usernames = [
        "operator",
        "OPERATOR",
        "ΟΔΟΣ",
        "ΣΑΣ Σ",
        "İstanbul",
        "Straße",
        "ẞ",
        "ǅ",
        "Ꭰᏸ",
        "ᲐᲑ",
        "Ⓐ",
        "ΑΣ.",
        "Σ",
        "aΣb",
        "aΣ",
        "a\u0345Σ",
        "a'Σ",
        "A\u0307Σ",
        "Ꟛ",
        "𐲀",
        "𞤀",
    ]
    for _ in range(200):
        usernames.append(
            "".join(
                chr(
                    rng.choice(
                        [
                            rng.randrange(0x20, 0x250),
                            rng.randrange(0x370, 0x530),
                            rng.randrange(0x1E00, 0x2200),
                            rng.randrange(0x10400, 0x10500),
                            0x3A3,
                            0x130,
                            0x345,
                        ]
                    )
                )
                for _ in range(rng.randrange(1, 8))
            )
        )
    keys = [
        {"username": u, "client": "127.0.0.1", "key": service._failure_key(u, "127.0.0.1")} for u in usernames
    ]
    lower = {
        str(cp): chr(cp).lower()
        for cp in range(0x110000)
        if not 0xD800 <= cp < 0xE000 and chr(cp).lower() != chr(cp)
    }
    return {"codes": codes, "counters": checks, "uris": uris, "failure_keys": keys, "lower": lower}


# --- HTTP ---------------------------------------------------------------------------------------


def cookie_headers() -> list[dict[str, Any]]:
    out = []
    for secure in (False, True):
        r = Response()
        r.set_cookie(
            "heimdall_session",
            "tok-EN_123",
            httponly=True,
            samesite="strict",
            secure=secure,
            max_age=43200,
            path="/",
        )
        r.set_cookie(
            "heimdall_csrf",
            "csrf-_x",
            httponly=False,
            samesite="strict",
            secure=secure,
            max_age=3600,
            path="/",
        )
        out.append(
            {
                "kind": "login",
                "secure": secure,
                "headers": [v.decode() for k, v in r.raw_headers if k == b"set-cookie"],
            }
        )
    r = Response()
    r.delete_cookie("heimdall_session", path="/")
    r.delete_cookie("heimdall_csrf", path="/")
    # `expires` is the time of the call: written as a placeholder, its form checked here.
    headers = []
    for k, v in r.raw_headers:
        if k == b"set-cookie":
            text = v.decode()
            stamp = text.split("expires=")[1].split(";")[0]
            assert re.fullmatch(
                r"(Mon|Tue|Wed|Thu|Fri|Sat|Sun), \d\d (Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) \d{4} \d\d:\d\d:\d\d GMT",
                stamp,
            ), stamp
            headers.append(text.replace(stamp, "{http-date}"))
    out.append({"kind": "logout", "secure": False, "headers": headers})
    return out


def body_errors(body: Any) -> list[dict[str, Any]] | None:
    try:
        LoginIn.model_validate(body)
    except ValidationError as exc:
        # FastAPI's errors: the location under "body", the message as pydantic wrote it.
        err = RequestValidationError([{**e, "loc": ("body", *e["loc"])} for e in exc.errors()])
        return [{"loc": list(e["loc"]), "msg": e["msg"]} for e in err.errors()]
    return None


def login_bodies(rng: random.Random) -> list[dict[str, Any]]:
    good = {"username": "operator", "password": "correct horse battery staple", "totp": "123456"}
    bodies: list[Any] = [
        {},
        good,
        {**good, "extra": 1},
        {"username": "", "password": "", "totp": ""},
        {"username": "x" * 80, "password": "p" * 1024, "totp": "12345678"},
        {"username": "x" * 81, "password": "p" * 1025, "totp": "123456789"},
        {"username": "é" * 80, "password": "😀" * 1024, "totp": "١٢٣٤٥٦"},
        {"username": "é" * 81, "password": "😀" * 1025, "totp": "12345"},
        {"username": None, "password": None, "totp": None},
        {"username": 1, "password": 1.5, "totp": True},
        {"username": [], "password": {}, "totp": 123456},
        {"password": "x"},
        {"totp": "123"},
        {"username": "a", "totp": "1234567"},
    ]
    values: list[Any] = [
        None,
        0,
        1,
        -1,
        1.0,
        2.5,
        True,
        False,
        "",
        "a",
        "123456",
        "12345",
        "123456789",
        "x" * 80,
        "x" * 81,
        [],
        ["a"],
        {},
        {"a": 1},
    ]
    for _ in range(300):
        body = {}
        for field in ("username", "password", "totp", "other"):
            if rng.random() < 0.8:
                body[field] = rng.choice(values)
        bodies.append(body)
    return [{"body": b, "errors": body_errors(b)} for b in bodies]


# --- Python's isdigit ---------------------------------------------------------------------------


def isdigit_table() -> str:
    ranges: list[tuple[int, int]] = []
    for cp in range(0x80, 0x110000):
        if 0xD800 <= cp < 0xE000 or not chr(cp).isdigit():
            continue
        if ranges and ranges[-1][1] == cp - 1:
            ranges[-1] = (ranges[-1][0], cp)
        else:
            ranges.append((cp, cp))
    lines = [
        "//! Generated by `scripts/rust_parity/auth_fixtures.py`; do not edit.",
        "//!",
        f"//! The non-ASCII characters Python {sys.version_info.major}.{sys.version_info.minor}'s `str.isdigit()` accepts (Unicode {__import__('unicodedata').unidata_version}),",
        "//! as inclusive ranges.",
        "",
        "pub(crate) const NON_ASCII_DIGITS: &[(u32, u32)] = &[",
    ]
    lines += [f"    (0x{a:X}, 0x{b:X})," for a, b in ranges]
    lines += ["];", ""]
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", help="fail if the committed files differ")
    parser.add_argument("--seed", type=int, default=SEED, help="seed of the generated cases")
    parser.add_argument("--out", type=Path, help="write the fixture files here instead")
    args = parser.parse_args()
    out = args.out or FIXTURES
    seed = args.seed
    files = {
        out / "argon2.json": argon2_cases(random.Random(seed)),
        out / "totp.json": totp_cases(random.Random(seed + 1)),
        out / "http.json": {
            "cookies": cookie_headers(),
            "login_bodies": login_bodies(random.Random(seed + 2)),
        },
    }
    texts = {
        path: json.dumps(data, ensure_ascii=False, indent=1, sort_keys=True) + "\n"
        for path, data in files.items()
    }
    if args.out is None:
        texts[CRATE / "src" / "pydigit.rs"] = isdigit_table()
    stale = []
    for path, text in texts.items():
        if args.check:
            if not path.exists() or path.read_text(encoding="utf-8") != text:
                stale.append(path)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
    if stale:
        sys.exit("stale fixtures: " + ", ".join(str(p.relative_to(ROOT)) for p in stale))


if __name__ == "__main__":
    main()
