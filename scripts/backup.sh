#!/usr/bin/env bash
# Nightly backup (NFR-007, 10-runbook §7): restic snapshot of the database dump, the evidence volume
# and deploy/.env, plus the browser profiles with --with-profiles. restic runs from its image so it
# reads the named volumes inside the Docker VM directly; nothing is installed on the host.
#
#   scripts/backup.sh [--with-profiles]
#
# Settings (deploy/.env or the environment):
#   HEIMDALL_BACKUP_REPO   restic repository directory on the host (default ~/heimdall-backups)
#   COMPOSE_PROJECT        compose project to back up (default heimdall)
# The repository password is deploy/.backup-password (git-ignored), created on the first run.
# Keep a copy of it somewhere else: without it the backups cannot be read.
set -euo pipefail

source "$(dirname "$0")/lib/backup-common.sh"

with_profiles=false
[[ "${1:-}" == "--with-profiles" ]] && with_profiles=true

if [[ ! -s "$password_file" ]]; then
  (umask 077 && openssl rand -base64 33 >"$password_file")
  echo "created $password_file; store a copy of it outside this machine"
fi
mkdir -p "$repo"
if ! restic cat config >/dev/null 2>&1; then
  restic init
fi

# Under the checkout, not $TMPDIR: Docker on macOS (Colima, Docker Desktop) only shares $HOME.
stage="$(mktemp -d "$root/.backup-stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/db" "$stage/env"

# Database first: blobs are written before the rows that reference them, so every blob the dump
# references already exists when the evidence volume is read afterwards. The sanctions lists and
# reference datasets are public data that can be loaded again (`heimdall datasets refresh`).
"${compose[@]}" exec -T postgres pg_dump -U postgres -d heimdall -Fc \
  --exclude-table-data='sanctions.*' --exclude-table-data='reference.*' >"$stage/db/heimdall.dump"
[[ -s "$stage/db/heimdall.dump" ]] || { echo "database dump is empty" >&2; exit 1; }
cp "$root/deploy/.env" "$stage/env/.env"

mounts=(-v "$stage/db:/stage/db:ro" -v "$stage/env:/stage/env:ro" -v "${project}_evidence:/stage/evidence:ro")
$with_profiles && mounts+=(-v "${project}_browser-profiles:/stage/browser-profiles:ro")

# evidence/cache holds what can be had again: public data adapters fetched, small pictures of evidence.
restic "${mounts[@]}" backup /stage --exclude /stage/evidence/cache --host heimdall --tag "$project"
restic forget --host heimdall --tag "$project" --group-by host,tags \
  --keep-daily 7 --keep-weekly 4 --keep-monthly 6 --prune
restic check
