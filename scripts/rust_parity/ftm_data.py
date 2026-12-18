"""Data tables for the `heimdall-ftm` crate (card R3), read out of the Python libraries it replaces.

`heimdall-ftm` is a native port of the part of FollowTheMoney that Heimdall uses. The tables the
libraries carry (the schema files, country names, language codes, phone number plans, the public
suffix list, Unicode case folding as Python does it) are copied here into `crates/heimdall-ftm/`,
so the crate needs no Python at run time and agrees with the versions in `backend/uv.lock`:

    schema/ftm/*.yaml      FollowTheMoney's schema files, unchanged
    schema/heimdall.yml    the `Hd*` extension (03 §2.2), copied from the Python backend
    data/*.json            everything else, one file per subject

Run it from the repository root, then `ftm_fixtures.py`, whenever a library version changes:

    PYTHONPATH=backend uv run --project backend python scripts/rust_parity/ftm_data.py

(`uv sync` needs `libicu-dev` and `pkg-config` for PyICU.) A rerun writes the same files.
"""

# A comment below names look-alike letters on purpose.
# ruff: noqa: RUF003

from __future__ import annotations

import json
import re
import shutil
import stringprep
import sys
import unicodedata
from importlib.metadata import distribution, version
from pathlib import Path
from typing import Any

import phonenumbers
from followthemoney.settings import MODEL_PATH
from followthemoney.types import registry
from normality import latinize_text
from phonenumbers import PhoneMetadata, phonenumberutil
from phonenumbers.data import _COUNTRY_CODE_TO_REGION_CODE
from publicsuffixlist import PublicSuffixList
from rigour._core import maybe_ascii, should_ascii
from rigour.data.langs.iso639 import ISO3_ALL, ISO3_MAP
from rigour.langs.synonyms import NON_LANGS
from rigour.mime.mappings import REPLACE
from rigour.mime.types import DEFAULT
from rigour.territories.lookup import _get_identifier_map, _get_territory_names, _load_territory_names
from rigour.territories.territory import get_index
from rigour.territories.util import SKIP_CHARACTERS, normalize_territory_name
from rigour.text.scripts import can_latinize, text_scripts

from heimdall.graph.model import EXTENSION_PATH

CRATE = Path(__file__).resolve().parents[2] / "crates" / "heimdall-ftm"
DATA = CRATE / "data"
SCHEMA = CRATE / "schema"

Ranges = list[list[int]]


def write(name: str, value: Any) -> None:
    text = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    (DATA / name).write_text(text + "\n", encoding="utf-8")


def ranges(codepoints: list[int]) -> Ranges:
    """Sorted code points as inclusive `[first, last]` runs."""
    out: Ranges = []
    for cp in codepoints:
        if out and out[-1][1] == cp - 1:
            out[-1][1] = cp
        else:
            out.append([cp, cp])
    return out


def scalar_values() -> list[int]:
    return [cp for cp in range(sys.maxunicode + 1) if not 0xD800 <= cp < 0xE000]


def copy_schema() -> None:
    target = SCHEMA / "ftm"
    if target.exists():
        shutil.rmtree(target)
    target.mkdir(parents=True)
    for path in sorted(Path(MODEL_PATH).iterdir()):
        if path.suffix == ".yaml":
            shutil.copyfile(path, target / path.name)
    shutil.copyfile(EXTENSION_PATH, SCHEMA / "heimdall.yml")


PACKAGES = ("followthemoney", "rigour", "normality", "prefixdate", "phonenumbers", "publicsuffixlist")


def copy_licences() -> None:
    """The licence text of each library whose files or tables the crate carries."""
    target = CRATE / "licenses"
    if target.exists():
        shutil.rmtree(target)
    target.mkdir(parents=True)
    for package in PACKAGES:
        files = [f for f in distribution(package).files or [] if f.name == "LICENSE"]
        assert len(files) == 1, package
        shutil.copyfile(str(files[0].locate()), target / f"{package}-LICENSE")


