#!/usr/bin/env bash
# Restore a backup (NFR-007, 10-runbook §7): replaces the database and the evidence volume of the
# compose project with a restic snapshot, then runs `heimdall verify --all`. Exits non-zero if the
# restore or the verification fails.
#
#   scripts/restore.sh <snapshot-id|latest> [--yes] [--with-profiles]
#
# Same settings as scripts/backup.sh. COMPOSE_PROJECT=heimdall-scratch restores into a scratch stack
# for the monthly restore test. deploy/.env is never overwritten: the backed-up copy is written to
# deploy/.env.restored for you to compare (on a new machine, copy it to deploy/.env first).
set -euo pipefail

source "$(dirname "$0")/lib/backup-common.sh"

snapshot="${1:?usage: scripts/restore.sh <snapshot-id|latest> [--yes] [--with-profiles]}"
shift
yes=false with_profiles=false
for arg in "$@"; do
  case "$arg" in
    --yes) yes=true ;;
    --with-profiles) with_profiles=true ;;
    *) echo "unknown option $arg" >&2; exit 2 ;;
  esac
done
[[ -s "$password_file" ]] || { echo "$password_file is missing" >&2; exit 1; }

restic snapshots --host heimdall "$snapshot" >/dev/null
if ! $yes; then
  read -r -p "This replaces the database and evidence of compose project '$project'. Type its name: " answer
  [[ "$answer" == "$project" ]] || { echo "aborted" >&2; exit 1; }
fi

stage="$(mktemp -d "$root/.restore-stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
restic -v "$stage:/restore" restore "$snapshot" --target /restore --include /stage/db --include /stage/env
dump="$stage/stage/db/heimdall.dump"
[[ -s "$dump" ]] || { echo "snapshot has no database dump" >&2; exit 1; }

"${compose[@]}" up -d --wait postgres redis
"${compose[@]}" stop api worker media-worker ai-worker browser-worker collector

# Database: recreate it as the init script does (deploy/postgres/init), restore into it.
psql() { "${compose[@]}" exec -T postgres psql -v ON_ERROR_STOP=1 -q -U postgres "$@"; }
psql -d postgres >/dev/null <<'SQL'
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'heimdall' AND pid <> pg_backend_pid();
DROP DATABASE IF EXISTS heimdall;
CREATE DATABASE heimdall OWNER heimdall;
SQL
psql -d heimdall -c "CREATE EXTENSION IF NOT EXISTS timescaledb" -c "SELECT timescaledb_pre_restore()" >/dev/null
"${compose[@]}" exec -T postgres pg_restore -U postgres -d heimdall --exit-on-error <"$dump"
psql -d heimdall >/dev/null <<'SQL'
SELECT timescaledb_post_restore();
REVOKE ALL ON DATABASE heimdall FROM PUBLIC;
GRANT CONNECT ON DATABASE heimdall TO heimdall_app;
SQL

# Evidence (and profiles): empty the volume, then restore the snapshot's copy into it.
volumes=(evidence)
$with_profiles && volumes+=(browser-profiles)
for name in "${volumes[@]}"; do
  docker run --rm --entrypoint sh -v "${project}_$name:/v" "$RESTIC_IMAGE" -c 'find /v -mindepth 1 -delete'
  restic -v "${project}_$name:/restore/stage/$name" restore "$snapshot" --target /restore --include "/stage/$name"
done

if [[ -f "$stage/stage/env/.env" ]]; then
  (umask 077 && cp "$stage/stage/env/.env" "$root/deploy/.env.restored")
  echo "backed-up deploy/.env written to deploy/.env.restored"
fi

"${compose[@]}" up -d --wait
echo "verifying evidence and the audit chain..."
set +e
"${compose[@]}" exec -T api heimdall verify --all | grep -v '^ok '
status="${PIPESTATUS[0]}"
set -e
if [[ "$status" != 0 ]]; then
  echo "RESTORE VERIFICATION FAILED (10-runbook §8)" >&2
  exit 1
fi
echo "restore verified"
