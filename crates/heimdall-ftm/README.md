# heimdall-ftm

The part of FollowTheMoney that Heimdall uses, in Rust (card R3, ADR-0043). It replaces the `followthemoney` library and `backend/heimdall/graph/{model,props,normalize,identity}.py`, and does no I/O.

| Module | Holds | Python it ports |
|--------|-------|-----------------|
| `model` | Schemata and properties from FtM's YAML plus `schema/heimdall.yml`: inheritance, reverse properties, edges, `common_schema` | `followthemoney.Model`, `graph/model.py` |
| `types` | The 20 property types and `PropertyType::clean` | `followthemoney.types`, the parts of `rigour`, `normality`, `prefixdate` and `phonenumbers` behind them |
| `normalize` | The 03 §3 rule for each kind of identifier | `graph/normalize.py` |
| `props` | `Props`, `clean_props`, `value_norm`, `caption`, `pivot_forms` | `graph/props.py`, `EntityProxy.caption` |
| `identity` | `strong_key`, `entity_id`, `fingerprint` | `graph/identity.py` |
| `phone` | A phone number read as written: region, line type, validity, E.164, international and national format (INV-009) | the used part of `phonenumbers` |
| `names`, `territory` | `pick_name`; the country list | `rigour.names.pick_name`, `rigour.territories` |

Private modules port what the standard library gives Python: `pystr` (whitespace, case folding, `repr`, `float()`), `pyurl` (`urllib.parse`), `pyip` (`ipaddress`), `idna` (the `idna` codec), `psl` (`publicsuffixlist`).

## Files that are generated

`scripts/rust_parity/ftm_data.py` writes `schema/`, `data/` and `licenses/` from the library versions pinned in `backend/uv.lock` (recorded in `data/versions.json`); `scripts/rust_parity/ftm_fixtures.py` writes `tests/fixtures/` from the Python reference code. Both are in the history ([scripts/rust_parity](../../scripts/rust_parity/README.md)). After a library bump, rerun both in a worktree of that commit and copy the files over; a change to `schema/heimdall.yml` is made here. In the worktree:

```sh
PYTHONPATH=backend uv run --project backend python scripts/rust_parity/ftm_data.py
PYTHONPATH=backend uv run --project backend python scripts/rust_parity/ftm_fixtures.py
```

`data/phone.json` and `tests/fixtures/phone_plans.json` are the exception: [scripts/phone_data.py](../../scripts/phone_data.py) needs only the `phonenumbers` library and writes them here (W2.9). To take newer numbering plans, change the version in `data/versions.json` and `tools-py.yml` and run it with that version; its docstring has the command. `ftm_data.py` in the history writes an older shape of `phone.json`, without types by name and formats.

`uv sync` needs `libicu-dev` and `pkg-config` (PyICU). A rerun writes the same files.

| File | Read from |
|------|-----------|
| `schema/ftm/*.yaml` | `followthemoney`, unchanged |
| `schema/heimdall.yml` | Heimdall's `Hd*` extension; edited here |
| `data/territories.json`, `languages.json`, `transliteration.json` | `rigour` (and ICU through `normality` for the transliteration columns) |
| `data/enums.json` | `followthemoney` (topics, genders) and `rigour` (MIME spellings) |
| `data/phone.json` | `phonenumbers` (libphonenumber's metadata), by `scripts/phone_data.py` |
| `data/public_suffixes.json` | `publicsuffixlist` (the Public Suffix List) |
| `data/unicode.json` | Python's `unicodedata` and `stringprep` |
| `licenses/` | each of those libraries' own licence file |

## Checking it against Python

`tests/parity.rs` compares every public function with what the Python code answered (`tests/fixtures/`). To go beyond the committed cases, generate more and run the same tests over them:

```sh
PYTHONPATH=backend uv run --project backend python scripts/rust_parity/ftm_fixtures.py --fuzz 20000 --seed 7 --out /tmp/ftm
FTM_PARITY_DIR=/tmp/ftm cargo test -p heimdall-ftm --test parity
```

## Differences from the Python reference

Everything else answers as Python answers.

- **Where Python raises by accident, this crate answers.** `urlsplit` raises a plain `ValueError` on unbalanced or misplaced brackets in a host (`https://[::1/x`): `canonical_url` returns the trimmed input, `pivot_forms` keeps it as a form, `onion` reports a `NormalizationError`. A MIME value that spans lines has no value; one whose last parameter ends in `*` keeps its type (Python: `IndexError`). An infinite `offsetMs` is a `NormalizationError` (Python: `OverflowError`). `caption` for an unknown schema is an `InvalidProps`. A property value that isn't text is read as its text where `identity` would raise.
- **MIME types holding `(`, `)`, `"`, `\` or `=?`.** Python passes the value through its e-mail header parser, which closes an open comment or quote and decodes encoded words (`text/(html` becomes `text/(html)`). Here the value is kept as written.
- **A national phone number on an entity with several countries.** Python reads it in whichever country its set yields first, which changes from run to run. Here it is the first in sorted order.
- **Transliteration.** There is no ICU in the crate. A country name in Cyrillic, Greek, Armenian, Georgian or Hangul is found when it is a spelling the territory list has, and otherwise transliterated letter by letter, which equals ICU for Cyrillic, Georgian and Armenian and can differ for Greek and Hangul. `pick_name` uses the same kind of table to let spellings in different scripts vote for each other, so for Greek, Armenian and Hangul names a close call between two spellings can go the other way.
- **Unicode version.** Case folding, digits and the IDNA tables are Python 3.12's (Unicode 15.0), read into `data/unicode.json`. Normalisation forms, general categories, scripts and upper and lower case come from the Rust crates and standard library, which follow newer Unicode versions; characters added since 15.0 can be treated differently.
- **Values nested inside a list of property values.** Python stores the `repr` of an inner list or mapping; `Props::set_json` stores its JSON text.
- **`caption` takes no entity id.** The Python function sets it on the proxy and never reads it.