def unicode_tables() -> dict[str, Any]:
    """What Python's `str` and its `idna` codec do that Rust's standard library doesn't."""
    cps = scalar_values()
    assert all(chr(cp).isalnum() == (unicodedata.category(chr(cp))[0] in "LN") for cp in cps)
    prohibited = (
        stringprep.in_table_c12,
        stringprep.in_table_c22,
        stringprep.in_table_c3,
        stringprep.in_table_c4,
        stringprep.in_table_c5,
        stringprep.in_table_c6,
        stringprep.in_table_c7,
        stringprep.in_table_c8,
        stringprep.in_table_c9,
    )
    old = unicodedata.ucd_3_2_0
    return {
        "unicode_version": unicodedata.unidata_version,
        # str.casefold(), for every code point it changes
        "casefold": [[cp, chr(cp).casefold()] for cp in cps if chr(cp).casefold() != chr(cp)],
        # str.isdigit() beyond the decimal digits (category Nd)
        "digit_extra": ranges(
            [cp for cp in cps if chr(cp).isdigit() and unicodedata.category(chr(cp)) != "Nd"]
        ),
        # nameprep (RFC 3491) as `encodings.idna` applies it, on the Unicode 3.2 tables
        "idna_map_to_nothing": ranges([cp for cp in cps if stringprep.in_table_b1(chr(cp))]),
        "idna_casefold": [
            [cp, stringprep.map_table_b2(chr(cp))]
            for cp in cps
            if stringprep.map_table_b2(chr(cp)) != chr(cp)
        ],
        "idna_prohibited": ranges([cp for cp in cps if any(t(chr(cp)) for t in prohibited)]),
        "idna_rand_al": ranges([cp for cp in cps if stringprep.in_table_d1(chr(cp))]),
        "idna_l": ranges([cp for cp in cps if stringprep.in_table_d2(chr(cp))]),
        "idna_unassigned": ranges([cp for cp in cps if old.category(chr(cp)) == "Cn"]),
    }


def territory_prefilter(name: str) -> str:
    """The first half of rigour's `normalize_territory_name`, up to where it transliterates."""
    name = unicodedata.normalize("NFKD", name).casefold()
    filtered: list[str] = []
    for char in name:
        if char in SKIP_CHARACTERS:
            continue
        if not char.isalnum() and not unicodedata.category(char).startswith("M"):
            filtered.append(" ")
            continue
        filtered.append(char)
    return "".join(filtered)


def strip_marks(text: str) -> str:
    text = unicodedata.normalize("NFKD", text)
    return "".join(char for char in text if not unicodedata.category(char).startswith("M"))


def latinize_table() -> dict[str, str]:
    """What ICU makes of each letter (with its marks) of the scripts rigour latinizes, after the
    accents are folded away as `normalize_territory_name` folds them. Cyrillic and Georgian are
    transliterated letter by letter, so the table is exact for them, and with the one Armenian
    digraph for Armenian too. Greek and Hangul depend on the letters around, so the table is an
    approximation there (names the territory list has are looked up before transliteration)."""

    def latin(text: str) -> str:
        return strip_marks(latinize_text(text))

    table: dict[str, str] = {}
    clusters: dict[str, list[str]] = {}
    for cp in range(sys.maxunicode + 1):
        char = chr(cp)
        scripts = text_scripts(char) if char.isalnum() else set()
        if len(scripts) != 1 or not scripts <= {"Cyrillic", "Georgian", "Armenian", "Greek", "Hangul"}:
            continue
        script = next(iter(scripts))
        cluster = unicodedata.normalize("NFKD", char).casefold()
        if script == "Hangul":  # syllables come apart into jamo; one entry per jamo
            for jamo in cluster:
                table.setdefault(jamo, latin(jamo))
            continue
        table[cluster] = latin(cluster)
        for part in cluster:
            table.setdefault(part, latin(part))
        if script == "Armenian" or (script == "Greek" and cp < 0x400):
            clusters.setdefault(script, []).append(cluster)
    for members in clusters.values():
        for left in members:
            for right in members:
                pair = latin(left + right)
                if pair != table[left] + table[right]:
                    table[left + right] = pair
    return dict(sorted(table.items()))


