# heimdall-helper-protocol

What Heimdall and the local helper say to each other (card K1, NFR-013, [ADR-0062](../../docs/adr/0062-coding-agent-behind-a-local-helper.md)). The API's end is `heimdall-helper-link`, the helper is `tools/helper`, and both use this crate, so messages, pairing and encryption exist once. It opens no connection and touches no file.

| Module | Holds |
|--------|-------|
| `code` | `PairingCode`: 100 random bits as four groups of five, read back however a person types them |
| `secure` | `Keys`, `Handshake` and the sealed channel (`Writer`, `Reader`), on the Noise protocol through the `snow` crate: `XXpsk0` to pair, `KK` for every later connection |
| `message` | `ToHelper`, `FromHelper`, and `Failure` with its `FailureCode` |
| `action` | The fixed list of actions, each a type with its input, the parts it streams and its output. An `Interactive` one also takes messages while it runs |
| `ask` | The actions of the subscriptions (AI-014): a question, a provider's models, signing in and out |
| `coding` | The actions of the coding container (AI-016): a session, what is on disk, cleaning up |
| `change` | A session's changes (AI-016): the review, the checks, the pull request |

On a connection the helper sends an `Opening` as text, then both exchange the handshake's messages, and from then on every WebSocket message is one sealed `ToHelper` or `FromHelper`. The module docs say why each pattern was chosen.

**To add an action:** a type that implements `Action`, its name in `ALL`, and an arm in `tools/helper/src/actions.rs`. Call it with `Hub::call` of `heimdall-helper-link`. An older helper answers `unknown_action`, so `PROTOCOL` stays as it is; raise that only when the two sides could no longer understand each other.

## Tests

`tests/channel.rs` plays both sides, and everything that must not get through: a wrong code, a wrong key, a recording, and changed, repeated or left-out messages.
