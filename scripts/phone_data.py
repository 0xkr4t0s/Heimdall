"""Phone number plans and their test cases for `heimdall_ftm::phone` (W2.9, INV-009).

Reads the Python `phonenumbers` library, which carries libphonenumber's metadata, and writes

    crates/heimdall-ftm/data/phone.json              the plans the crate compiles in
    crates/heimdall-ftm/tests/fixtures/phone_plans.json   what the library answers for numbers of
                                                     every region and type

Nothing else of the backend is needed. Run it from anywhere, with the version in `data/versions.json`:

    uv run --no-project --python 3.12 --with phonenumbers==9.0.41 python scripts/phone_data.py

`--check` writes nothing and fails when the files would change. `--fuzz N --seed S --out FILE` writes
other random cases; `PHONE_CASES=FILE cargo test -p heimdall-ftm --test phone` reads them.
"""

from __future__ import annotations

import argparse
import json
import random
import re
import sys
from pathlib import Path
from typing import Any

import phonenumbers
from phonenumbers import (
    NumberParseException,
    PhoneMetadata,
    PhoneNumberFormat,
    PhoneNumberType,
    phonenumberutil,
)
from phonenumbers.data import _COUNTRY_CODE_TO_REGION_CODE

CRATE = Path(__file__).resolve().parents[1] / "crates" / "heimdall-ftm"
DATA = CRATE / "data" / "phone.json"
CASES = CRATE / "tests" / "fixtures" / "phone_plans.json"
VERSIONS = CRATE / "data" / "versions.json"

TYPES = (
    "fixed_line",
    "mobile",
    "toll_free",
    "premium_rate",
    "shared_cost",
    "personal_number",
    "voip",
    "pager",
    "uan",
    "voicemail",
)