def latinize_by_table(table: dict[str, str], text: str) -> str:
    longest = max(map(len, table))
    out: list[str] = []
    at = 0
    while at < len(text):
        for size in range(min(longest, len(text) - at), 0, -1):
            if text[at : at + size] in table:
                out.append(table[text[at : at + size]])
                at += size
                break
        else:
            out.append(text[at])
            at += 1
    return strip_marks("".join(out))


def territories() -> dict[str, Any]:
    index = get_index()
    names = _get_territory_names()
    # Names in Cyrillic, Greek, Armenian, Georgian or Hangul are matched after ICU transliterates
    # them. The crate has no ICU, so it looks those up by their form before transliteration.
    untransliterated: dict[str, str] = {}
    for _territory, strongs, weaks, places in _load_territory_names():
        for raw in (*strongs, *weaks, *places):
            pre = territory_prefilter(raw)
            if can_latinize(pre) and text_scripts(pre) - {"Latin"}:
                untransliterated[pre] = names[normalize_territory_name(raw)].code
    latinize = latinize_table()
    for pre in untransliterated:
        if text_scripts(pre) <= {"Latin", "Cyrillic", "Georgian", "Armenian"}:
            assert latinize_by_table(latinize, pre) == strip_marks(latinize_text(pre)), pre
    canonical = {t.code: t for t in index.values()}
    return {
        "codes": {key: t.code for key, t in _get_identifier_map().items()},
        "names": {key: t.code for key, t in names.items()},
        "names_untransliterated": untransliterated,
        "latinize": latinize,
        "territories": {code: t.ftm_country for code, t in sorted(canonical.items())},
        "countries": dict(registry.country.names),
        "skip_characters": SKIP_CHARACTERS,
    }


def languages() -> dict[str, Any]:
    allowed = set(registry.language.LANGUAGES)
    assert allowed <= set(ISO3_ALL) - NON_LANGS
    valid = set(ISO3_ALL) - NON_LANGS
    # An entry is kept when it leads to a language FtM accepts, when it leads an accepted code
    # away to one that isn't, or when its key is a full tag (`chi_sim`) whose own answer stops the
    # fall back to the part before the separator.
    synonyms = {
        key: value
        for key, value in ISO3_MAP.items()
        if value in allowed or key in allowed or (("-" in key or "_" in key) and value in valid)
    }
    assert not any(("-" in code or "_" in code) for code in ISO3_ALL)
    return {"languages": sorted(allowed), "synonyms": synonyms}


def enums() -> dict[str, Any]:
    gender = registry.gender
    return {
        "topics": dict(registry.topic.names),
        "genders": sorted(gender.codes),
        "gender_lookup": dict(gender.LOOKUP),
        "mime_replace": dict(REPLACE),
        "mime_default": DEFAULT,
    }


