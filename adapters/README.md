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
