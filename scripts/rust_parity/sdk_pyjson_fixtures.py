"""Parity fixtures for `heimdall_adapter_sdk::pyjson`, the one copy of Python's `json` module that
adapter crates share: what CPython's `json.loads` and `json.dumps` make of made-up documents and
values, and `repr()`, `str()` and `bool()` of what it read.

The Rust tests in `crates/heimdall-adapter-sdk/tests/pyjson.rs` read what this writes and must
agree with it. It needs only the standard library; run it from the repository root on Python 3.12,
as the backend image runs:

    uv run --no-project --python 3.12 python scripts/rust_parity/sdk_pyjson_fixtures.py

`--check` compares with the committed file instead of writing it. `--fuzz N --seed S --out DIR`
writes N times more random cases into DIR instead (for a review; point `SDK_PYJSON_PARITY_DIR` at
DIR to run the Rust tests on them). Without it the seed is fixed, so a rerun writes the same file.

What it writes (`pyjson.json`):
- `loads`: byte strings (hex) and what `json.loads(bytes)` makes of them, the value tagged so that
  it compares exactly, or the exception's class and text. Every codec `json.detect_encoding` picks,
  with BOMs, truncations, bad bytes and lone surrogates, CPython's error texts and positions, the
  4,300-digit `int()` limit. Nesting stays far below the port's fixed limit (`pyjson::MAX_DEPTH`;
  CPython's depends on its C stack).
- `loads_str`: the same for `json.loads(str)` of UTF-8 text (a BOM is refused there).
- `dumps`: values and `json.dumps(value, **options)` for the option sets the reference uses. With
  `ensure_ascii=False` a lone surrogate is written as U+FFFD by the port (a Rust string can't hold
  it), so the expected text has U+FFFD there too.
- `ops`: `repr()`, `str()`, `bool()`, `type().__name__` and `list()` (or its `TypeError`) of values.
"""

from __future__ import annotations

import argparse
import json
import math
import random
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates/heimdall-adapter-sdk/tests/fixtures"


def dump(data: Any) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, allow_nan=False) + "\n"


def has_surrogate(text: str) -> bool:
    return any(0xD800 <= ord(c) <= 0xDFFF for c in text)


def tag_str(text: str) -> Any:
    """A `str`: its text, or its code points when one is a lone surrogate (not writable as UTF-8)."""
    return ["str", text] if not has_surrogate(text) else ["points", [ord(c) for c in text]]


def tag(value: Any) -> Any:
    """A Python value from `json.loads`, written so that it compares exactly."""
    if value is None:
        return ["None"]
    if isinstance(value, bool):
        return ["bool", value]
    if isinstance(value, int):
        return ["int", str(value)]
    if isinstance(value, float):
        return ["float", repr(value)]
    if isinstance(value, str):
        return tag_str(value)
    if isinstance(value, list):
        return ["list", [tag(v) for v in value]]
    return ["dict", [[tag_str(k), tag(v)] for k, v in value.items()]]


# ---------- json.loads ----------

