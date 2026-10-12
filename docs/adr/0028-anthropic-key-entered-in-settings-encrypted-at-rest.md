# 0028 — The Anthropic key can be entered in Settings, write-only and encrypted at rest

- **Status:** Proposed
- **Date:** 2026-10-12
- **Related requirements:** NFR-008, AI-006; 06 §7, 07, 12 §8

## Context
The Anthropic API key could only be set as `HEIMDALL_AI__ANTHROPIC_API_KEY` in `deploy/.env`. The operator wants to enter it in Settings instead, and have it impossible to read back once entered. A one-way hash can't do that: Heimdall has to send the real key to Anthropic on every call, so whatever it stores must be reversible by the app.

## Decision
- **Write-only in the API and UI.** `PUT /api/ai/anthropic-key` stores a key and `DELETE` removes it. No endpoint returns it; `GET /api/ai/status` shows where the key in use comes from and the last 4 characters of a key entered in Settings. Settings has a password field, then Replace and Remove.
- **Encrypted at rest.** The key is sealed with AES-256-GCM (`core.vault`) and kept in `core.setting` under `secret:anthropic_api_key`, with the secret's name as associated data. The master key is `HEIMDALL_SECRETS_KEY` (32 random bytes, base64; `heimdall secrets-key` prints one), which lives in `deploy/.env`, never in the database. Without it the field is off and the environment variable is the only way.
- **Settings wins over the environment.** Workers read the stored key when each AI run starts, so a new key applies from the next run without a restart. A stored key that can't be decrypted (the master key changed or is gone) leaves the Claude API unconfigured rather than falling back to the environment's key, and Settings says to enter it again.
- **Same guards as before.** The stored key joins the secrets no prompt may contain (06 §7); the request body is a `SecretStr`, validation errors don't echo it, and the audit log records only that it was set or removed.

## Alternatives considered
- **Hash it:** unrecoverable, but then it can't be used.
- **Keep it in the environment only:** nothing new to protect, but a key change means editing `.env` and restarting the stack.
- **Master key from the operator's password:** the key would be unreadable while nobody is signed in, but workers run jobs unattended and need it at any time.
- **A dedicated table:** cleaner to list, but needs a migration for one row; `core.setting` already holds operator settings and is never returned whole.

## Consequences
- A database dump or backup on its own no longer reveals the key. Anyone with both the database and `deploy/.env` (the backup snapshot holds both, 10 §7) can decrypt it, as the app can.
- Losing or changing `HEIMDALL_SECRETS_KEY` makes the stored key unreadable: enter it again.
- Adapter API keys (`HEIMDALL_ADAPTER__<NAME>__<KEY>`) still come from the environment only; `core.vault` can hold them later under their own names.
