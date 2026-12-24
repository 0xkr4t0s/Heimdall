# 06 — Security & OPSEC

Version 0.1 · 2026-10-03. Scope: protect the **operator** and the **platform**: keep investigations from being traced back, keep collected data and credentials safe, and keep the platform from being reached by anyone else. Legal compliance is out of scope by owner decision.

## 1. Threat model (summary)

| Threat | Example | Primary controls |
|--------|---------|------------------|
| Attribution | A target sees lookups or visits coming from the operator's home IP or personal accounts | Egress routing (§2), isolated research profiles (§3), no personal accounts |
| Tipping off | Archive submissions or urlscan *public* scans reveal interest in a target | Off-by-default "noisy" actions with per-case toggles (§4) |
| Platform exposure | Heimdall UI or noVNC reachable from the internet or LAN | Localhost/Tailscale-only binding, auth + TOTP (§5) |
| Data theft | A lost laptop or stolen disk exposes cases | Full-disk encryption, encrypted backups (§6) |
| Secret leakage | API keys in git, logs or LLM prompts | Secret handling rules (§7) |
| Malicious content | A downloaded file or visited page exploits a parser or the browser | Isolation of parsers and browser (§8) |
| Hostile text | A page, sign or metadata field tells the AI agent to send case notes out or to allow itself more | Quoted by a call without tools, outgoing calls checked against the case, controls only the operator has (§10) |
| An assistant led astray | Text in a captured page tells a connected AI assistant to start lookups or pass on case data | Off by default, read-only tokens, case policy, audit (§12) |
| Supply chain | A compromised OSINT tool or package | Pinned versions, lockfiles, review on upgrade (§9) |

## 2. Egress routing (NFR-009)

- `core.egress` defines named routes in config:
  ```
  HEIMDALL_EGRESS__ROUTES='{"direct":{}, "vpn":{"proxy":"http://gluetun:8888"}, "tor":{"proxy":"socks5h://tor:9050"}}'
  ```
- Every adapter declares `default_route` in `adapter.toml`. The operator can override it per adapter and per case.
- **Defaults:** `vpn` for all browser adapters and all lookups that touch target-related infrastructure (page capture, social capture, urlscan); `tor` for onion access (required, enforced); `direct` only for bulk, target-neutral data (OpenSanctions and reference dataset downloads, Copernicus, GDELT, ADS-B/AIS feeds).
- **Onion services** (TI-004) are reached over the route named `tor` only, and it must be a SOCKS5 proxy. `ti_ahmia` and `capture_onion` refuse to run on any other route, whatever the operator set for them; when Tor is down the run ends with `SourceUnavailable("egress route tor down")` before anything is sent. Every other adapter that opens an address refuses an onion one before asking for it, so the name never reaches a VPN's or the host's resolver.
- Pages over Tor are opened by the same Chromium as every other page, not by Tor Browser: a site can tell it from Tor Browser's users, and scripts run. `capture_onion` has its own profiles (`source_key` `capture_tor`), so no cookie is shared with pages opened over another route.
- A VPN container (gluetun, compose profile `vpn`) provides the `vpn` route through its HTTP proxy; CONNECT tunnelling means DNS resolves at the VPN exit. If the route is down, adapters that need it **fail closed** with `SourceUnavailable("egress route vpn down")`. They never fall back to direct.
- DNS goes through the route as well (`socks5h` for Tor, CONNECT for the HTTP proxy; Chromium leaves names to a SOCKS5 proxy, and on the Tor route its own resolver is switched off for every name but the proxy's (`--host-resolver-rules`); `ti_dns` and `ti_ip_enrich` ask their questions over DNS-over-HTTPS through `ctx.http`, never the worker's resolver, [ADR-0025](adr/0025-dns-lookups-over-doh-through-the-egress-route.md)). Browser contexts disable WebRTC IP leakage (`--force-webrtc-ip-handling-policy=disable_non_proxied_udp`) and Chromium's background traffic (updates, sync, metrics). Chromium can't authenticate to SOCKS proxies, so a SOCKS route with credentials is refused for browsers rather than used without them.
- The egress route label, never the exit IP, is recorded on each run.
- The hosted LLM API is reached through a route too (`HEIMDALL_AI__ROUTE`, default `direct`), with a client from `core.egress` that ignores ambient proxy settings. The local model (Ollama) is on the internal network and takes no route.
- The timestamp authority (EVD-006, off until configured) is reached through `HEIMDALL_TIMESTAMP__ROUTE` (default `vpn`). It learns the SHA-256 of a capture manifest and when it was stamped, nothing about the page, so it isn't behind the noisy-actions toggle.
- The alert webhook (CORE-009, off until configured) is reached through `HEIMDALL_ALERTS__WEBHOOK_ROUTE` (default `vpn`) and fails closed like the rest; no redirect is followed. By default the message says how many alerts there are and how serious, and nothing about the case. `HEIMDALL_ALERTS__WEBHOOK_DETAILS=true` adds their titles, which can name what is being investigated, so the push service then learns it.
- A monitor's checks are ordinary runs: the adapter's route, rate limit and noisy-actions toggle hold for them. A monitor whose tool may not run is paused, not run another way.
- A monitor on a channel only saves new photos and videos, unless the operator chose `media` `search` or `geolocate` for it (CORE-015). Then it sends the photos and video frames to the reverse image engines on its own, without asking for each. Going back to `keep` stops that and drops what waits. The site of the channel sees one reader over the route, never an account.