DESCS = (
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


def phone_metadata(meta: PhoneMetadata) -> dict[str, Any]:
    def desc(d: Any) -> Any:
        if d is None or d.national_number_pattern is None:
            return None
        return [d.national_number_pattern, list(d.possible_length), list(d.possible_length_local_only)]

    out: dict[str, Any] = {
        "country_code": meta.country_code,
        "general": desc(meta.general_desc),
        "types": [d for d in (desc(getattr(meta, name)) for name in DESCS) if d is not None],
    }
    for key in (
        "international_prefix",
        "national_prefix_for_parsing",
        "national_prefix_transform_rule",
        "leading_digits",
    ):
        if getattr(meta, key) is not None:
            out[key] = getattr(meta, key)
    return out


def phones() -> dict[str, Any]:
    regions = {
        region: phone_metadata(PhoneMetadata.metadata_for_region(region))
        for region in sorted(phonenumbers.SUPPORTED_REGIONS)
    }
    nongeo = {
        str(code): phone_metadata(PhoneMetadata.metadata_for_nongeo_region(code))
        for code in sorted(phonenumbers.COUNTRY_CODES_FOR_NON_GEO_REGIONS)
    }
    # The two patterns the parser compiles with IGNORECASE, and what each of their letters then
    # matches in Python (`i` also matches `ı` and `İ`), which is not what Rust's `(?i)` matches.
    patterns = {
        "valid_number": phonenumberutil._VALID_PHONE_NUMBER_PATTERN.pattern,
        "extension": phonenumberutil._EXTN_PATTERN.pattern,
    }
    letters = sorted({ch for pattern in patterns.values() for ch in pattern if ch.isalpha()})
    any_letter = re.compile("[" + "".join(letters) + "]", re.IGNORECASE)
    candidates = [c for c in map(chr, range(sys.maxunicode + 1)) if any_letter.fullmatch(c)]
    ignore_case = {
        ch: "".join(c for c in candidates if re.fullmatch(re.escape(ch), c, re.IGNORECASE)) for ch in letters
    }
    return {
        "version": phonenumbers.__version__,
        **patterns,
        "ignore_case": ignore_case,
        "regions": regions,
        "nongeo": nongeo,
        "country_code_to_regions": {str(k): list(v) for k, v in sorted(_COUNTRY_CODE_TO_REGION_CODE.items())},
    }


def transliteration() -> dict[str, Any]:
    """rigour's `maybe_ascii` for one character at a time: exact for Latin, Cyrillic and Georgian
    text, close for Greek, Armenian and Hangul, whose rules look at neighbouring characters."""
    lead = [maybe_ascii(chr(0xAC00 + i * 588))[:-1] for i in range(19)]
    vowel = [maybe_ascii(chr(0xAC00 + 11 * 588 + i * 28)) for i in range(21)]
    tail = [maybe_ascii(chr(0xAC00 + 11 * 588 + i))[1:] for i in range(28)]
    table: dict[str, str] = {}
    for cp in scalar_values():
        if cp < 0x80:
            continue
        char = chr(cp)
        if unicodedata.category(char) == "Cn" or not should_ascii(char):
            continue
        mapped = maybe_ascii(char)
        if 0xAC00 <= cp <= 0xD7A3:
            i = cp - 0xAC00
            assert mapped == lead[i // 588] + vowel[(i % 588) // 28] + tail[i % 28], char
            continue
        if mapped != char:
            table[char] = mapped
    return {"chars": table, "hangul_lead": lead, "hangul_vowel": vowel, "hangul_tail": tail}


def public_suffixes() -> dict[str, Any]:
    """The rule sets `publicsuffixlist` matches against, punycoded forms included."""
    everything, icann = PublicSuffixList(), PublicSuffixList(only_icann=True)
    return {
        "icann": sorted(icann._publicsuffix),
        "private": sorted(everything._publicsuffix - icann._publicsuffix),
        "max_labels": everything._maxlabel,
        "max_labels_icann": icann._maxlabel,
    }


def main() -> None:
    DATA.mkdir(parents=True, exist_ok=True)
    copy_schema()
    write("unicode.json", unicode_tables())
    write("territories.json", territories())
    write("languages.json", languages())
    write("enums.json", enums())
    write("phone.json", phones())
    write("transliteration.json", transliteration())
    write("public_suffixes.json", public_suffixes())
    versions = {package: version(package) for package in PACKAGES}
    versions["python"] = ".".join(sys.version.split()[0].split(".")[:2])
    versions["python_unicode"] = unicodedata.unidata_version
    write("versions.json", versions)
    copy_licences()


if __name__ == "__main__":
    main()