def dump(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")) + "\n"


def plan(meta: PhoneMetadata) -> dict[str, Any]:
    def desc(d: Any) -> Any:
        if d is None or d.national_number_pattern is None:
            return None
        return [d.national_number_pattern, list(d.possible_length), list(d.possible_length_local_only)]

    def formats(entries: Any) -> list[Any]:
        # The library reads only the last leading-digits pattern, the most detailed one.
        return [
            [f.pattern, f.format, (f.leading_digits_pattern or [None])[-1], f.national_prefix_formatting_rule]
            for f in entries
        ]

    out: dict[str, Any] = {
        "country_code": meta.country_code,
        "general": desc(meta.general_desc),
        "types": {name: d for name in TYPES if (d := desc(getattr(meta, name))) is not None},
        "formats": formats(meta.number_format),
    }
    if meta.intl_number_format:
        out["intl_formats"] = formats(meta.intl_number_format)
    if meta.same_mobile_and_fixed_line_pattern:
        out["same_mobile_and_fixed_line"] = True
    for key in (
        "international_prefix",
        "national_prefix_for_parsing",
        "national_prefix_transform_rule",
        "leading_digits",
    ):
        if getattr(meta, key) is not None:
            out[key] = getattr(meta, key)
    return out


def plans() -> dict[str, Any]:
    # The two patterns the parser compiles with IGNORECASE, and what each of their letters then
    # matches in Python (`i` also matches the dotless and dotted Turkish letters), which is not what
    # Rust's `(?i)` matches.
    patterns = {
        "valid_number": phonenumberutil._VALID_PHONE_NUMBER_PATTERN.pattern,
        "extension": phonenumberutil._EXTN_PATTERN.pattern,
    }
    letters = sorted({ch for pattern in patterns.values() for ch in pattern if ch.isalpha()})
    any_letter = re.compile("[" + "".join(letters) + "]", re.IGNORECASE)
    candidates = [c for c in map(chr, range(sys.maxunicode + 1)) if any_letter.fullmatch(c)]
    return {
        "version": phonenumbers.__version__,
        **patterns,
        "ignore_case": {
            ch: "".join(c for c in candidates if re.fullmatch(re.escape(ch), c, re.IGNORECASE))
            for ch in letters
        },
        "regions": {
            region: plan(PhoneMetadata.metadata_for_region(region))
            for region in sorted(phonenumbers.SUPPORTED_REGIONS)
        },
        "nongeo": {
            str(code): plan(PhoneMetadata.metadata_for_nongeo_region(code))
            for code in sorted(phonenumbers.COUNTRY_CODES_FOR_NON_GEO_REGIONS)
        },
        "country_code_to_regions": {str(k): list(v) for k, v in sorted(_COUNTRY_CODE_TO_REGION_CODE.items())},
    }


def answer(text: str, region: str | None) -> dict[str, Any] | None:
    """What the library says about a number as written; None when it can't be read."""
    try:
        number = phonenumbers.parse(text, region)
    except NumberParseException:
        return None
    return {
        "calling_code": number.country_code,
        "national_number": phonenumbers.national_significant_number(number),
        "extension": number.extension or None,
        "region": phonenumbers.region_code_for_number(number),
        "type": PhoneNumberType.to_string(phonenumbers.number_type(number)),
        "length": phonenumbers.ValidationResult.to_string(
            phonenumbers.is_possible_number_with_reason(number)
        ),
        "valid": phonenumbers.is_valid_number(number),
        "e164": phonenumbers.format_number(number, PhoneNumberFormat.E164),
        **{
            name: phonenumbers.format_number(without_extension(number), style)
            for name, style in (
                ("international", PhoneNumberFormat.INTERNATIONAL),
                ("national", PhoneNumberFormat.NATIONAL),
            )
        },
    }


def without_extension(number: phonenumbers.PhoneNumber) -> phonenumbers.PhoneNumber:
    bare = phonenumbers.PhoneNumber()
    bare.merge_from(number)
    bare.extension = None
    return bare


def examples() -> list[tuple[str, str | None]]:
    """The library's example number of every region and type, in E.164 and as dialled at home."""
    out: list[tuple[str, str | None]] = []
    for region in sorted(phonenumbers.SUPPORTED_REGIONS):
        for kind in PhoneNumberType.values():
            number = phonenumbers.example_number_for_type(region, kind)
            if number is not None:
                out.append((phonenumbers.format_number(number, PhoneNumberFormat.E164), None))
                out.append((phonenumbers.format_number(number, PhoneNumberFormat.NATIONAL), region))
    for code in sorted(phonenumbers.COUNTRY_CODES_FOR_NON_GEO_REGIONS):
        number = phonenumbers.example_number_for_non_geo_entity(code)
        out.append((phonenumbers.format_number(number, PhoneNumberFormat.E164), None))
    out += [
        ("+44 20 7946 0018 ext. 123", None),
        ("(202) 555-0123 x45", "US"),
        ("tel:+1-202-555-0123;ext=7", None),
        ("1-800-FLOWERS", "US"),
        ("020 7946", "GB"),
        ("+44 20 7946 0018 0018", None),
        ("no number", "GB"),
        ("020 7946 0018", None),
    ]
    return list(dict.fromkeys(out))


def changed(base: list[tuple[str, str | None]], count: int, seed: int) -> list[tuple[str, str | None]]:
    """Example numbers with digits replaced, dropped or added: other areas, other types, not valid."""
    rng = random.Random(seed)
    out = []
    for _ in range(count):
        text, region = rng.choice(base)
        chars = list(text)
        for _ in range(rng.choice((1, 1, 2, 4, 7))):
            at = rng.randrange(1, len(chars)) if len(chars) > 1 else 0
            kind = rng.random()
            if kind < 0.8:
                chars[at] = rng.choice("0123456789") if chars[at].isdigit() else chars[at]
            elif kind < 0.9:
                chars.insert(at, rng.choice("0123456789"))
            elif len(chars) > 2:
                del chars[at]
        out.append(("".join(chars), region))
    return out


def cases(inputs: list[tuple[str, str | None]]) -> str:
    lines = [
        dump({"text": text, "region": region, "answer": answer(text, region)}).strip()
        for text, region in inputs
    ]
    return "[\n" + ",\n".join(lines) + "\n]\n"


def main() -> int:
    parser = argparse.ArgumentParser(description="Phone number plans for heimdall-ftm")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--fuzz", type=int)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    pinned = json.loads(VERSIONS.read_text())["phonenumbers"]
    if phonenumbers.__version__ != pinned:
        print(
            f"phonenumbers {phonenumbers.__version__} is installed, versions.json says {pinned}",
            file=sys.stderr,
        )
        return 1
    base = examples()
    if args.fuzz:
        if args.out is None:
            parser.error("--fuzz needs --out")
        args.out.write_text(cases(changed(base, args.fuzz, args.seed)))
        return 0
    stale = []
    for path, text in ((DATA, dump(plans())), (CASES, cases(base + changed(base, 600, 1)))):
        if args.check:
            if path.read_text() != text:
                stale.append(path.name)
        else:
            path.write_text(text)
    if stale:
        print(f"out of date: {', '.join(stale)}", file=sys.stderr)
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
