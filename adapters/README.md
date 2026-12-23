# Adapter crates

One directory per adapter, one crate per directory, named alike:
`adapters/heimdall-adapter-<area>-<source>/` (the adapter `ti_dns` is the crate
`heimdall-adapter-ti-dns`).

An adapter crate may depend only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`,
`heimdall-ftm` and `heimdall-geoint-types`, never on another adapter. `cargo xtask check-layers`
fails otherwise. The contract is in [docs/04-adapter-spec.md](../docs/04-adapter-spec.md).

Only the catalogue crate, `crates/heimdall-adapters`, depends on adapter crates: a new adapter adds
its dependency and one line there, and the worker, the API and the eval take it from the catalogue.

Start a new adapter crate from `heimdall-adapter-demo-echo` (card A1): its README lists what each
file holds and how parity with the Python adapter is proven.

Browser adapters keep their tests that need no browser in their own crate. Their contract tests on
headless Chromium need `heimdall-browser`, which an adapter crate may not use, so they go in the
catalogue as `crates/heimdall-adapters/tests/<adapter>.rs` (see `revimg_yandex.rs`).

Every kind of result needs a view on the Jobs screen (UI-012). Add the adapter and its result types to
`TOOLS` in `frontend/src/features/jobs/results/kinds.ts`, and a table or a card for each new type to the
file of its area beside it. `kinds.test.tsx` fails for a tool that isn't there.