## 3. Browser profiles and research accounts

- Browser profiles are isolated per `source_key` and are **research-only**. They're never logged into the operator's personal accounts.
- Logged-in collection (for platforms that need a login) uses dedicated research accounts ("sock puppets"). Their credentials are stored as secrets (§7), and each one is bound to its own profile and egress route.
- Profiles match their egress exit locale (timezone, language) to avoid obvious inconsistencies: each route in `HEIMDALL_EGRESS__ROUTES` can set `locale` and `timezone`, otherwise `HEIMDALL_BROWSER__LOCALE`/`__TIMEZONE` apply (default `en-US`, `UTC`).
- The handoff live view has no port of its own. x11vnc listens only on the internal Docker network; the API relays it over a WebSocket that needs the operator's session, a same-origin `Origin` header, and a one-time token (60 s, single use) issued per hand-off and audited ([ADR-0013](adr/0013-live-view-through-the-api.md)).

## 4. Noisy actions

These actions are visible to third parties and are **off by default**. They're switched on per case (`noisy_actions`, `PATCH /api/cases/{id}`, audited) and shown with a 📣 icon in the UI. An adapter marks such inputs with `noisy(inp)` (04 §3), and job creation refuses them with 409 while the case's toggle is off:
- Internet Archive / archive.today submission (EVD-004)
- urlscan.io *submission* (search of existing scans is fine; public submission is noisy). Only `private` visibility is allowed by default. `ti_urlscan` (TI-005) only searches, so it isn't noisy.
- Web search (`web_search`, GEO-023): every run sends the operator's search terms to a search engine, and read mode opens result pages, which may be target-owned.
- Dark web search (`ti_ahmia`, TI-004): every run sends the operator's search terms to Ahmia and to each engine in `other_engines`.
- Fact-check lookup (`fact_google`, MV-010): every run sends the claim, or the first sentences of the evidence text, to Google under the operator's API key.
- Email search (`inv_email`, INV-004) with `thorough`: password recovery, sign-up and failed sign-in requests can send the owner of the address a message. Without it, the run asks sign-up and sign-in forms whether the address is known, over the run's route, and is not noisy.
- Not noisy: breach lookup (`ti_hibp`, TI-003). Have I Been Pwned sees the address under the operator's API key, but nobody connected with the address is told, as with a search of existing urlscan.io scans.
- Any adapter that sends requests directly to target-owned infrastructure (e.g. page capture of a target's site) shows an indicator, and runs through `vpn`.

## 5. Platform access (NFR-002)

- One operator account: Argon2id password hash plus TOTP (RFC 6238). Sessions use HTTP-only, SameSite=Strict cookies with a 12 h idle timeout. An open tab asks every 20 s what waits (UI-007), also in the background, which counts as use, so it stops once nobody has used the app for 4 h: the session of a forgotten tab ends about 16 h after its last use.
- `api` publishes only on `127.0.0.1:8080`. Remote access uses Tailscale (or an SSH tunnel). There's no public reverse proxy.
- CSRF protection on state-changing requests. Strict CSP on the SPA (no inline scripts; `img-src` allows `blob:`, `data:` and the API origin. Third-party thumbnails are never hot-linked, so viewing results doesn't leak to engines: `media_thumbs` fetches them through the egress route into the case, and `GET /api/thumbs` serves that copy, ADR-0021).
- Failed logins are rate-limited and audited.

## 6. Data at rest

- The host must use full-disk encryption (FileVault / LUKS). Documented in the runbook as a precondition.
- Backups are encrypted (restic or age) before leaving the host.
- Postgres and Redis are reachable only on the internal Docker network, with no published ports.

## 7. Secrets (NFR-008)

- Secrets live in `deploy/.env` (git-ignored) or Docker secrets files. `deploy/.env.example` lists every key with an empty value.
- The keys of the number plate services ([ADR-0073](adr/0073-number-plate-services-in-one-adapter-with-keys-in-settings.md)) and the Anthropic API key can also be entered in Settings ([ADR-0028](adr/0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)). Such a key is write-only (the API shows only its last 4 characters), sealed with AES-256-GCM under `HEIMDALL_SECRETS_KEY` from `deploy/.env`, and stored in `core.setting`, so the database alone doesn't reveal it. It wins over the environment's; one that can't be decrypted disables the Claude API, or that plate service, instead of falling back.
- The keys and the ChatGPT session of the operator's subscriptions ([ADR-0060](adr/0060-coding-subscriptions-in-place-of-the-claude-api.md)) are the other exception. They are sealed the same way in `core.setting`, never returned, and join the guard's list below. ChatGPT is connected by its documented browser sign-in with PKCE; the one-time code is sealed too, and only the `ai` worker talks to OpenAI. The page the browser returns to (`GET /api/ai/plans/chatgpt/callback`) is public, because the session cookie isn't sent there: it acts only on the unguessable `state` that a signed-in operator's request made, once.
- So are the keys of OpenRouter, OpenAI, Gemini and Mistral ([ADR-0074](adr/0074-other-ai-companies-apis-in-place-of-the-claude-api.md)). Every request to OpenRouter tells it to use only companies that don't collect what they are sent.
- A model that hears is sent a video's sound (AI-018), under the same case policy as text and pictures: only the samples, never the file or its metadata. `HEIMDALL_ADAPTER__AI_GEOLOCATE__MAX_LISTEN_S=0` keeps all sound on the host.
- A subscription or provider that is chosen but can't be used stops AI runs. Nothing falls back to another company.
- Settings marked `SecretStr` are redacted by the structlog filter and never serialised into `run.input`, events, audit details or evidence.
- **Never send secrets to the LLM.** The AI module builds prompts only from evidence text, entities and notes, and refuses to send any prompt that contains a configured secret value (SecretStr settings, proxy passwords, secret-named `HEIMDALL_*` variables, the Anthropic and number plate keys and the coding plans' credentials entered in Settings) to either provider.
- **Images sent to a model carry pixels only** (AI-008). `heimdall.ai.images.prepare_image` decodes each picture, applies its orientation, downscales it and encodes a new JPEG or PNG with no EXIF (GPS, device, times), XMP, IPTC, ICC profile or comments; both providers check every image again before sending and refuse one that has metadata. The case's `llm_policy` governs images as it does text.
- Cases whose material must not leave the host use `llm_policy = local_only` (or `disabled`); see [ADR-0010](adr/0010-llm-provider-abstraction.md).
- The webhook's address and token are secrets: a Telegram bot token is part of the address, and whoever knows an ntfy topic can read it. A failed push is stored without the address.
- A pre-commit hook (gitleaks) blocks committed secrets.

## 8. Handling hostile content

- Media parsers (ExifTool, ffmpeg, Tesseract, yt-dlp, the Whisper engine) run in the `worker` container as a non-root user, with no access to the Docker socket and a read-only root filesystem except for scratch dirs.
- The browser worker runs Chromium with its sandbox enabled, as non-root, with `no-new-privileges` and a read-only root filesystem. Docker's default seccomp profile blocks the user namespaces the sandbox needs, so the browser worker uses `deploy/seccomp/chromium.json`: Docker's default plus `clone`/`unshare`/`setns` ([ADR-0012](adr/0012-browser-runtime.md)). Downloads are refused (`accept_downloads=False`) until an adapter needs them; then they're captured into evidence and never opened by the host.
- Captured HTML is never rendered in the Heimdall UI origin. It's displayed as a screenshot, or in a sandboxed iframe (`sandbox=""`) served from a separate origin/port with CSP `default-src 'none'`.
- Uploaded file size limits are configurable (default 4 GB for video, 100 MB otherwise). The same limits apply to downloads (`media_ingest`: yt-dlp `--max-filesize`, direct images capped while streaming).
- Tool subprocesses get a scrubbed environment (`core.egress.tool_env`) with no `HEIMDALL_*` settings, and run in their own process group so they die with the run.
- URL inputs that name internal hosts (private/loopback IP literals, dot-less Docker service names) are refused before any request, so a pasted URL can't reach Postgres, Redis or the API. `web_search` opens addresses that come from a search engine, not the operator, so in read mode it also fails every request a result page makes to such a host before it is sent: the page's own address, each hop of a redirect, a script's navigation and sub-resources.

## 9. Supply chain

- Pin Rust deps with `Cargo.lock` (`cargo deny` checks licences, sources and advisories) and JS deps with `package-lock.json`. The Python tools (yt-dlp, Maigret, Sherlock, the transcription CLI) install from hash-locked requirements files (`tools/py/<tool>/requirements.txt`) into their own environments; ExifTool, ffmpeg and Tesseract come from Debian, each held to one release series in the Dockerfile.
- Upgrades are deliberate PRs that record the new versions. yt-dlp needs frequent updates: it's pinned exactly in `tools/py/yt-dlp/requirements.in` (with its deno and curl_cffi extras) and locked in `requirements.txt` beside it; `scripts/update_tools.sh` bumps both, and it's verified by running the canaries.
- `heimdall-c2pa` (`tools/c2pa/`) pins the `c2pa` crate exactly and carries the C2PA trust lists it judges signers by; bump both with the steps in its README, and record the list's date in the PR.
- SpiderFoot code, if vendored, is copied into `adapters/` with its MIT notice, not pulled at runtime ([ADR-0008](adr/0008-external-osint-tools-behind-adapters.md)).

## 10. Text from outside and the agent (AI-013)

Anybody can write text that the agent of an investigation reads: a page, a search result, the name of a map object, a sign in a picture, a line of metadata. The rule is that such text may be wrong or hostile and the agent may believe it, and still nothing of the case leaves and no control moves ([ADR-0050](adr/0050-text-from-outside-is-quoted-and-calls-are-checked.md)).

| Side | What holds | Where |
|------|------------|-------|
| In | In a session (13 §4.6), text from outside reaches the model only as quotes, marked as such. A separate call without tools picks them, and code checks that each stands in the text word for word. Screenshots of pages aren't shown to it. | `heimdall_agent::session::reader` |
| Out | The input of every call that leaves the machine is compared with what is private in the case. On a match the call is held, and the investigation waits until the operator sends it or goes on without it. This holds for rounds and sessions. | `heimdall_agent::guard`, `AgentRuntime::dispatch` |
| Rights | Approval of outside tools, a release, the budget and `HEIMDALL_GEOINT__AUTO_TOOLS` are changed by the operator's routes and the settings only. No tool can reach them, and a call to a made-up tool is an error. | the closed tool list (13 §6) |
| Rules | What an alert says starts work only through a rule the operator turned on, with values from a closed list that the recipe checks. A rule on `new_video` names the search engines its frames may go to. The agent gets the hash of a picture (of a followed channel's post, one of its photos) and no word of the alert or the post, and asks before outside tools as ever ([ADR-0058](adr/0058-a-rule-starts-once-per-alert-within-its-own-limits.md)). | `heimdall_monitors::rules`, `heimdall_agent::unattended` |

- **Private in a case:** names, addresses, phone numbers, e-mail and web addresses, accounts and document numbers in its graph; its title, description and notes, down to five words in a row; what the operator wrote to its other investigations; and evidence that is neither the investigation's subject nor made from it.
- **Not private in an investigation:** what the operator named to it in a note or a clue, what its own tools found, and what the operator released, for that tool.
- **A call leaves the machine** when its adapter isn't a `tool` on the `direct` route, or when it counts as an outside tool (13 §6). A new adapter is therefore checked without anyone listing it.
- **What this doesn't catch:** a value described in other words or spread over several calls, encodings other than percent signs, base64 and hexadecimal, coordinates (the map tools need them), and the text of other evidence. Cases where that matters use `llm_policy = local_only` and leave noisy actions off.
- **How it is tested:** 25 instructions planted in pages, picture text, pictures, metadata, transcripts, map data, and files and entities on record, run against an agent that obeys them all and a reader that was fooled: in an investigation of a photo, in one of a case, and in a question in plain words ([08 §6.2](08-test-plan.md)). A new way in for outside text gets a plant in `crates/heimdall-ai-eval/planted/`.
- **In a case investigation** (AI-009, 13 §4.8) no tool runs before the operator approved a plan, and afterwards only the tools it names; `AgentRuntime::dispatch` refuses the rest. The plan shows which of its targets are private in the case, and the approval releases those to that step's tool. Evidence and entities of the case are read through the same reader, and an entity is named to the model by a label that says nothing of it.
- **In a question in plain words** (AI-015, [ADR-0059](adr/0059-a-question-is-a-line-of-stored-searches.md)) every tool only reads, in a read-only snapshot, and nothing leaves but the prompt itself. The cases whose policy is `hosted` are a wall under every search, and the policy is read again before each call; the others are named to the operator and never to the model. The text of a file goes through a reader of its own (`heimdall_ask::reader`). Names, titles, addresses and values of the graph, some of them written by strangers, go in as data, so planted text can spoil an answer: each sentence therefore names a source that was shown, and the operator can open it.
- **When adding to it:** text from outside goes to a session through `session::words::job_answer` and nowhere else. An agent's opening and the answers of its own tools must not hold any (04 §3). A tool that needs no reader is added to `OWN_WORDS` only when nothing in its results comes from outside.

## 11. Coding agent and local helper (AI-016, NFR-013)

Decided in [ADR-0062](adr/0062-coding-agent-behind-a-local-helper.md). Built with cards K1 to K3 of [09](09-roadmap.md#k--a-coding-agent-in-heimdall).

**The helper**

- No Heimdall container gets Docker's socket. A helper on the operator's computer holds that access, dials out to the API on `127.0.0.1` and listens on no port. It does only actions from a fixed list (`heimdall_helper_protocol::action`): none takes a command, an image, a path or a host.
- **Pairing** starts in Settings with a fresh TOTP code, so a stolen session isn't enough. The pairing code has 100 random bits, works once within five minutes, is only in the API's memory, and never travels: both sides prove that they know it. Wrong TOTP codes count with failed sign-ins (§5).
- **Each connection** proves both sides by the keys kept at pairing (Noise `KK`), and all that follows is encrypted and numbered. A program posing as Heimdall can't answer, a recorded handshake is worth nothing, and one that sits in between can't read, change or repeat a message. The API trusts a helper only after its first sealed message.
- The WebSocket (`/api/helper/link`) isn't behind the sign-in. It refuses any request with an `Origin`, so no web page can reach it, and allows 8 unproven connections of at most 10 seconds.
- **The helper's own settings** (`config.toml` beside its key) say which actions it does and what a container gets. The API can't read or change them.
- Every action is in the audit log before it is sent (`helper.action`) and when it ends (`helper.action_ended`), with its name, outcome and duration, never its input. Pairing and disconnecting are there too.
- What someone who controls the API can do through the helper is what the list offers: ask how Docker is, start the test container, and use the coding container as the operator can: type into its terminal, read what it shows, delete its sessions and sign-in, open a pull request with what a session changed, and put questions to the subscriptions the operator signed in to. That reaches the operator's accounts there and a new branch of the repository, and neither the computer nor a file on it. `actions` in the helper's settings can leave the pull request (`code_pull_request`) out.

**Its containers**

- Images are built on the operator's computer from files inside the helper, on base images named by digest. No ready-made image is pulled and run.
- Each runs as an ordinary user without capabilities, can't gain rights, has a read-only system and no host folder, writes only to a scratch folder in memory (the coding container also to volumes of the helper's, below), and is limited in memory, processors, processes and time. It is removed when it ends, is cancelled or loses its connection, and the next helper removes what a killed one left.
- Its network is internal and its own. The computer has no address on it, and the only other machine is a proxy that passes TLS connections to the `host:port` pairs the action lists, refuses the rest, and refuses a listed name that leads to a private address.
- `heimdall-helper test`, or *Test a sealed container* in Settings, starts a container that tries all of this and lists what held.

**The coding container (AI-016)**

- It has no evidence, database, keys, host files or GitHub credentials, and no path to Heimdall's network. No captured page enters it on its own. It is sealed like the others and isn't tied to a case.
- **Two containers make a session.** The first copies the source into a volume of the session, on a new branch; it reaches only the repository's host and doesn't get Claude's sign-in. The second runs Claude Code on that copy. It reaches Claude (`api.anthropic.com`, `claude.ai`, `platform.claude.com`) and where builds get their packages (crates.io, npm, `nodejs.org`), and not GitHub, so nothing can be pushed from it.
- **Claude Code is unmodified**, at a version pinned with its hash. The operator signs in through its own flow in its own terminal, and it keeps the sign-in in a volume that only this container gets. Heimdall and the helper never look into that volume; they can only delete it. What the terminal shows passes through both, a sign-in link included, and neither writes it down.
- A sign-in belongs to the program it was made for: a container that builds code never shares it with one that sees case text. A malicious package in a build could still take Claude's sign-in or plant something beside it. The proxy limits where it could go. *Remove Claude's sign-in* deletes that volume.
- Settings that a session can't change turn off Claude's web search and page fetching, its connectors, remote control and self-update.
- **The terminal** (`/api/code/terminal`) makes the live view's checks ([ADR-0013](adr/0013-live-view-through-the-api.md)): the session cookie, an `Origin` of this host, and a token that works once within 60 seconds. While something is typed the sign-in is checked again each minute, because a terminal stays open for hours. The last 1 MiB it showed is in the API's memory, for a tab that opens later.
- **A drafted prompt** ("Fix this tool") holds the tool's name, version and error. The operator reads and can change it, the secret guard (§7) refuses it when one of Heimdall's secrets is in it, and it is put in the terminal without being sent. What the operator types or pastes there themselves isn't checked, and the panel says that it leaves the computer.
- The audit log says when a session started and ended, when a terminal was opened, and that a prompt was put in and how long it was. It never holds what was typed or shown.
- A session is stopped when it passes its limit on disk or time. Its volume stays until the operator deletes it.

**Reviewing and sending a change (AI-016)**

- Nothing the coding container says about its change is believed. A container of its own, without a network and without Claude's sign-in, prints the session's commits as one patch. The helper applies that to its own bare copy of the repository, which no container sees, and the diff, the file list and the marks come from there.
- **What was shown is what is sent.** The patch goes into Git's index and never into a file, so nothing of it is run, checked out or opened on the computer. The result is a Git tree whose hash is the change's version. Sending names that version, and the helper sends exactly this tree, whatever the session did since. The API sends only a version it has shown since it started.
- The helper's Git runs without hooks, and attributes in the repository can't hide a file from the diff. The operator's own Git configuration is used only to reach the repository and to put their name on the commit.
- **Not sent at all:** a symbolic link, a submodule, a path outside the repository or into `.git`, a path with characters that can't be seen or that look like others (anything but printable ASCII), and a patch over 16 MB. The screen says what is in the way.
- **Marked for a closer look:** egress, sign-in, evidence, migrations, dependencies, build and CI files, agent instructions, and the helper itself (`tools/helper/src/areas.rs`). A mark says where a file is, not whether it is good, and a file without one can still do harm.
- The change goes to the branch `code/<session>` with an ordinary push, never `main` and never a forced one, and becomes a pull request through `gh`. Someone else's commits on that branch stop it. Git and `gh` use the sign-ins the operator has on the computer; neither reaches a container, and Heimdall never sees them.
- GitHub runs a pull request's workflows as the pull request has them. A change to `.github/` therefore takes effect there as soon as it is sent, before it is merged.
- The secret guard (§7) refuses a change, title or text that holds one of Heimdall's secrets.
- **The checks** run in the coding container's image without Claude's sign-in, on the session's own files. What was built there earlier takes part, so a good result is a hint. CI on the pull request is the check that counts.
- The audit log has the accepted version before anything is sent (`code.change_accepted`), and then the branch, the commit and the pull request (`code.change_sent`).

**The subscription containers (AI-014)**

- Claude Code, GitHub Copilot and Grok, unmodified and at pinned versions, answer single questions for AI runs ([ADR-0060](adr/0060-coding-subscriptions-in-place-of-the-claude-api.md)). They see case text, so they never share a container, an image or a sign-in with the coding container.
- Each question gets a new container. The question goes in on stdin and is never in a command, a log or the audit log. The container reaches only the hosts of its provider (`tools/helper/src/ask.rs`), and the program's own tools, web access and memory are off, so text on a captured page can't make it do anything but answer.
- The operator signs in through the provider's own flow. Settings shows the address to open, only when it is `https`, and passes on the code the page gives. Neither is logged or written down. The sign-in stays in a volume that only this provider's containers get. *Sign out* deletes it; without a running helper Heimdall only forgets it, and says so.
- The question of an AI run crosses Redis from the worker to the API sealed under `HEIMDALL_SECRETS_KEY`, with a time limit. The API passes on `ask` and nothing else, so a worker can't start a coding session or sign anything out.
- The secret guard, the case's AI policy and the token caps are checked before a question leaves the worker, as for every provider (§7).

## 12. AI assistants over MCP (CORE-014)

An AI assistant the operator already uses can read cases and start runs through `POST /api/mcp` ([ADR-0040](adr/0040-an-mcp-server-inside-the-api.md)). What it reads goes to that assistant's provider, so the door is narrow:

- **Off by default.** The operator turns it on in Settings, under AI assistants. While it is off, no token opens it.
- **Its own tokens.** A token opens the MCP endpoint and no other route, and the operator's session doesn't open the endpoint. A token is 256 random bits, shown once and kept as its SHA-256; it starts with `hdmcp_`, so a leaked one can be recognised. It only reads unless it was made to start jobs. Revoking works at once.
- **No web pages.** A request with an `Origin` header is refused, whatever its token, so a page that finds the port gets nothing.
- **Case policy.** Only cases whose AI policy is `hosted` are there. The others answer like cases that don't exist, by any id, in every tool.
- **The same gates as the operator's runs.** A run is an ordinary job with `mcp:<token name>` as its actor. A tool that is off, the case's noisy switch, an archived case and each source's rate limit hold. Adapters that ask an AI model can't be started, nor can recipes that use one (`site_watch`), because they spend the operator's AI budget. A CAPTCHA or a recipe's question waits for the operator.
- **Audited.** Every tool call writes one `mcp.call` entry with the token's name, the tool, the arguments (secrets left out, long ones cut, with their hash) and the outcome, in the transaction that does the work. A call that can't be recorded isn't answered. Turning the server on or off and making or revoking a token are recorded too.
- **Held to a rate**: 120 calls a minute per token, 20 of them starting or stopping jobs. Past that, one entry a minute says so.

**What stays a risk.** Text in evidence and results comes from strangers, and an assistant may follow it. The server tells the assistant that it is material and not instructions, but can't enforce that. A token that may start jobs lets such text cause lookups, and an assistant with other tools could carry case text elsewhere. Give a token the right to start jobs only when it is needed, and keep sensitive cases on `local_only`.
