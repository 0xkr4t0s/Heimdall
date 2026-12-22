# 0062 — The coding agent runs in a sealed container behind a local helper

- **Status:** Accepted (the owner chose cards K1 to K3 on 2026-12-22)
- **Date:** 2026-12-22
- **Related requirements:** AI-016, NFR-013 (new); NFR-002, NFR-008

## Context
The operator wants Claude inside Heimdall the way an editor has it: a panel in which it writes tools and fixes for Heimdall itself. Coding tools run commands, so the questions are where they run and what they can reach. Heimdall's containers hold evidence, keys and a browser that opens hostile pages. Starting another container needs Docker's socket, and whoever holds that socket controls the host.

Claude Code is a separate program with its own sign-in. Editors run it as it is and put a window around it.

## Decision
- **A local helper on the operator's computer** (`heimdall-helper`) is the only part that reaches both Heimdall and the coding container. It holds the access to Docker. No Heimdall container ever gets the socket.
- **The helper dials out** to the API's local address over a WebSocket and listens on no port. Pairing needs a signed-in operator, a fresh TOTP code and a pairing code that works once within five minutes. Each side then keeps the other's public key, and both prove that they hold their own on every connection. This runs over the [Noise protocol](https://noiseprotocol.org/noise.html) (the `snow` crate): `XXpsk0` with the pairing code as the shared secret, then `KK` with the kept keys. The first plan was a signed challenge each way. That proves who is there at the start, but not that what follows comes from them; Noise does both, and its handshake is not ours to get wrong.
- **Named actions only.** The API can ask for actions from a fixed list, never for a command line. The helper checks each request against settings the API can't change, so a compromised API can't widen them. Every container the helper starts is sealed in the same way: no rights, no host folder, a read-only system, limits, and an internal network on which the only other machine is the proxy.
- **Heimdall's private key is sealed in the database** under `HEIMDALL_SECRETS_KEY` ([ADR-0028](0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)); the helper's is in the Keychain on a Mac and in a file only its owner reads on Linux. The pairing code is only ever in the API's memory.
- **The coding container holds a fresh clone of the source, a test database and Claude's sign-in, and nothing else.** It has no evidence, database, `.env`, home folder or GitHub credentials, and isn't on Heimdall's network. A proxy outside it allows Claude's addresses and the package registries. The clone is made by a container of its own that never gets the sign-in, so the one that runs Claude Code has no way to GitHub.
- **Claude Code runs unmodified, in its own terminal shown in the panel.** The operator signs in through Claude's own flow. Heimdall and the helper never read, copy or offer the login. The API process holds the session, not the browser tab, so a closed tab doesn't end it.
- **A change leaves as a patch.** The helper reads no Git configuration or hooks the container wrote; it applies the patch to its own clean clone, pushes a branch and opens a pull request, never to `main`. Nothing changes in the running Heimdall. As built (K3), the clone is a bare one and the patch only ever goes into Git's index: the operator reviews the resulting tree and exactly that tree is sent, with the Git and `gh` sign-ins of the computer.
- **Calls that carry case text use other containers** (the coding subscriptions, planned separately): one per provider, no source, no tools, and a sign-in volume of their own, because code built in the coding container could plant a hook in Claude's configuration.

## Alternatives considered
- **Docker's socket in the API container:** no helper to install, but one flaw in the API then hands over the host.
- **Claude Code directly on the host:** simplest, but its commands can read the home folder and `deploy/.env`, and its own sandbox covers shell commands only.
- **A chat panel of our own on the Agent SDK:** closer to the rest of the interface, but approvals, plans and sign-in would be ours to rebuild. It can replace the terminal later.
- **Only the operator's editor:** works today without any of this, but has no sealed container and no way in from a failed run.

## Consequences
- The helper needs Docker 28 or newer, the first that can keep the computer itself off a container's network.
- One helper is paired at a time, and pairing needs `HEIMDALL_SECRETS_KEY`.
- The operator installs one more program and signs in to Claude once in the container.
- What is typed into the panel goes to the model's provider whatever a case's AI policy says. The panel says so and isn't tied to a case.
- A malicious package in a build could take Claude's login from the container. The proxy limits where it could be sent, not whether.
- Installed code runs with full access to the evidence, so review stays the real protection. Installing from Heimdall, and scripts that run on a case's evidence, are proposed and not chosen.
- W2.6's tools are not offered to the coding container: they read cases.
- Reserved for the cards: migrations 0035 (K1) and 0036 (K3), which K3 didn't need.
