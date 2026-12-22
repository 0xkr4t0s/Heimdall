# Where the parity fixtures came from

The backend was ported from Python to Rust crate by crate (ADR-0043). Each port was proved against fixtures the Python code wrote: what it answered, stored, printed or refused, on recorded, edge and random inputs. The programs that wrote them were `scripts/rust_parity/<name>_fixtures.py` (and `contract_api.py`, which recorded the whole API). They import the Python backend, so they left the tree with it in card R26.

**The fixtures stay, as golden files.** Every crate's `tests/parity.rs` (and `tests/scenario.rs`) still reads them and must agree with them. When behaviour changes on purpose, change the fixture's expected values in the same pull request and say why; nothing regenerates them.

Crate READMEs, doc comments and ADRs name the generators and files under `backend/`. Both are in the history: the last commit on `main` that has them is `03de00c`.

```
git worktree add ../heimdall-python 03de00c
cd ../heimdall-python/backend && uv sync --frozen     # Python 3.12; the fixtures were written on 3.12.15
uv run python ../scripts/rust_parity/<name>_fixtures.py --check     # each script's docstring has its options
```

`sdk_pyjson_fixtures.py` is still here: it needs only the standard library, and holds `heimdall_adapter_sdk::pyjson` to CPython's `json` module. `tools-py.yml` runs it with `--check`.
