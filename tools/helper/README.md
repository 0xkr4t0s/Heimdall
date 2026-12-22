# heimdall-helper

A program on your computer that does a fixed list of things for the Heimdall that runs on it (card K1, NFR-013). Heimdall's containers must not hold the keys to Docker, because whoever holds them controls the computer. This program holds them instead, and starts containers only from its own images, always sealed. How it is protected is in [docs/06 §11](../../docs/06-security-opsec.md#11-coding-agent-and-local-helper-ai-016-nfr-013), and why it exists in [ADR-0062](../../docs/adr/0062-coding-agent-behind-a-local-helper.md).

It runs on macOS and Linux and needs Docker 28 or newer (Docker Desktop, OrbStack, Colima or Docker Engine).

## Install and pair

```bash
cargo install --path tools/helper --locked   # from Heimdall's folder
heimdall-helper test                         # starts a sealed container and checks it; works without Heimdall
heimdall-helper pair                         # asks for the code from Settings → Local helper
heimdall-helper run                          # stays connected until you stop it
```

`heimdall-helper disconnect` makes both sides forget each other. Settings has the same button.

After an update of Heimdall, run the first command again and restart the helper. macOS then asks once whether the new program may use the key in your Keychain.

## Start it at login

**macOS:** save this as `~/Library/LaunchAgents/io.heimdall.helper.plist` with your own name in the two paths, then run `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/io.heimdall.helper.plist`. To restart it: `launchctl kickstart -k gui/$(id -u)/io.heimdall.helper`.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>io.heimdall.helper</string>
  <key>ProgramArguments</key>
  <array><string>/Users/YOU/.cargo/bin/heimdall-helper</string><string>run</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>60</integer>
  <key>ExitTimeOut</key><integer>90</integer>
  <key>StandardOutPath</key><string>/Users/YOU/Library/Logs/heimdall-helper.log</string>
  <key>StandardErrorPath</key><string>/Users/YOU/Library/Logs/heimdall-helper.log</string>
</dict>
</plist>
```

**Linux:** save this as `~/.config/systemd/user/heimdall-helper.service`, then run `systemctl --user enable --now heimdall-helper`. Your account must be allowed to use Docker.

```ini
[Unit]
Description=Heimdall's local helper

[Service]
ExecStart=%h/.cargo/bin/heimdall-helper run
Restart=on-failure
RestartSec=60

[Install]
WantedBy=default.target
```

## Settings

`config.toml` in the helper's folder: `~/Library/Application Support/heimdall-helper` on a Mac, `~/.config/heimdall-helper` on Linux, or the folder in `HEIMDALL_HELPER_DIR`. Everything is optional, these are the defaults, and Heimdall can neither read nor change them. Restart the helper after a change.

```toml
url = "http://127.0.0.1:8080"   # Heimdall, on this computer only
# actions = ["status"]          # what Heimdall may ask for; everything when left out
# docker = "/path/to/docker"    # when it isn't in a usual place

[limits]                        # for each container
memory_mb = 2048
cpus = 2.0
processes = 256
scratch_mb = 512                # all it can write; in memory, and part of memory_mb
timeout_s = 900
at_once = 2                     # containers at a time

