#!/usr/bin/env bash
# M0 e2e smoke (docs/08-test-plan.md §4): a throwaway compose stack, a seeded operator, Playwright.
# Needs deploy/.env (see docs/10-runbook.md). Uses its own compose project and removes its volumes.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# Builds images of its own, never over the downloaded ones deploy/.env may name (10-runbook §4).
export HEIMDALL_IMAGE_PREFIX="" HEIMDALL_IMAGE_TAG="dev" HEIMDALL_IMAGE_POLICY="build"
compose=(docker compose -p heimdall-e2e -f "$root/deploy/docker-compose.yml")
cleanup() { "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true; }
trap cleanup EXIT

"${compose[@]}" up -d --build --wait

user="e2e-operator"
password="$(openssl rand -hex 16)"
# getpass falls back to stdin without a TTY; the password is asked for twice.
seeded="$(printf '%s\n%s\n' "$password" "$password" |
  "${compose[@]}" exec -T api heimdall create-operator --username "$user" 2>/dev/null)"
secret="$(sed -n 's/^ *secret: *//p' <<<"$seeded")"
[[ -n "$secret" ]] || { echo "could not seed the operator" >&2; exit 1; }

cd "$root/frontend"
HEIMDALL_E2E_USER="$user" HEIMDALL_E2E_PASSWORD="$password" HEIMDALL_E2E_TOTP_SECRET="$secret" \
  npx playwright test "$@"
