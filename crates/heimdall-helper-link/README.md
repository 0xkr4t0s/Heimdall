# heimdall-helper-link

The API's end of the local helper (card K1, NFR-013, [docs/06 §11](../../docs/06-security-opsec.md#11-coding-agent-and-local-helper-ai-016-nfr-013)). The helper itself is `tools/helper`, and what the two say to each other is `heimdall-helper-protocol`.

| Module | Holds |
|--------|-------|
| `hub` | `Hub`: the pairing code that waits, the one connection, and calling an action on it |
| `store` | The `core.helper` row and the audit entries of pairing and disconnecting |
| `socket` | `link_router()`: the WebSocket the helper opens, mounted outside the sign-in |
| `routes` | `router()`: `/helper…` for Settings, behind the sign-in; `openapi()`, this crate's part of the document (`data/openapi.json`) |
| `desk` | `CodeDesk`: the coding session under way (card K2, AI-016), the last 1 MiB its terminal showed, and the terminals' tokens |
| `code` | `code_router()`: `/code…` for the Code panel, behind the sign-in; `terminal_router()`: its WebSocket, mounted outside it with checks of its own |
| `changes` | The changes of a session (card K3): `/code/review`, `/code/check` and `/code/pull-request`, part of `code_router()` |
| `plans` | `SignInDesk`: the sign-in to a subscription under way (card S2, AI-014), and `plans_router()`: `/helper/sign-in…` and `/helper/plans…`, behind the sign-in |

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

`call.output().await` skips the parts. `Hub::call_raw` takes a name and JSON, for passing on a call that came from another process. `Hub` is also `heimdall-ai`'s `HelperDesk`, which is how a plan's question gets here: from the API itself, or from the `ai` worker through `heimdall_jobs::helper_queue`.

- An `Interactive` action takes messages: `call.say(&message)`, once its first event has arrived.
- **Dropping the call cancels it.** There is no other way to cancel. The helper stops what it started, and the audit log says `cancelled`.
- A call fails at once with `not_paired` or `not_connected`, and with `connection_lost` when the connection ends first. Nothing is sent again on a new connection.
- `helper.action` is written to the audit log before anything is sent, so an action that isn't on record doesn't happen. `helper.action_ended` follows with the outcome and the duration. Neither holds the input.

Heimdall's private key is sealed under `HEIMDALL_SECRETS_KEY`; without it no helper can be paired. The pairing code and the connection live in the API's memory, so both are gone after a restart and the helper connects again by itself.

## The coding session

The process holds the call, not the browser tab, so a closed tab leaves Claude Code at work and one that opens later is shown the past first. A restart of the API ends the session; its changes are in the helper's volume. What is typed and shown is only in memory: it is never logged, stored or put in the audit log, because a sign-in passes through it.

A prompt from the panel goes in as one paste, and only while the program in the terminal takes pastes as text, so that a line break in it can't send anything.

## A session's changes

The helper compares, and this crate passes on what it says. It remembers which version of a session it showed and whether a secret of Heimdall is in it, and sends no other. The checks belong to the process like a session does: a closed tab leaves them running, and a restart forgets them. `code.change_accepted` is in the audit log before the helper is asked to send.

## Tests

`tests/code.rs` and `tests/changes.rs` do the same for the Code panel and `tests/plans.rs` for the subscriptions. `tests/link.rs` runs the routes and the WebSocket on the test Postgres and Redis, with a stand-in helper made of `heimdall-helper-protocol`.
