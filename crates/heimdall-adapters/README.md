# heimdall-adapters

The adapter catalogue (card R27, docs/02 §5.1): the one list of compiled-in adapters and the only
crate that depends on adapter crates. Port of `Registry.discover()` in
`backend/heimdall/adapters/registry.py`.

- `registry(environ)` / `registry_from_env()`: the `heimdall_adapter_sdk::Registry` over every
  compiled-in adapter. `adapters()` is the bare list, `ADAPTER_NAMES` its names.
- Each adapter crate is re-exported under its adapter name: `heimdall_adapters::demo_echo`.

## Adding an adapter

An adapter card adds its crate's dependency to `Cargo.toml` and one line to `catalogue!` in
`src/lib.rs`, in name order:

```rust
catalogue! {
    demo_echo => heimdall_adapter_demo_echo,
}
```

An adapter the Python reference never had is also named in `WITHOUT_REFERENCE`, one name per line in
name order; `reference_registry()` leaves those out, for tests against the reference's recordings.

The crate must export `pub fn adapter()` returning its `Adapter` type. The tests then check that the
name on the left is the adapter's `adapter.toml` name and that the adapter is one the Python
reference discovers, with the same version, kind, `requires`, config and config hash.

An adapter written after the switch to Rust has no Python counterpart: its card also adds its name to
`WITHOUT_REFERENCE`, and the tests that compare with recordings of the reference (here, in
`heimdall-cli` and in `heimdall-api`'s contract replay) use `reference_registry()`, which leaves it out.

## Parity

`scripts/rust_parity/adapters_fixtures.py` writes `tests/fixtures/catalogue.json` from the reference
(see its docstring for the command; `backend.yml` reruns it with `--check`).

## Where it differs from the reference

- Discovery is a written list, so an adapter package that doesn't export `ADAPTER` (a `TypeError`
  in Python) can't happen: an adapter crate without `adapter()` doesn't compile.
- Nothing in the reference looked wrong. Noted for later cards: no reference adapter sets
  `requires`, so `missing_requirements` is empty for all 27 today.
