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
```

The folder also holds the pairing and, on Linux or with `HEIMDALL_HELPER_DIR`, the private key. Only you can read it; the helper refuses to start when others can.

## How it is built

| File | Holds |
|------|-------|
| `src/main.rs` | The four commands |
| `src/link.rs` | Pairing, the connection, the requests under way on it |
| `src/actions.rs` | The list of actions, checked against the settings |
| `src/sandbox.rs` | How every container is started and removed |
| `src/docker.rs` | The one place that starts a process: `docker` |
| `src/images.rs`, `images/` | The images, built from files inside the program. `images/proxy.rs` is the only way out of a container |
| `src/settings.rs`, `src/state.rs` | `config.toml`; the pairing and the key |

It is a workspace of its own with its own `Cargo.lock` and `deny.toml`, because it is installed on its own and holds nothing of the backend but `crates/heimdall-helper-protocol`.

**To add an action:**

1. Add its type to `crates/heimdall-helper-protocol/src/action.rs`. An input must not carry a command, an image, a path or a host.
2. Add an arm to `Actions::run`. An action that starts a container adds an `Image` to `src/images.rs`, on a base named by digest, and calls `Sandbox::run` with a `Job`: the image, its environment, and the `host:port` pairs it may reach.
3. Stop on `cancel`, and never by being dropped: `Sandbox::run` removes the container on its way out.

## Tests

`cargo test` needs neither Docker nor Heimdall: `tests/link.rs` plays Heimdall, or a program that poses as it, and `tests/containers.rs` uses a stand-in for `docker`. CI also runs `heimdall-helper test` against real Docker (`.github/workflows/helper.yml`).
