# Adapter crates

One directory per adapter, one crate per directory, named alike:
`adapters/heimdall-adapter-<area>-<source>/` (the adapter `ti_dns` is the crate
`heimdall-adapter-ti-dns`).

An adapter crate may depend only on `heimdall-adapter-sdk`, `heimdall-core`, `heimdall-imaging`,
`heimdall-ftm` and `heimdall-geoint-types`, never on another adapter. `cargo xtask check-layers`
fails otherwise. The contract is in [docs/04-adapter-spec.md](../docs/04-adapter-spec.md).

The first adapter crate arrives with card A1 (`demo_echo`), after `heimdall-adapter-sdk` (R13).
