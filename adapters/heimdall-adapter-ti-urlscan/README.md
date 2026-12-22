# heimdall-adapter-ti-urlscan

The adapter `ti_urlscan` (card W2.15, TI-005): past scans of a website from urlscan.io's search. It is
new in Rust; the Python reference has no such adapter.

**Search only.** The crate has one request, `GET /api/v1/search`. It never asks urlscan.io to scan
anything, and it opens neither the site nor urlscan's report or picture of it, so the site's owner
sees nothing. Runs are therefore not noisy (06 §4).

A run takes exactly one of:

| Input | What is searched |
|-------|------------------|
| `domain` | Scans submitted for, or ending on, the domain or any name under it. The pivot from `HdDomain` |
| `url` | Scans submitted for, or ending on, exactly this address, with or without its last slash. The pivot from any URL |

`max_age_days` and `max_results` (100, at most 1000, newest first) narrow it.

| Output | From |
|--------|------|
| `WebsiteScan` (run result) | Each scan: time, submitted and final address, title, HTTP status, IP address, network, server, tags, and links to urlscan's report and picture |
| `HdWebResult` | Each submitted address, `firstSeen` its earliest scan in the run |
| `HdDomain` | Each name in scope (the searched domain or the address's host, and names under it) |
| `HdIpAddress`, `HdResolvesTo` | The public IP address a name in scope was served from; the link's `date` holds the first and last scan that saw it |

A site a scan was redirected to is in the web result's `url`, not in the infrastructure.

When a later page of a search fails, the run ends with what it has and its message says it stopped
early. When urlscan.io limits how far back the account may search, the message says that too.

The key (`HEIMDALL_ADAPTER__TI_URLSCAN__API_KEY`) is sent in the `api-key` header, so it is in no URL
or capture. Without it the adapter is off. With a key, urlscan also returns the account's own unlisted
and private scans; `visibility` tells them apart.

| File | What it holds |
|------|---------------|
| `src/input.rs` | The input, its schema and the search query |
| `src/parse.rs` | Answers and refusals (pure) |
| `src/lib.rs` | The run |
| `tests/fixtures/` | Written by hand, see its `README.md` |

## Not checked live

With a key, run the canary
(`HEIMDALL_ADAPTER__TI_URLSCAN__API_KEY=… cargo test -p heimdall-adapter-ti-urlscan -- --ignored`),
then record real answers over the hand-written ones and check: the account's quota (urlscan.io shows
it to a signed-in user), that the endpoint answers without a redirect, that `page.url.keyword` finds
an address with capital letters or a long query, and how a wrong key and a used-up quota are answered
(401 and 429 are assumed).
