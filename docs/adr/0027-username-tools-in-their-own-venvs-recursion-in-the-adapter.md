# 0027 — Username tools run from their own venvs, and the adapter does the recursion

- **Status:** Proposed
- **Date:** 2026-10-12
- **Related requirements:** INV-001, INV-002, NFR-012; 04 §6, 06 §2 and §9, 03 §2.2

## Context
`inv_username` runs Maigret (primary) and Sherlock (secondary) and merges their hits by platform (04 §6). Three things had to be settled. Both are Python programs with their own pins (aiohttp, requests, pandas, curl_cffi) that aren't the app's, and yt-dlp, the one tool installed so far, lives in the app's own `uv.lock`. Maigret's recursive mode follows every identifier it finds until none is left, while INV-002 asks for a depth (default 1, max 3), and a hop can name many identifiers. And a profile's links have to reach the graph without piling up a new relationship entity each time a sweep runs again.

## Decision
- **Each tool gets its own venv** (`/opt/tools/maigret`, `/opt/tools/sherlock`, linked into `/usr/local/bin`), installed in the image's build stage from a hash-locked requirements file (`deploy/images/tools/<tool>.txt`, compiled with `uv pip compile --universal --generate-hashes`; `scripts/update_tools.sh maigret|sherlock` bumps it). The adapter calls them as subprocesses with `core.egress.tool_env` and the route's proxy, like every tool adapter.
- **Offline-first site lists.** Maigret runs with `--no-autoupdate` and Sherlock with `--local`, so the sites checked are the ones in the pinned release, and a version bump is the only way the list changes.
- **Recursion in the adapter.** Maigret runs with `--no-recursion`, once per identifier (through `--input-file`, always typed, e.g. `vk_id:12345678`). After each hop the adapter queues the usernames and IDs that hop's profiles named (`ids_usernames` in Maigret's report), up to `depth` hops and `max_identifiers` searches per run. Sherlock runs for the username-type identifiers only.
- **One platform name.** A Sherlock site is renamed to the Maigret site of the same name (ignoring case) or the same profile URL pattern, from `platforms.json`, generated from both tools' bundled site lists by `scripts/username_platforms.py`. A `UserAccount`'s strong identifier, (service, username), is then the same whichever tool found it.
- **Profile links as `HdProfileLink`.** A new interval schema (`account` UserAccount → `page` HdWebResult) with the strong identifier (account, page), so the same link from a later sweep lands on the same entity.

## Alternatives considered
- **The tools in the app's `uv.lock`, like yt-dlp:** one environment, but every bump of either tool would move shared libraries under the API and workers, and the two tools pin their shared libraries (requests, certifi, urllib3) independently of the app.
- **Maigret's own recursion:** fewer tool starts, but no depth limit, so one prolific profile can turn a sweep into hours of checks; the run timeout would cut it off mid-hop with no say in what got searched.
- **`UnknownLink` for profile links:** an FtM core schema, but it has no strong identifier, so every re-run would add another link entity; giving it one would also change how AI-proposed links (M2.7) merge.

## Consequences
- The backend image grows by about 300 MB: Maigret's venv is about 190 MB and Sherlock's about 125 MB, most of it pandas and numpy for an Excel export Heimdall never asks for.
- A tool start per identifier costs a second or two each; a depth-3 run with 15 identifiers spends about half a minute starting tools, against minutes of site checks.
- Sherlock still asks the GitHub API for a newer release each time it starts. The request goes through the run's route and fails harmlessly when blocked.
- Platform names in `platforms.json` must be regenerated after either tool's bump, or new Sherlock-only sites keep Sherlock's name until then.
