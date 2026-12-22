# heimdall-helper-link

The API's end of the local helper (card K1, NFR-013, [docs/06 §10](../../docs/06-security-opsec.md#10-coding-agent-and-local-helper-ai-016-nfr-013)). The helper itself is `tools/helper`, and what the two say to each other is `heimdall-helper-protocol`.

| Module | Holds |
|--------|-------|
| `hub` | `Hub`: the pairing code that waits, the one connection, and calling an action on it |
| `store` | The `core.helper` row and the audit entries of pairing and disconnecting |
| `socket` | `link_router()`: the WebSocket the helper opens, mounted outside the sign-in |
| `routes` | `router()`: `/helper…` for Settings, behind the sign-in; `openapi()`, their part of the document (`data/openapi.json`) |

## Calling an action

```rust
let mut call = hub.call(Caller::operator(), &TestContainer {}).await?;
let report = loop {
    match call.next().await? {
        Step::Event(progress) => tracing::debug!(progress.text),
        Step::Done(report) => break report,
    }
};
```

`call.output().await` skips the parts. `Hub::call_raw` takes a name and JSON, for passing on a call that came from another process.

- **Dropping the call cancels it.** There is no other way to cancel. The helper stops what it started, and the audit log says `cancelled`.
- A call fails at once with `not_paired` or `not_connected`, and with `connection_lost` when the connection ends first. Nothing is sent again on a new connection.
- `helper.action` is written to the audit log before anything is sent, so an action that isn't on record doesn't happen. `helper.action_ended` follows with the outcome and the duration. Neither holds the input.

Heimdall's private key is sealed under `HEIMDALL_SECRETS_KEY`; without it no helper can be paired. The pairing code and the connection live in the API's memory, so both are gone after a restart and the helper connects again by itself.

## Tests

`tests/link.rs` runs the routes and the WebSocket on the test Postgres and Redis, with a stand-in helper made of `heimdall-helper-protocol`.
