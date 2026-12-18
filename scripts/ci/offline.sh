#!/usr/bin/env bash
# Runs a command with no network beyond this machine (docs/08 §2 rule 4): loopback stays open, so
# service containers and local mock servers work, and every other address is refused.
#
#   scripts/ci/offline.sh cargo test --workspace --locked --offline
#
# For CI runners (needs sudo and systemd on cgroup v2). It first proves the block holds.
set -euo pipefail

setenv=()
while IFS= read -r -d '' pair; do
  setenv+=("--setenv=$pair")
done < <(env -0)

# systemd looks the program up on its own PATH, not the caller's, so it gets the full path.
run() {
  local program
  program="$(command -v "$1")" || { echo "offline.sh: $1 not found" >&2; exit 127; }
  shift
  sudo systemd-run --quiet --wait --pipe --collect \
    --uid="$(id -u)" --gid="$(id -g)" \
    --property=IPAddressDeny=any --property=IPAddressAllow=localhost \
    --working-directory="$PWD" "${setenv[@]}" -- "$program" "$@"
}

if run curl --silent --show-error --output /dev/null --max-time 5 https://github.com 2>/dev/null; then
  echo "offline.sh: the network is still reachable, so the tests would not be offline" >&2
  exit 1
fi
run "$@"