DOCS = [
    b"",
    b"9" * 4300,  # CPython's int() digit limit: 4,300 reads, 4,301 is a ValueError
    b"-" + b"9" * 4300,
    b"-" + b"9" * 4301,
    b'{"a": [1, ' + b"1" * 5000 + b"]}",
    b"[" * 50 + b"]" * 50,
    b'{"a":' * 40 + b"1" + b"}" * 40,
    b" ",
    b"<html>",
    b"\n\n <p>",
    b'{"a":1,}',
    b"[1 2]",
    b'"abc',
    b'"a\x01"',
    b'"\\x"',
    b'"\\u12g4"',
    b'"\\u12G4"',
    b"{1:2}",
    b'{"a" 1}',
    b"1 2",
    b"\xff",
    b"\xff[]",
    b"\xe2\x82",
    b"\xe2(\xa1",
    b'["\xe2\x82"]',
    b"ab\ncd",
    b"-",
    b"-a",
    b"01",
    b"1.",
    b"1.e5",
    b"1e",
    b"1e+",
    b"1e+5",
    b"1E-2",
    b"-0",
    b"-0.0",
    b"\xef\xbb\xbf{}",
    b"\xef\xbb\xbf",
    b"\xef\xbb\xbf\xff",
    b"\xef\xbb\xbf\"\xe2\x82",
    b"\xed\xa0\x80",
    b'"\xed\xa0\x80"',
    b'"\xed\xb0\x80"',
    b'"\xed\xa0"',
    b'"\xed\xa0\x80\xed\xb0\x80"',
    b'[\n  "x\n',
    b"[",
    b"[   ",
    b"[1,",
    b"[1,]",
    b"{",
    b"{ ",
    b'{"a"',
    b'{"a":',
    b'{"a":1',
    b'{"a":1 "b"',
    b"null",
    b"nul",
    b"true",
    b"tru",
    b"false",
    b"NaN",
    b"Infinity",
    b"-Infinity",
    b"-Inf",
    b"Infinit",
    b'"\\ud83d\\ude00"',
    b'"\\ud83d"',
    b'"\\ude00"',
    b'"\\ud83d\\u0041"',
    b'"\\ud83d\\uzzzz"',
    b'"\\ud83d\\ud83d"',
    b'{"\\ud800": 1, "\\ufffd": 2, "\\ud800": 3}',
    b'"\\u0041',
    b'"\\u004',
    b'"\\',
    b'"\\"',
    b'{"a":1,"a":2,"b":3}',
    b"123456789012345678901234567890",
    b"1e400",
    b"-1e400",
    b"0.1",
    b"1.5e-7",
    b"[[[[]]]]",
    b"\t\r\n [] \t",
    b"\x00[\x00]",
    b"[\x00]\x00",
    b"\xfe\xff\x00[\x00]",
    b"\xff\xfe[\x00]\x00",
    b"\xfe\xff\x00",
    b"\xff\xfe[",
    b"\xfe\xff\xd8\x00",
    b"\xff\xfe\x22\x00\x00\xd8\x22\x00",
    b"\x00\x00\xfe\xff\x00\x00\x00[\x00\x00\x00]",
    b"\xff\xfe\x00\x00[\x00\x00\x00]\x00\x00\x00",
    b"\xff\xfe\x00\x00\x00",
    b"\xff\xfe\x00\x00[\x00\x00",
    b"\xff\xfe\x00\x00\x00\x00\x11\x00",
    b"\x00\x00\x00[\x00\x00\x00]",
    b"[\x00\x00\x00]\x00\x00\x00",
    b'"\x00\x00\x00\x00\xd8\x00\x00"\x00\x00\x00',
    b"\x00\x00\x00\x22\x00\x11\x00\x00\x00\x00\x00\x22",
    b"\x00[",
    b"[\x00",
    b"\x00[\x00",
    b"[\x00\x00",
    b'"caf\xc3\xa9"',
    b'"\xf0\x9f\x98\x80"',
    b'"\xf4\x90\x80\x80"',
    b'"\xf0\x90\x80"',
    b'"\xf0\x80\x80\xaf"',
    b'"\xc0\xaf"',
    b'"\xe0\x80\xaf"',
    b'"\xe0\xa0"',
    b"\x80",
    b"\xc2",
    b"\xc2\xc2",
    b"\xf0\x9f\x98",
    b"\xf4\x8f",
    b"\xf4\x90",
    b"\xf5\x80\x80\x80",
    b'{"\xc3\xa9": "\xe2\x82\xac"}',
    b'["a",\n"b",\n 3 4]',
    b'{"a":[1,{"b":null}],"c":"\\n\\t\\/\\b\\f\\r\\"\\\\"}',
]

TOKENS = [
    b"{", b"}", b"[", b"]", b",", b":", b'"', b"a", b"1", b"9", b"-", b"+", b".", b"e", b"E",
    b"\\", b"u", b"0", b"d8", b"dc", b" ", b"\n", b"\t", b"null", b"true", b"false", b'"k"',
    b"\xc3\xa9", b"\xe2\x82\xac", b"\xf0\x9f\x98\x80", b"\xed\xa0\x80", b"\xff", b"\x80", b"\xc2",
    b"\xe2", b"\xf0", b"\x00", b"\x01", b"N", b"NaN", b"I", b"Infinity", b"/", b"\\u", b"\\ud83d",
]

