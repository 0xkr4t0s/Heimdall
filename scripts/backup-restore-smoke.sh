#!/usr/bin/env bash
# Backup and restore smoke test (NFR-007, 08 §3 Evidence): a throwaway compose project with one case
# and one evidence file is backed up, damaged (a blob deleted, a case added), restored, and checked.
# Uses its own restic repository and password file, never the real ones. Like scripts/e2e-smoke.sh
# it publishes port 8080, so stop the main stack first.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
export COMPOSE_PROJECT="heimdall-restore-test"
work="$(mktemp -d "$root/.backup-stage.smoke.XXXXXX")"
export HEIMDALL_BACKUP_REPO="$work/repo" HEIMDALL_BACKUP_PASSWORD_FILE="$work/password"
# Builds images of its own, never over the downloaded ones deploy/.env may name (10-runbook §4).
export HEIMDALL_IMAGE_PREFIX="" HEIMDALL_IMAGE_TAG="dev" HEIMDALL_IMAGE_POLICY="build"
compose=(docker compose -p "$COMPOSE_PROJECT" -f "$root/deploy/docker-compose.yml")
cleanup() {
  "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  # restic writes the repository as root inside the VM; remove it from a container too.
  docker run --rm --entrypoint sh -v "$work:/w" restic/restic:0.19.1 -c 'rm -rf /w/repo' >/dev/null 2>&1 || true
  rm -rf "$work"
  $owns_restored_env && rm -f "$root/deploy/.env.restored"
}
fail() { echo "FAIL: $*" >&2; exit 1; }
owns_restored_env=false
[[ ! -e "$root/deploy/.env.restored" ]] || fail "move deploy/.env.restored out of the way first"
owns_restored_env=true
trap cleanup EXIT
"${compose[@]}" up -d --build --wait

password="$(openssl rand -hex 16)"
seeded="$(printf '%s\n%s\n' "$password" "$password" |
  "${compose[@]}" exec -T api heimdall create-operator --username restore-test 2>/dev/null)"
secret="$(sed -n 's/^ *secret: *//p' <<<"$seeded")"
[[ -n "$secret" ]] || fail "could not seed the operator"
# The current TOTP code (RFC 6238: SHA-1, 30 s, 6 digits); the secret goes in on stdin.
code="$(python3 -c '
import base64, hashlib, hmac, struct, sys, time
key = base64.b32decode(sys.stdin.read().strip())
digest = hmac.new(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
at = digest[-1] & 15
number = struct.unpack(">I", digest[at:at + 4])[0] & 0x7FFFFFFF
print(f"{number % 10**6:06d}")
' <<<"$secret")"

base="http://127.0.0.1:8080/api"
jar="$work/cookies"
csrf="$(curl -sf -c "$jar" -H 'Content-Type: application/json' "$base/auth/login" \
  -d "{\"username\":\"restore-test\",\"password\":\"$password\",\"totp\":\"$code\"}" |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["csrf_token"])')"
api() { curl -sf -b "$jar" -H "X-CSRF-Token: $csrf" "$@"; }
json() { python3 -c "import json,sys; print(json.load(sys.stdin)$1)"; }

case_id="$(api -H 'Content-Type: application/json' "$base/cases" -d '{"title":"Backed up"}' | json '["id"]')"
printf 'evidence for the restore test\n' >"$work/file.txt"
sha="$(api -F "file=@$work/file.txt;type=text/plain" "$base/cases/$case_id/evidence" | json '["sha256"]')"

"$root/scripts/backup.sh"

# Damage: lose the blob and add a case that is not in the backup.
"${compose[@]}" exec -T -u 0 api sh -c "rm /evidence/sha256/${sha:0:2}/${sha:2:2}/$sha"
"${compose[@]}" exec -T api heimdall verify --all >/dev/null && fail "verify passed with a missing blob"
api -H 'Content-Type: application/json' "$base/cases" -d '{"title":"After backup"}' >/dev/null

"$root/scripts/restore.sh" latest --yes

titles="$(api "$base/cases" | json '["items"]' )"
[[ "$titles" == *"Backed up"* && "$titles" != *"After backup"* ]] || fail "cases after restore: $titles"
verified="$("${compose[@]}" exec -T api heimdall verify --all)" || fail "verify failed after restore"
grep -q "^ok   $sha" <<<"$verified" || fail "blob $sha not restored: $verified"
[[ -f "$root/deploy/.env.restored" ]] || fail "deploy/.env.restored missing"
echo "backup/restore smoke passed"
