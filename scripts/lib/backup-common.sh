# Shared by scripts/backup.sh and scripts/restore.sh (NFR-007). Sourced, not run.
# shellcheck shell=bash

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RESTIC_IMAGE="restic/restic:0.19.1"

# Reads KEY from deploy/.env without sourcing it (values such as JSON routes are not shell-safe).
env_value() {
  local line
  line="$(grep -E "^$1=" "$root/deploy/.env" 2>/dev/null | tail -n1 || true)"
  printf '%s' "${line#*=}"
}

[[ -f "$root/deploy/.env" ]] || { echo "deploy/.env is missing (10-runbook §2)" >&2; exit 1; }
project="${COMPOSE_PROJECT:-heimdall}"
repo="${HEIMDALL_BACKUP_REPO:-$(env_value HEIMDALL_BACKUP_REPO)}"
repo="${repo:-$HOME/heimdall-backups}"
repo="${repo/#\~/$HOME}"
password_file="${HEIMDALL_BACKUP_PASSWORD_FILE:-$root/deploy/.backup-password}"
compose=(docker compose -p "$project" -f "$root/deploy/docker-compose.yml")

# restic in a container. Leading `-v src:dst` pairs become extra Docker mounts; the rest are
# restic arguments. The repository is at /repo and the password file at /run/restic-password.
restic() {
  local mounts=()
  while [[ "${1:-}" == "-v" ]]; do
    mounts+=(-v "$2")
    shift 2
  done
  docker run --rm -i \
    -v "$repo:/repo" -v "$password_file:/run/restic-password:ro" ${mounts[@]+"${mounts[@]}"} \
    -e RESTIC_REPOSITORY=/repo -e RESTIC_PASSWORD_FILE=/run/restic-password \
    "$RESTIC_IMAGE" "$@"
}