CODECS = ["utf-8", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be", "utf-32", "utf-32-le", "utf-32-be"]


def random_value(rng: random.Random, level: int = 0) -> Any:
    kind = rng.randrange(10 if level < 4 else 7)
    if kind == 0:
        return None
    if kind == 1:
        return rng.choice([True, False])
    if kind == 2:
        return rng.choice([0, 1, -1, 2**53 + 1, -(2**64), 10**30, rng.randrange(-1000, 1000)])
    if kind == 3:
        return rng.choice(
            [0.0, -0.0, 1.5, 1e16, 1e-5, 0.1, math.inf, -math.inf, math.nan, 1e300, 5e-324, rng.uniform(-1e6, 1e6)]
        )
    if kind in (4, 5, 6):
        return random_text(rng)
    if kind in (7, 8):
        return [random_value(rng, level + 1) for _ in range(rng.randrange(4))]
    return {random_text(rng): random_value(rng, level + 1) for _ in range(rng.randrange(4))}


TEXT_CHARS = list("abcXYZ09 _-'\"\\/\n\r\t\b\f") + [
    "\x00", "\x01", "\x1f", "\x7f", "\x80", "é", "ß", "€", "\u2028", "\ufeff", "\ufffd", "😀", "𝄞",
    "\ud800", "\udfff", "\U0010ffff",
]


def random_text(rng: random.Random) -> str:
    return "".join(rng.choice(TEXT_CHARS) for _ in range(rng.randrange(6)))


def loads_case(raw: bytes) -> dict[str, Any] | None:
    case: dict[str, Any] = {"hex": raw.hex()}
    try:
        value = json.loads(raw)
    except RecursionError:
        return None
    except (json.JSONDecodeError, UnicodeDecodeError, ValueError) as exc:
        case["error"] = [type(exc).__name__, str(exc)]
        return case
    case["ok"] = tag(value)
    return case


def loads_cases(rng: random.Random, n: int) -> list[Any]:
    docs = list(DOCS)
    while len(docs) < n:
        pick = rng.randrange(4)
        if pick == 0:
            docs.append(b"".join(rng.choice(TOKENS) for _ in range(rng.randint(1, 12))))
            continue
        text = json.dumps(random_value(rng), ensure_ascii=rng.random() < 0.3)
        try:
            raw = text.encode(rng.choice(CODECS), "surrogatepass")
        except UnicodeEncodeError:
            continue
        if pick == 2 and raw:
            cut = rng.randrange(len(raw))
            raw = raw[:cut] + bytes([rng.randrange(256)]) + raw[cut + 1 :]
        elif pick == 3 and raw:
            raw = raw[: rng.randrange(len(raw))]
        docs.append(raw)
    return [c for c in (loads_case(raw) for raw in docs) if c is not None]


def loads_str_cases(rng: random.Random, n: int) -> list[Any]:
    texts = ["", " ", "\ufeff{}", "\ufeff", "x\ufeff", '"\ufeff"', '{"a": [1, 2.5, "é😀"]}', "1 2", "[1,]"]
    while len(texts) < n:
        if rng.random() < 0.5:
            texts.append(json.dumps(random_value(rng), ensure_ascii=False))
        else:
            raw = b"".join(rng.choice(TOKENS) for _ in range(rng.randint(1, 12)))
            texts.append(raw.decode("utf-8", "replace"))
    out = []
    for text in texts:
        if has_surrogate(text):
            continue  # a Rust `&str` can't hold one
        case = {"text": text}
        try:
            value = json.loads(text)
        except (json.JSONDecodeError, ValueError) as exc:
            case["error"] = [type(exc).__name__, str(exc)]
        else:
            case["ok"] = tag(value)
        out.append(case)
    return out


# ---------- json.dumps ----------

OPTIONS = [
    {},
    {"indent": 2, "ensure_ascii": False},
    {"sort_keys": True, "separators": [",", ":"], "ensure_ascii": False},
    {"indent": 1, "sort_keys": True},
    {"separators": [", ", ": "], "ensure_ascii": True},
    {"indent": 0},
]


def replace_surrogates(text: str) -> str:
    return "".join("\ufffd" if 0xD800 <= ord(c) <= 0xDFFF else c for c in text)


def dumps_cases(rng: random.Random, n: int) -> list[Any]:
    values: list[Any] = [
        {},
        [],
        {"b": 1, "a": [1.0, -0.0, math.inf, math.nan], "\ud800": "\udc00", "c": {}},
        ["é\x01\"\x7f😀\ud800", 10**40],
        {"z": {"y": [[], {}]}, "Z": None, "é": True, "😀": False, "\uffff": 0},
    ]
    while len(values) < n:
        values.append(random_value(rng))
    out = []
    for value in values:
        texts = []
        for options in OPTIONS:
            kwargs = dict(options)
            if "separators" in kwargs:
                kwargs["separators"] = tuple(kwargs["separators"])
            text = json.dumps(value, **kwargs)
            texts.append(replace_surrogates(text))
        out.append({"value": tag(value), "texts": texts})
    return out


# ---------- str(), repr(), bool() ----------


def ops_cases(rng: random.Random, n: int) -> list[Any]:
    values: list[Any] = [None, True, False, 0, -0, 1, 0.0, -0.0, math.nan, math.inf, "", "ab", "it's", [], {}, [0]]
    while len(values) < n:
        values.append(random_value(rng))
    out = []
    for value in values:
        case: dict[str, Any] = {"value": tag(value), "truthy": bool(value), "type": type(value).__name__}
        # The port writes a lone surrogate as U+FFFD in `str()` and `repr()`.
        if not has_surrogate(json.dumps(value, ensure_ascii=False)):
            case["str"] = str(value)
            case["repr"] = repr(value)
        try:
            case["iterate"] = [tag(v) for v in list(value)]
        except TypeError as exc:
            case["iterate_error"] = str(exc)
        out.append(case)
    return out


def build(rng: random.Random, k: int) -> dict[str, Any]:
    return {
        "loads": loads_cases(rng, 1500 * k),
        "loads_str": loads_str_cases(rng, 300 * k),
        "dumps": dumps_cases(rng, 300 * k),
        "ops": ops_cases(rng, 300 * k),
    }


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--fuzz", type=int, default=1)
    ap.add_argument("--seed", type=int, default=20261219)
    ap.add_argument("--out", type=Path, default=OUT)
    ap.add_argument("--check", action="store_true", help="compare with the committed file")
    args = ap.parse_args()
    if sys.version_info[:2] != (3, 12):
        sys.exit("run on Python 3.12, as the backend image does")
    text = dump(build(random.Random(args.seed), args.fuzz))
    path = args.out / "pyjson.json"
    if args.check:
        if path.read_text(encoding="utf-8") != text:
            sys.exit(f"{path.relative_to(ROOT)} is out of date: rerun {Path(__file__).name}")
        return
    args.out.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


if __name__ == "__main__":
    main()
