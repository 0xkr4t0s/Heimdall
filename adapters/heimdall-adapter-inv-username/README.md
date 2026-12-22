# heimdall-adapter-inv-username

The adapter `inv_username` (M3, INV-001, INV-002; card A17), port of
`backend/heimdall/adapters/inv_username/`. Maigret (primary) and Sherlock (secondary) run through
the SDK's tool kit with the egress route as their proxy. Maigret's JSON report and Sherlock's CSV are
merged by platform into `UserAccount` entities. Maigret's parsed fields (name, bio, location,
avatar, links) are kept, and each link becomes an `HdWebResult` joined by an `HdProfileLink`. Both
reports are captured as evidence. With depth above 0, usernames and IDs that Maigret finds are
searched in turn, up to `max_identifiers` searches per run (INV-002).

| File | What it holds |
|------|---------------|
| `adapter.toml`, `platforms.json` | The manifest and Sherlock-to-Maigret platform names, copied from the Python adapter |
| `src/parse.rs` | `check_username`, `clean_line`/`site_line` and the totals line, `maigret_hits` on the report as the SDK's `pyjson::loads` reads it (with the reference's crash paths), `sherlock_hits`, `merge`, the hit model |
| `src/csv.rs` | CPython's `csv` reader (excel dialect, `strict=False`) and `DictReader`, ported state for state |
| `src/url.rs` | `urlsplit`'s `ValueError` and the domain a link names, as the reference reads them |
| `src/lib.rs` | The input (pydantic's verdicts and schema), config conversions (`int()`, `float()`, `str()`, `_flag`), the version cache, the work directories, the sweep with its hops, and the emits |
| `tests/adapter.rs` | The Python tests on the reference's fake Maigret and Sherlock (copied), plus the live canary (`#[ignore]`) |
| `tests/parity.rs` | Reads what `scripts/rust_parity/inv_username_fixtures.py` wrote from the Python adapter |

## Parity

The generator (in the history, see [scripts/rust_parity](../../scripts/rust_parity/README.md)) writes pydantic's
verdict on 170 inputs and the schema. It also runs the pure functions on made-up arguments: 30
usernames, 97 line sequences, 208 Maigret reports (the recorded ones, the same with odd types, and
made-up ones), 117 Sherlock CSVs, 60 merges, plus `_safe` and `_flag`. It then does 60 runs against
`tests/fixtures/fake_tool_scenario.py`, which is started as both tools. Its steps come from
`runs_scenarios.json`: stdout, stderr, exit code, the report it writes, and a delay. It logs every
call with its arguments, working directory, proxy variables and any leaked `HEIMDALL_`/`CARGO`
variable. Runs are compared on summary or error, results, progress, captures, emits, stored
entities, log lines and the tools' calls. `--fuzz N --seed S --out DIR` writes a bigger set, and
`INV_USERNAME_PARITY_DIR=DIR cargo test -p heimdall-adapter-inv-username --test parity` runs on it
(this matched on two seeds of 8 times the cases).

## Where it differs from the reference

- Where the reference raises an exception it doesn't catch (wrong JSON types in a Maigret report,
  a `urlsplit` `ValueError` on a link, a CSV error, a totals line of more than 4,300 digits), the
  Python runner records a crash. This port panics with the exception's type and text, and the
  runner fails the run the same way. The parity test checks that both sides fail and that
  everything before the failure is the same.
- The CSV field limit is 30 MiB. The reference gets this from followthemoney, which raises
  `csv.field_size_limit` on import. Without that import, Python's limit would be 131,072.
- A version probe that can't run the binary (for example a permission error) is
  `SourceUnavailable`. In Python the `OSError` escapes.
- Lone surrogates in reports or inputs aren't represented (the SDK's `PyStr` turns them into U+FFFD
  where text is used). They are left out of the fixtures, and so are ints beyond 64 bits in inputs.
- Lines are read without asyncio's 64 KiB line limit.
- The version cache lives on the adapter value, not on the class. The catalogue holds one adapter
  per process, so the tools are asked as often.

## What looked wrong in the reference (ported as it is)

- `_emit` skips a link with `skip("not a URL")` when `canonical_url` raises, but `canonical_url`
  never raises `NormalizationError`, so that branch is dead. A link that `urlsplit` refuses
  (`http://[x`) crashes the whole run instead.
- The version cache is keyed by binary path, so with `maigret_bin` equal to `sherlock_bin` both
  tools report one version.
- `maigret_hits` crashes on several report shapes instead of skipping the site: `status`, `ids` or
  `ids_usernames` that aren't objects, and `tags` or `ids_links` that aren't iterable.
- The `sherlock_failed` log detail keeps surrounding whitespace, but Maigret's exit message is
  stripped.
- The CSV limit depends on followthemoney's import side effect (see above).