[code]                          # the coding container, instead of the limits above; one runs at a time
repository = "https://github.com/0xkr4t0s/Heimdall"   # a public repository to copy the source from
branch = "main"
memory_mb = 8192                # building Heimdall needs all of it
cpus = 4.0
processes = 2048
disk_gb = 60                    # a session that passes this is stopped; a full build takes about 40
hours = 12                      # for one run of a session
# git = "/path/to/git"          # what a change is sent with, when they aren't in a usual place
# gh = "/path/to/gh"
```

The folder also holds the pairing, the helper's own copy of the repository (`source-….git`, made anew when deleted) and, on Linux or with `HEIMDALL_HELPER_DIR`, the private key. Only you can read it; the helper refuses to start when others can.

## How it is built

| File | Holds |
|------|-------|
| `src/main.rs` | The four commands |
| `src/link.rs` | Pairing, the connection, the requests under way on it |
| `src/actions.rs` | The list of actions, checked against the settings |
| `src/sandbox.rs` | How every container is started and removed |
| `src/docker.rs`, `src/git.rs` | The only places that start a process: `docker`, and `git` and `gh`. `src/program.rs` finds them |
| `src/coding.rs` | The coding container (cards K2, K3): copying the source, Claude Code's run, taking a change out, the checks, what sessions keep on disk |
| `src/source.rs` | The helper's own copy of the repository: comparing a change with it, and sending one (card K3) |
| `src/areas.rs` | Which paths a review marks. A new crate or file that guards something belongs here |
| `src/ask.rs`, `images/ask/` | The subscriptions (card S2): one question to Claude Code, Copilot or Grok, its models, signing in and out |
| `src/volumes.rs` | The only things a container leaves behind: volumes the helper names itself |
| `src/images.rs`, `images/` | The images, built from files inside the program. `images/proxy.rs` is the only way out of a container |
| `src/settings.rs`, `src/state.rs` | `config.toml`; the pairing and the key |

It is a workspace of its own with its own `Cargo.lock` and `deny.toml`, because it is installed on its own and holds nothing of the backend but `crates/heimdall-helper-protocol`.

## The coding container

`images/code/` is its image: Claude Code as published, at the version in `package-lock.json`, with the toolchains Heimdall's tests need. `clone.sh` copies the source, `session.sh` starts Postgres and Redis and then Claude Code on the terminal that `terminal.py` makes, and `CLAUDE.md` tells it where it is. `managed-settings.json` turns off what would go round the proxy or change the program.

To update Claude Code, change its version in `package.json`, run `npm install --package-lock-only` there, and run the test with real Docker (below). The image's tag follows from its files, so the next session builds the new one. **Delete old images** in the Code panel removes earlier ones; what Docker keeps from building them goes with `docker builder prune`.

## How a change leaves

1. `images/code/change.sh` prints the session's commits as a patch, in a container without a network and without the sign-in. `coding.rs` reads at most 16 MB of it.
2. `source.rs` fetches the repository into its bare copy and applies the patch to a temporary index there. No file of the change is ever written to a folder, and hooks are off. The tree that comes out is what the operator sees, and its commit's hash is the `version`, kept under `refs/heimdall/reviewed/<session>`.
3. `code_pull_request` names a version. The helper commits that same tree with the operator's name, pushes it to `code/<session>` without force, and opens the pull request with `gh api`, or finds the one that is open.

`images/code/check.py` picks the checks by the paths that changed: `cargo` for the crates, npm for the frontend, and the workspaces under `tools/`. They run where Claude Code ran, so their result helps the operator and decides nothing.

## The subscription containers

`images/ask/` makes three images from one `Dockerfile`, each with one provider's program as published, at the version in its `<provider>.package.json`. `ask.mjs` reads one request from stdin and writes events as lines of JSON, `lib.mjs` holds what the three share, and `<provider>.mjs` drives the program: Claude Code by its print mode, Copilot by GitHub's SDK for it, Grok over the Agent Client Protocol. Each turns off the program's own tools. Which hosts a provider's container reaches is in `src/ask.rs`, as exact names: when a provider moves, its container is refused by the proxy until the list is changed.

A provider's sign-in is a volume of its own that only its containers get, never the coding container. Questions to one provider run side by side, up to `at_once`; signing in or out waits for none and is refused while one runs.

To update a program, change its version, run `npm install --package-lock-only` on the pair of files, and run the test with real Docker. Then ask it something with a picture and a real sign-in: what these programs print can change between versions.

**To add an action:**

1. Add its type to `crates/heimdall-helper-protocol/src/action.rs`. An input must not carry a command, an image, a path or a host.
2. Add an arm to `Actions::run`. An action that starts a container adds an `Image` to `src/images.rs`, on a base named by digest, and calls `Sandbox::run` with a `Job`: the image, its environment, and the `host:port` pairs it may reach.
3. Stop on `cancel`, and never by being dropped: `Sandbox::run` removes the container on its way out.

What else a container can have, when an action needs it:

- **Its input.** Give `Sandbox::run` a channel, and what is sent on it goes to the container's stdin; its output then comes as it is (`Said::Raw`) instead of by line.
- **Messages after the action started.** The action also implements `Interactive`, and `Actions::run` hands its messages over. The API sends them with `Call::say`, once the first event has arrived.
- **A volume.** `Volumes` makes and names it, and `Job::volumes` says where it goes. No action can name one freely, and there is no way to give a container a folder of the computer. A sign-in gets a volume of its own, and only one kind of container may have it.

## Tests

`cargo test` needs neither Docker nor Heimdall: `tests/link.rs` plays Heimdall, or a program that poses as it, and `tests/containers.rs`, `tests/coding.rs` and `tests/ask.rs` use a stand-in for `docker`. `tests/change.rs` adds real Git on a repository in a temporary folder and a stand-in for `gh`. `tests/terminal.rs` needs Python 3.

With real Docker, `heimdall-helper test` checks the seal and `cargo test --test docker -- --ignored` runs a coding session and the three subscription programs as far as they go without a sign-in, then reviews and checks a change made in it. CI does both on Linux (`.github/workflows/helper.yml`).
