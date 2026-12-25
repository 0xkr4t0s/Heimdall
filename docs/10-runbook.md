# 10 — Runbook

Version 0.1 · 2026-10-03. Operating procedures for a running Heimdall instance. Commands assume the repo root. Update this file as procedures change; it's a living document.

## 1. Prerequisites

- Host: Linux or macOS, ≥16 GB RAM (32 GB if running local LLMs/Whisper), ≥200 GB free disk (evidence and positions grow).
- **Full-disk encryption on** (FileVault/LUKS); see [06 §6](06-security-opsec.md).
- Docker Engine / Docker Desktop with Compose v2. NTP time sync enabled (evidence timestamps depend on it).
- Optional: Tailscale for remote access; a VPN provider account for the `vpn` egress route (gluetun-compatible).

## 2. First-time setup

```bash
cp deploy/.env.example deploy/.env      # fill in values; leave unused API keys empty
docker compose -f deploy/docker-compose.yml up -d --build          # the `migrate` service applies migrations first; to download the images instead: §4
docker compose -f deploy/docker-compose.yml exec api heimdall create-operator   # prints the TOTP secret and otpauth URI
open http://127.0.0.1:8080
```
Then, in the UI under **Settings → Adapters**, check that the adapters you expect are enabled, then run the canaries from the checkout: `python3 scripts/run_canaries.py` (what the host needs: §3). Results show on the **Adapter health** page.

AI (optional, [ADR-0010](adr/0010-llm-provider-abstraction.md)): for the Claude API, either enter the key in Settings or set `HEIMDALL_AI__ANTHROPIC_API_KEY`. Entering it in Settings needs `HEIMDALL_SECRETS_KEY` in `deploy/.env` (`docker compose run --rm api heimdall secrets-key` prints one); the key is then stored encrypted and can only be replaced or removed, never shown ([ADR-0028](adr/0028-anthropic-key-entered-in-settings-encrypted-at-rest.md)). Keep `HEIMDALL_SECRETS_KEY`: without it, or with a different one, the stored key can't be read and has to be entered again. To run the AI eval from a checkout (`cargo run --release -p heimdall-cli -- ai-eval`) with the environment's key, read it without echoing so it stays out of shell history: `read -rsp 'Key: ' HEIMDALL_AI__ANTHROPIC_API_KEY && export HEIMDALL_AI__ANTHROPIC_API_KEY`. For a local model, run Ollama where the containers can reach it, pull the chat and embedding models (`ollama pull llama3.1:8b`, `ollama pull nomic-embed-text`, or whatever `HEIMDALL_AI__OLLAMA_MODEL` / `HEIMDALL_AI__OLLAMA_EMBED_MODEL` name), and set `HEIMDALL_AI__OLLAMA_URL`. Heimdall asks Ollama for a context of `HEIMDALL_AI__OLLAMA_NUM_CTX` tokens (default 32768, prompt and output together); case summaries and suggestions shrink their case file to fit, and a prompt that still wouldn't fit is refused rather than cut. Raise it if the machine has the memory for a larger context. For tasks that look at images (the geolocation workbench, AI-008) on `local_only` cases, also pull a vision model (e.g. `ollama pull qwen2.5vl:7b`) and set `HEIMDALL_AI__OLLAMA_VISION_MODEL`; without it those tasks fail with "not configured" on local cases, and nothing is sent. The default Claude model is `claude-opus-5-6` (`HEIMDALL_AI__MODEL`). It needs an Anthropic organization with 30-day data retention; one with zero data retention has to set `claude-opus-5-5`. To keep AI spend bounded (AI-011), set caps in Settings under AI, Spend caps: tokens or US dollars, per case and per day (the day runs from midnight UTC); dollars need the model's price per million tokens, entered beside them (4 and 20 for `claude-opus-5-6`; cache reads and writes need no price of their own). Prices are kept by model name, so after a change of model enter the new one's price, or a dollar cap refuses every AI run. Defaults can come from `HEIMDALL_AI__CAP_CASE_TOKENS`, `HEIMDALL_AI__CAP_DAY_TOKENS`, `HEIMDALL_AI__CAP_CASE_USD`, `HEIMDALL_AI__CAP_DAY_USD` and `HEIMDALL_AI__PRICES`; limits saved in Settings replace them whole. Token caps count the Claude API and a subscription; dollar caps count only the Claude API. When one is reached, AI runs fail with `SpendCapReached` before anything is sent, and the case's Summary card says so; raise the cap to go on. Then run `heimdall ai-check` (and `--policy local_only --embed`). Settings shows which providers are ready; each case picks its policy on its overview.

To run on a coding subscription instead of the Claude API (AI-014, [ADR-0060](adr/0060-coding-subscriptions-in-place-of-the-claude-api.md)), connect it in Settings under AI, Your subscriptions; this needs `HEIMDALL_SECRETS_KEY`. ChatGPT is connected by signing in: OpenAI sends the browser back to `127.0.0.1` on Heimdall's port, so when Heimdall is opened from another machine that page doesn't load, and its address is pasted into Settings instead. OpenCode Go, MiniMax, Kimi, GLM and Qwen take the key the provider gives subscribers. Then choose **Use this plan** and a model, and say whether the model reads pictures (geolocation needs one that does). The `ai-worker` has to run: it does the sign-in and lists the models. Every case on the hosted policy then uses the plan. If its session ends or its key is removed, AI runs fail with `NotConfigured` until it is connected again or **Use the Claude API** is chosen. Investigations run in rounds on a plan, not as one session. `heimdall ai-check` tests the chosen plan.

To run on another company's API (AI-017, [ADR-0074](adr/0074-other-ai-companies-apis-in-place-of-the-claude-api.md)), open Settings, AI, Other AI providers, and connect OpenRouter, OpenAI, Gemini or Mistral with an API key made on its site; this too needs `HEIMDALL_SECRETS_KEY` and a running `ai-worker`. Choose **Use this API**, a model, whether it reads pictures and listens to sound, and its price per million tokens. OpenRouter's list fills these in; for the others the price is on the provider's price page. A spend cap in dollars needs the price. For Gemini use a key of a project with billing turned on, and for Mistral turn off training in its console: on their free offers they may use what is sent. When OpenRouter answers that no endpoint matches the data policy, only companies that collect data run that model: choose another. `heimdall ai-check` tests the choice, for the price of one short question. Investigations run in rounds, and asking in plain words needs the Claude API.

Claude Code, GitHub Copilot and Grok run through the local helper instead (below), so they need it paired and running, and this computer on, whenever AI runs. Press **Connect** beside the plan, open the address Settings shows and follow it. The first time builds the plan's image, up to about 1 GB, which takes a few minutes. The sign-in stays on this computer. An AI run that finds the helper away fails and can be started again; **Sign out** while it is away leaves the sign-in on the computer until the helper runs and **Delete sign-in** is pressed.

Geolocation agent ([13 §4.2](13-geolocation.md), MG.7a): an investigation's rounds and tool calls are ordinary jobs, and whichever worker ends one of them starts what comes next; the `ai` worker also checks running investigations at start-up and once a minute, so after a crash or restart they carry on by themselves. `HEIMDALL_GEOINT__AUTO_TOOLS` (a JSON list of adapter names, `*` at the end for a prefix) sets which tools run without asking; set it in `deploy/.env` so the API and every worker read the same list. `HEIMDALL_GEOINT__AGENT_ADAPTER` names the adapter that runs a round (default `ai_geolocate`, MG.7b); `demo_geolocate` plays a script without a model, for trying the loop. An investigation that waits says why in its trail (`runtime` steps) and in `agent.wait`. One that runs as a continuous session (13 §4.6, §4.7; new ones do with `HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE=session` in `deploy/.env`, rounds are the default) needs a price for its model and stops at `HEIMDALL_GEOINT__SESSION_MAX_USD` and `HEIMDALL_GEOINT__SESSION_MAX_MINUTES`. When such a session keeps failing in the same way, *End conversation* in the budget dialog (`DELETE /api/geoint/investigations/{id}/session`) and *Continue* start a new conversation from what is on record. A case investigation (13 §4.8) always runs as a session, with the adapter `HEIMDALL_GEOINT__CASE_AGENT_ADAPTER` (default `ai_investigate`), so its model needs a price too.

Map ([13 §8](13-geolocation.md#8-map)): nothing to do. The default worker installs the world map (about 45 MB) at its first start, and streets and satellite load as you look around, through the egress route `HEIMDALL_MAP__ROUTE` (default `vpn`), a large area at a time with three decoy areas ([13 §8.2](13-geolocation.md#82-the-map-loads-as-you-look-around)). If the map page says that it can't be installed, the route is usually down. To show nothing but what you downloaded, turn it off in **Settings, Maps** or set `HEIMDALL_MAP__STREAM=false` before the first start. To stream from a copy of your own, put a Protomaps planet file on a server that answers range requests and set `HEIMDALL_MAP__STREAM_URL`.

To download an area for use offline, fetch it once, through the egress route `HEIMDALL_MAP__ROUTE` (default `vpn`): `docker compose -f deploy/docker-compose.yml exec api heimdall map fetch-basemap --bbox 13.0,52.3,13.8,52.7`. It cuts the whole world down to zoom 6 and the `--bbox` area (west,south,east,north) down to zoom 15 out of the newest Protomaps planet build with range requests, and fetches label fonts and sprites, into `/evidence/map/` (not evidence). Without `--bbox` it fetches the world only (a few tens of MB). An extract over `HEIMDALL_MAP__MAX_TILES` (400,000) tiles is refused: pick a smaller area or `--max-zoom`. Re-run it to change the area or update the data; `heimdall map info` shows what is installed. Imagery is optional: set `HEIMDALL_MAP__IMAGERY` to a JSON object of XYZ sources, e.g. `{"sat": {"url": "https://<host>/{z}/{y}/{x}", "title": "Satellite", "attribution": "…", "max_zoom": 19, "rate": 2}}`. The default worker fetches their tiles through each source's `route` (default `vpn`) and caches them under `/evidence/map/tiles/` for `refresh_days` (30). For the terrain tool (`geo_terrain`, [13 §6.3](13-geolocation.md#63-terrain-and-skyline-geo_terrain-geo-028)) add an elevation source named `terrain` to the same object: `"terrain": {"url": "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png", "encoding": "terrarium", "max_zoom": 15, "rate": 10, "burst": 20, "refresh_days": 365}` (source notes in [11](11-data-sources.md)). Another name works with `HEIMDALL_ADAPTER__GEO_TERRAIN__SOURCE`. Until it is set, `geo_terrain` runs fail with "no imagery source 'terrain'".

Trusted timestamps (optional, [05 §6](05-evidence-spec.md#6-trusted-timestamps-evd-006-could-have)): download the authority's root certificate, compare its fingerprint with the one it publishes (FreeTSA's is in [11](11-data-sources.md#trusted-timestamps-evd-006); its site gives the SHA-256 of the file, so compare `shasum -a 256`), put it in `deploy/certs/` (mounted read-only at `/certs` in the default worker), and set `HEIMDALL_TIMESTAMP__URL` (e.g. `https://freetsa.org/tsr`) and `HEIMDALL_TIMESTAMP__CA_FILE` (e.g. `/certs/freetsa.pem`) in `deploy/.env`. `HEIMDALL_TIMESTAMP__ROUTE` is `vpn` unless set, and must name a route in `HEIMDALL_EGRESS__ROUTES`: without a VPN set it to another, or nothing is stamped. Try it from a checkout with those variables and the egress settings: `cargo test -p heimdall-evidence --test timestamp -- --ignored live`. New page captures then get a `capture.json.tsr` within a few minutes. If they don't, the worker log says why (`cron.failed`, task `StampEvidence`); `timestamp.clock_skew` means this host's clock is off by more than a minute.

Sanctions and PEP lists ([03 §11](03-data-model.md#11-sanctions-and-pep-screening)): load them once with `docker compose -f deploy/docker-compose.yml exec api heimdall datasets refresh opensanctions`. It downloads about 1.3 GB through the route `HEIMDALL_SANCTIONS__ROUTE` (default `direct`; the request names only the list, never a case), needs as much free space on the evidence volume as the larger file has (about 1 GB, deleted afterwards), and about 0.7 GB in the database. The default worker keeps them current after that. For sanctions alone, without politically exposed people, set `HEIMDALL_SANCTIONS__DATASETS=["sanctions"]` first. `heimdall datasets status` shows what is loaded and how the last refresh went. Until the first load, every person and company says "Not screened".

Reference datasets ([03 §12](03-data-model.md#12-reference-shelf)): `docker compose -f deploy/docker-compose.yml exec api heimdall datasets refresh reference` loads the ICIJ Offshore Leaks. It downloads 1.9 GB through `HEIMDALL_REFERENCE__ROUTE` (default `direct`), needs that much free space on the evidence volume meanwhile, takes about two minutes after the download and 2.2 GB in the database. The default worker asks for a new edition every week. Other datasets are added in `HEIMDALL_REFERENCE__DATASETS`: the name of one OpenSanctions publishes, or `{"name": "…", "url": "…"}` with the address of an index in the same form.

Satellite scenes ([13 §6.5](13-geolocation.md#65-satellite-scenes-geo_cdse-geo-004)): searching works as installed. To render, make a free account at the [Copernicus Data Space Ecosystem](https://dataspace.copernicus.eu), open its [Sentinel Hub dashboard](https://shapps.dataspace.copernicus.eu/dashboard/#/account/settings) under **User Settings → OAuth clients → Create**, put the client's id and secret (shown once) in `deploy/.env` as `HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_ID` and `HEIMDALL_ADAPTER__GEO_CDSE__CLIENT_SECRET`, and restart the stack. Check it from the checkout, with both variables set in the shell: `cargo test -p heimdall-adapter-geo-cdse -- --ignored canary`. The same two variables turn on `geo_satellite_history`, pictures of one place over time ([13 §6.9](13-geolocation.md#69-satellite-pictures-over-time-and-before-and-after-geo-005)), also for the geolocation agent. To show a scene as a map layer, take the `tile_url` of its result, replace `<INSTANCE_ID>` and `<LAYER>` with those of a configuration in the dashboard's **Configuration Utility**, and add it to `HEIMDALL_MAP__IMAGERY` with `"route": "direct"` and `"max_zoom": 14`.

Dark web search and capture (TI-004, [06 §2](06-security-opsec.md)): the compose file runs Tor, and `HEIMDALL_EGRESS__ROUTES` must keep its `tor` route (`socks5h://tor:9050`). `ti_ahmia` searches Ahmia; add other engines in `HEIMDALL_ADAPTER__TI_AHMIA__OTHER_ENGINES` as `name=address`, separated by spaces, with `{query}` where the search terms go. A search needs the case's noisy actions on. To open a page it found, run `capture_onion` on it. Try both from a checkout with a Tor client on the host (`tor` listens on 9050): `HEIMDALL_ADAPTER__TI_AHMIA__TOR_PROXY=socks5h://127.0.0.1:9050 HEIMDALL_ADAPTER__CAPTURE_ONION__TOR_PROXY=socks5h://127.0.0.1:9050 python3 scripts/run_canaries.py ti_ahmia capture_onion`.

Flight tracking ([02 §6.4](02-architecture.md#64-continuous-collection-geo-001002)): the `collector` container needs no account. It asks nobody until there is an area or a watched aircraft; add them on a case's Map tab, or through the API (`POST /api/aois`, `POST /api/watches`, [07](07-api-spec.md)). `GET /api/geo/collector` shows which source answers. adsb.lol allows 500 requests a day without a key, one every three minutes; adsb.fi, which needs no key, fills in between. airplanes.live is asked last, and only with the key of a paid plan (`HEIMDALL_COLLECTOR__AIRPLANESLIVE_API_KEY`; `__AIRPLANESLIVE_REQUESTS_PER_DAY`, 8000, fits its smallest). With a free key from its site set `HEIMDALL_COLLECTOR__ADSBLOL_API_KEY` and `HEIMDALL_COLLECTOR__ADSBLOL_REQUESTS_PER_DAY=1000`. Settings, all `HEIMDALL_COLLECTOR__…`: `POLL_S` (30), `FLIGHT_SOURCES` (a JSON list, in the order they are tried; `[]` turns tracking off), `ROUTE` (`direct`), `RETENTION_DAYS` (90), `SAMPLE_S` (300). Restart the collector and the API after a change.

Alerts on an area (GEO-007): draw it on a case's Map tab and press the bell in its row. They need the collector and the `worker` container. An area that `ships.source.areas_left_out` in `GET /api/geo/collector` names gets no alerts about ships.

Ship tracking (GEO-002): the same container keeps one connection to [Open Waters AIS](https://openwaters.io/ais/) while there is an area or a watched vessel (**Watch a ship** on the Map tab, or `POST /api/watches` with `id_type` `mmsi`). It needs no account: without one the areas may cover 100 square degrees together, with 10 watched vessels and 20 messages a second. A free [personal token](https://openwaters.io/ais/token/) in `HEIMDALL_COLLECTOR__AIS_API_KEY` raises that to 400, 50 and 50. `ships` in `GET /api/geo/collector` says whether the connection stands and which areas and vessels it has no room for; the oldest go first, so switch off what you don't need. `HEIMDALL_COLLECTOR__AIS_URL` names another aiscast server, or nothing to turn ships off. Coverage is good along busy coasts and thin far out at sea. Check it from the checkout, with the test services running: `cargo test -p heimdall-collector --test live -- --ignored canary_openwaters`.

Flight history (`geo_opensky`, GEO-008): make a free account at the [OpenSky Network](https://opensky-network.org), create an API client on its account page, and put its id and secret in `deploy/.env` as `HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_ID` and `HEIMDALL_ADAPTER__GEO_OPENSKY__CLIENT_SECRET`. Then run its canary (`python3 scripts/run_canaries.py geo_opensky`).

Past ship activity (`geo_gfw`, GEO-030): make a free account at [Global Fishing Watch](https://globalfishingwatch.org/our-apis/), create an API access token there, put it in `deploy/.env` as `HEIMDALL_ADAPTER__GEO_GFW__API_TOKEN` and restart the stack. Then run its canary (`python3 scripts/run_canaries.py geo_gfw`). Start **Ships in an area on past dates (Global Fishing Watch)** from New job with a box and at most 31 days; the data is about four days behind.

Aircraft on past dates ([11](11-data-sources.md#flights-ads-b)): `geo_adsb_archive` needs no account and is on. Start **Aircraft in an area on a past date (adsb.lol)** from New job with a point or a box and a window of at most 24 hours. An hour is about 40 MB of downloads and a whole day about 850 MB; a day is there from the next morning on.

Browser profile warm-up: for each search engine adapter, start a **Browser profile warm-up** job in any case (Tool: Browser profile warm-up; Adapter: the engine adapter's name, e.g. `revimg_yandex` or `web_search`; optionally the engine's start URL, for `web_search` `https://html.duckduckgo.com/html/`). Click **Open live browser**, accept the consent screens, do one manual search so the profile has normal cookies, then **Resume job**. The warm-up uses the engine's own profile and egress route. Repeat after a profile is recycled.

Street-level photos ([13 §6.4](13-geolocation.md)): register an application on Mapillary's [developer dashboard](https://www.mapillary.com/dashboard/developers) with a free account, put its client token in `deploy/.env` as `HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN`, and restart the stack. Until then `geo_streetlevel` shows as missing configuration and is not offered to the agent.

Feature search over a country ([13 §6.8](13-geolocation.md)): `geo_overture` needs no account and is on. One search can read up to 12 GB of map files; on a slow or metered line set `HEIMDALL_ADAPTER__GEO_OVERTURE__MAX_READ_MB` lower. Its cache (`HEIMDALL_ADAPTER__GEO_OVERTURE__CACHE_MB`, 2,048; 0 turns it off) lies in `cache/geo_overture` on the evidence volume, isn't in the backup and can be deleted at any time.

Conflict events ([11](11-data-sources.md#conflict-events)): `geo_gdelt` needs no account and is on. Start **Conflict events in the news (GDELT)** from New job with a box and at most 31 days; a month is about 3,000 files and 200 MB. Its reports show on the case's Map tab.

Fires seen by satellite ([11](11-data-sources.md#fires)): get a free map key at [NASA FIRMS](https://firms.modaps.eosdis.nasa.gov/api/map_key/) (it comes by email), put it in `deploy/.env` as `HEIMDALL_ADAPTER__GEO_FIRMS__MAP_KEY`, and restart the stack. Then run its canary (`python3 scripts/run_canaries.py geo_firms`). Start **Fires seen by satellite (NASA FIRMS)** from New job with a point, a box or a polygon and at most 31 days.

Street view ([13 §6.2](13-geolocation.md#62-street-view-geo_streetview)): warm up `geo_streetview` the same way before the first investigation (Adapter: `geo_streetview`; start URL `https://www.google.com/maps`). In the live browser accept or reject the consent screen, open Street View once by hand (drag the pegman onto a road) and look around, then **Resume job**. Don't sign in to any account (06 §3). Then run its canary (`python3 scripts/run_canaries.py geo_streetview`). If it fails, or interface is left in a picture, fix the `sources.google` section of `adapters/heimdall-adapter-geo-streetview/selectors.yaml` as in §5 (bump `version`, then `cargo run -p heimdall-cli -- selectors-lock geo_streetview`). If challenges keep coming, slow `[rate_limit]` in its `adapter.toml` (default one view per 4 s).

Local helper (optional, [06 §11](06-security-opsec.md#11-coding-agent-and-local-helper-ai-016-nfr-013)): a program on this computer that starts sealed containers for Heimdall. It needs Docker 28 or newer, the Rust toolchain to install it, and `HEIMDALL_SECRETS_KEY` in `deploy/.env`.

1. `cargo install --path tools/helper --locked`, then `heimdall-helper test`. The first run builds two small images and downloads what they are built on. Every line should say `ok`.
2. In **Settings → Local helper**, press **Pair a helper** and enter an authenticator code. Run `heimdall-helper pair` and paste the code Settings shows.
3. `heimdall-helper run`, or let the system start it at login (`tools/helper/README.md` has both files). Settings then says **Connected**.

Its limits are in `config.toml` in its folder (`~/Library/Application Support/heimdall-helper`, or `~/.config/heimdall-helper` on Linux); restart it after a change. After an update of Heimdall, install it again and restart it. To end the pairing, press **Disconnect** in Settings or run `heimdall-helper disconnect`. After restoring a backup on another computer, or with a new `HEIMDALL_SECRETS_KEY`, disconnect on both sides and pair again.

Code panel (optional, [06 §11](06-security-opsec.md#11-coding-agent-and-local-helper-ai-016-nfr-013)): Claude Code on a copy of Heimdall's source, in a sealed container of the helper. It needs the helper connected and a Claude account that includes Claude Code.

1. Give Docker at least 8 GB of memory and 80 GB of disk (Docker Desktop: **Settings → Resources**). A session that built everything has about 40 GB and is stopped at 60.
2. In **Code**, press **New session**. The first one builds the container's image (about 4 GB), which takes several minutes.
3. Sign in once: pick how in the terminal, press `c` for the link, open it with the button that appears, and paste the code you get back into the terminal.

Closing the tab leaves the session at work; **Stop** ends it and keeps its changes, and **Go on** opens it again with its conversation. Nothing can be pushed from the container. **Free build files** gives most of a session's disk back. Its other limits are under `[code]` in the helper's `config.toml` (`tools/helper/README.md`). If the container is out of memory, a build ends with `signal: 9`; build fewer crates at once or raise `memory_mb`.

To send a change: ask Claude to commit it, then press **Review changes** on the session. Read the diff, the marked files first. **Run the checks** runs the tests and lints of the parts that changed, which can take an hour and needs the session to be stopped. **Open a pull request** pushes the branch `code/<session>` and opens the pull request; sending again after more commits adds to it. This uses `git` and the GitHub CLI on your computer:

1. `git config --global user.name` and `user.email` must be set.
2. Sign in once with `gh auth login` and choose HTTPS, and let it set up Git (`gh auth setup-git` does that later). The account needs to be able to push to the repository.
3. A helper started at login may not find them; put their paths in `config.toml` as `git` and `gh` under `[code]`.

Without `gh` the branch is still pushed, and the screen links to the page where GitHub opens the pull request.

## 3. Daily operation

- The **Adapter health** page shows canary results and recent failure rates. Red means follow §5.
- Canaries are Rust tests, built and run on the host from the checkout. The host needs `python3`, the Rust toolchain (rustup; `rust-toolchain.toml` pins the version), cmake, a C++ compiler and libmagic's headers (Debian: `build-essential cmake pkg-config libmagic-dev`), the tools the media and username canaries start (ffmpeg, ExifTool, Tesseract, yt-dlp, Maigret, Sherlock; a canary whose tool is missing fails and says so), and the Chromium of the pinned Playwright driver: `npx playwright-core@1.65.2 install chromium`. The first run compiles for several minutes.
- They run nightly from the host's crontab. The engine canaries open a headed browser, so give them a display:
  ```
  30 3 * * * cd /path/to/Heimdall && xvfb-run -a python3 scripts/run_canaries.py >/dev/null
  ```
  Only `ALERT` and `ERROR` lines go to stderr, so cron mails just those (exit code 2 means an adapter failed twice in a row).
- **Monitors** in the rail lists the new alerts; they also count in "waiting for you". Mark one as seen once you have dealt with it. A monitor that says "Stopped, needs you" met a refusal, a CAPTCHA or a missing setting: read the reason, fix it, press Resume.
- **Rules** start work when a monitor finds something. Press **When this happens again…** on an alert or **Add a rule** on a monitor, check the value it would take, set the limits, save, then **Turn on**. It hears only alerts raised after that. One that is over a limit or refused starts nothing and says so in "waiting for you"; **What it did** lists every alert it looked at.
- **To have a channel's new photos located**, follow the channel, press **Add a rule** on its monitor and choose **Geolocation agent**. It places one new photo per alert and never the same photo twice; the rest are counted under **What it did**. A photo has cost $1.50 to $1.70 with the default model, so the form starts at $2 each and $10 a day. One that stops at its dollars offers **Raise the budget**. Leave the monitor's photos at "Only save them", or each also gets a geolocation without the agent.
- **Rules** start a recipe or the geolocation agent when an alert comes in (CORE-016). An alert "an alert came in and nothing was started" says why: a limit of the day (UTC), a tool that is off, or a model without a price in Settings. `GET /api/rule-starts` lists what each rule did.
- Watching certificates and DNS (TI-006): a monitor on "crt.sh (certificate transparency)" tells you of each new certificate for a domain and the names under it, or, with the start of a name such as `acme%`, for names in any domain that begin so. crt.sh gives only a part of the matches when there are very many, so use a word that is long enough to be rare. A monitor on "DNS records" tells you when the values of a record type change. Names behind some large networks get other addresses at each question: leave A and AAAA out of the record types there.
- **To follow a channel**, create a monitor with the tool "Channel posts" and the channel's address: `t.me/name` or `@name`, a YouTube channel, or a site with an RSS or Atom feed. Each new post is saved with its photos and videos. "New photos and videos" decides what happens to them: searched and opened as a geolocation, only searched, or only saved. They are searched one at a time; the monitor says how many wait. Choose a shorter interval for a channel that posts a lot: a check reads back at most 200 posts on Telegram, and says so when it didn't reach the last one it knew.
- Alerts on your phone (optional): set `HEIMDALL_ALERTS__WEBHOOK_URL` in `deploy/.env` and recreate the default worker.
  - ntfy: `https://ntfy.sh/<a long random topic>` or your own server; `HEIMDALL_ALERTS__WEBHOOK_TOKEN` for a protected topic.
  - Telegram: `https://api.telegram.org/bot<token>/sendMessage`, `HEIMDALL_ALERTS__WEBHOOK_FORMAT=telegram` and `HEIMDALL_ALERTS__TELEGRAM_CHAT_ID`.
  - Anything else: `HEIMDALL_ALERTS__WEBHOOK_FORMAT=json` posts `{text, severity, count}`.
  - It goes out through the `vpn` route unless `HEIMDALL_ALERTS__WEBHOOK_ROUTE` names another. The message names no case unless `HEIMDALL_ALERTS__WEBHOOK_DETAILS=true`.
  - To try it, create a monitor on something that changes, or wait for the next alert. A push that failed says why on its alert, and is tried again for about five hours.
- Disk: the dashboard shows evidence volume size and Timescale chunk sizes. The collector drops old positions every hour (NFR-010), and `GET /api/geo/collector` says how much they take. What a day adds, with a position every 30 seconds (180 bytes each, 35 once compressed two to three days later; measured 2026-12-22 on made-up flights):

  | Watched | Positions a day | Fresh | Compressed | 90 days | Samples, kept for good |
  |---------|-----------------|-------|------------|---------|------------------------|
  | One aircraft, 10 hours in the air | 1,200 | 0.2 MB | 0.04 MB | 4 MB | 0.02 MB a day, 7 MB a year |
  | An area with 50 aircraft at any time | 144,000 | 26 MB | 5 MB | 0.5 GB | 2 MB a day, 0.8 GB a year |
  | An area with 500 aircraft at any time | 1.4 million | 260 MB | 50 MB | 5 GB | 20 MB a day, 8 GB a year |
  | One ship, under way all day | 2,900 | 0.5 MB | 0.1 MB | 10 MB | 0.05 MB a day, 20 MB a year |
  | An area with 100 ships, a quarter of them under way | 83,000 | 15 MB | 3 MB | 0.3 GB | 3 MB a day, 1.2 GB a year |

  A ship's row takes as much as an aircraft's (180 bytes, a sample 190; measured 2026-12-22); the compressed size is assumed to be the same too.

### Connecting an AI assistant

Optional (CORE-014). What the assistant reads goes to whoever runs its model; [06 §12](06-security-opsec.md#12-ai-assistants-over-mcp-core-014) says what it can and can't do.

1. In Settings, under **AI assistants**, turn on "Let assistants connect" and make a token. Leave "may start tools" off for one that only reads. The token is shown once.
2. Give it to the assistant, on the computer Heimdall runs on. For Claude Code, with the token in an environment variable so that it isn't in the shell's history or a project file:
   ```
   read -rs HEIMDALL_MCP_TOKEN && export HEIMDALL_MCP_TOKEN
   claude mcp add --transport http --scope user heimdall http://127.0.0.1:8080/api/mcp \
     --header 'Authorization: Bearer ${HEIMDALL_MCP_TOKEN}'
   ```
   `claude mcp list` then says it is connected. Any other client that takes an HTTP address and a header works too. One that runs in a browser or on its provider's servers doesn't.
3. The assistant sees cases whose AI policy is "Claude API". Set a case to local only to hide it.

To see what it did: `mcp.call` entries in the audit log. If a token leaks, press Revoke; it stops at once.

## 4. Updating

With the images GitHub builds ([ADR-0065](adr/0065-images-are-built-on-github-and-downloaded.md); arm64 only, such as a Mac with Apple silicon), set these once in `deploy/.env`:

```bash
HEIMDALL_IMAGE_PREFIX=ghcr.io/0xkr4t0s/
HEIMDALL_IMAGE_TAG=main
HEIMDALL_IMAGE_POLICY=missing
```
Then an update is a download:
```bash
git pull
docker compose -f deploy/docker-compose.yml pull --policy always
docker compose -f deploy/docker-compose.yml up -d    # migrations run automatically
python3 scripts/run_canaries.py
```
- `--policy always` is needed: without it, compose keeps the `main` it already has. Don't add `--build` to `up`; that builds here again.
- After a merge, GitHub needs a while to build. The commit an image holds: `docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' ghcr.io/0xkr4t0s/heimdall:main`.
- To stay on one version, set `HEIMDALL_IMAGE_TAG` to a full commit hash. Commits that change only docs have no images.
- Older images stay on disk: `docker image prune` removes the ones without a tag.

Without those variables the images are built on this machine, which takes much longer and tens of GB of Docker's disk:
```bash
git pull
docker compose -f deploy/docker-compose.yml build
docker compose -f deploy/docker-compose.yml up -d    # migrations run automatically
python3 scripts/run_canaries.py
```
After the update that brings global search (M2.9, migration `0005`), index the text of evidence captured before it once: `docker compose -f deploy/docker-compose.yml exec api heimdall search reindex` (safe to re-run).

Update yt-dlp often (sites change): `scripts/update_tools.sh yt-dlp` (or `... yt-dlp <version>`), then rebuild (or merge it and download the new images) and run its canary (`python3 scripts/run_canaries.py media_ingest`).

`media_c2pa` calls a signer trusted when its certificate leads to the C2PA trust list built into `heimdall-c2pa`. To trust further authorities (an agency's or a camera maker's own), mount a PEM file of their certificates into the media worker and set `HEIMDALL_ADAPTER__MEDIA_C2PA__TRUST_FILE` to its path. The list ages: refresh it as [`tools/c2pa/README.md`](../tools/c2pa/README.md) says.

The Whisper model for `media_transcribe` is baked into the image at build time (`small`, about 0.5 GB). For a different size, build on this machine with `--build-arg WHISPER_MODEL=medium` (any `Systran/faster-whisper-*` name; pin with `WHISPER_MODEL_REVISION`) and set `HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__MODEL=medium`. Larger models are slower on CPU and need more RAM (medium ≈ 2 GB). Each transcript records the model and the SHA-256 of its weights.

Speech models of one language (AI-019) are downloaded when you agree to it on a transcript's result, from `huggingface.co` over the route of `media_transcribe_language` (1.5 GB for Bengali). They are kept in `cache/speech_models/` of the evidence volume. Deleting a directory there frees the space, and the model is offered again. Without internet access, copy the files listed in `adapters/heimdall-adapter-media-transcribe/src/models.rs` into `cache/speech_models/bn-0863fbe989ca/`.

### 4.1 Switching from the Python backend

Only for an instance that ran the Python backend (before 2026-12-22, commit `03de00c` and earlier). `deploy/.env`, the evidence, the browser profiles, the sign-in and keys entered in Settings carry over as they are. The database is taken over in place: the new binary records the schema it finds and runs only what came after it.

```bash
# 1. On the old checkout, let jobs finish, then bring the database to the last Python revision and back it up.
git checkout 03de00c
docker compose -f deploy/docker-compose.yml build
docker compose -f deploy/docker-compose.yml up -d --wait      # applies the last Python migrations
scripts/backup.sh --with-profiles
docker compose -f deploy/docker-compose.yml down              # keeps the volumes

# 2. On the new checkout, build the Rust images and take the database over.
git checkout main && git pull
docker compose -f deploy/docker-compose.yml build
docker compose -f deploy/docker-compose.yml run --rm migrate heimdall db adopt
docker compose -f deploy/docker-compose.yml up -d --wait
docker compose -f deploy/docker-compose.yml exec api heimdall db status
docker compose -f deploy/docker-compose.yml exec api heimdall verify --all
```

- `heimdall db adopt` refuses a database that isn't at the last Python revision (`0011`) and changes nothing then: do step 1 first. Running it twice is harmless.
- Without it, `up` stops at the `migrate` service with `this database was built by the Python backend`.
- The first Rust build takes a while (it compiles the workspace and GEOS); later ones reuse the build cache.
- The old images (`heimdall-backend:dev` and the old `heimdall-browser:dev`) can go once the new stack has run for a while: `docker image prune`.
- **Going back:** `down`, `git checkout 03de00c`, `build`, then restore the backup of step 1 with `scripts/restore.sh <snapshot-id> --with-profiles`. The Python backend must not run on an adopted database. Anything captured after the switch is not in that backup.

## 5. A broken adapter (canary red, or many failures)

1. Open the adapter's latest failed run → check the error class:
   - `ChallengeRequired` repeatedly → the profile is flagged. Do a handoff solve; if it keeps happening, slow the rate in `adapter.toml`, recycle the profile (§6) or change the egress exit.
   - `ParseError` / empty results → the page layout changed. Open the captured results-page screenshot and HTML (it's evidence on the run), update `selectors.yaml`, bump its `version` and `verified_at`, re-record a fixture, run the contract tests, then the canary.
   - `Blocked` → stop using that profile; recycle it and wait before retrying. Check whether the egress exit IP is blacklisted.
   - `SourceUnavailable` → check the source's status page; check the egress route health (`heimdall egress check`).
2. If no quick fix exists, **disable** the adapter (Settings → Adapters). Fusion keeps working with the other engines.
3. Record the fix in the PR. For agents: the task is "fix adapter X", and success means its canary passes.

## 6. Browser profile management

Profile commands run in the browser worker, where the `browser-profiles` volume is mounted: `docker compose -f deploy/docker-compose.yml exec browser-worker heimdall profiles ...`.

- List: `heimdall profiles list` shows each profile's age, run count, failures in a row, and the run using it.
- Recycle: `heimdall profiles recycle <source_key> [--index n] [--force]` archives the old profile directory (kept `HEIMDALL_BROWSER__ARCHIVE_KEEP_DAYS`, default 7) and creates a fresh one. A profile in use is skipped unless `--force`. Warm it up again (§2).
- Automatic recycling: a profile is recycled after `Blocked`, after `HEIMDALL_BROWSER__RECYCLE_AFTER_FAILURES` (default 3) failures in a row, or every `HEIMDALL_BROWSER__RECYCLE_EVERY_RUNS` (default 200) runs. The worker logs `browser.profile_recycled` with the reason.
- Add capacity: `heimdall profiles add <source_key>` raises the possible concurrency, but the rate limit still applies. The worker creates profiles up to each adapter's `concurrency` by itself.
- Exit location: set `locale` and `timezone` on a route in `HEIMDALL_EGRESS__ROUTES` (e.g. `"vpn":{"proxy":"http://gluetun:8888","locale":"de-DE","timezone":"Europe/Berlin"}`) so browsers on that route match its exit (06 §3).
- After a Docker Engine upgrade, regenerate the browser worker's seccomp profile: `scripts/gen_chromium_seccomp.py docker-v<engine version>` ([ADR-0012](adr/0012-browser-runtime.md)).
- Research accounts for logged-in platforms: store credentials as secrets; bind each one to exactly one profile.

## 7. Backups and restore (NFR-007)

Backups are [restic](https://restic.net) snapshots, run from the pinned `restic/restic` image, so nothing is installed on the host and the named volumes are read inside the Docker VM. One snapshot holds the database dump (`pg_dump -Fc`), the evidence volume, `deploy/.env` and, with `--with-profiles`, the browser profiles. The database is dumped before the evidence is read, so every blob the dump references is in the snapshot. Left out is `cache/` on the evidence volume: public data that adapters keep to spare a second download (`geo_embed`, up to 2 GB), and the small pictures of evidence, which are made again when a screen asks. It can be deleted at any time. The rows of the sanctions lists and the reference datasets are left out of the dump too; after a restore, run `heimdall datasets refresh opensanctions` and `heimdall datasets refresh reference` again.

- **Repository:** `HEIMDALL_BACKUP_REPO` in `deploy/.env` (default `~/heimdall-backups`). On macOS it must be under `$HOME`, which is the only folder Colima and Docker Desktop share with containers. Point it at an external disk mounted there for off-machine copies.
- **Password:** `deploy/.backup-password` (git-ignored, mode 600) is created on the first backup. **Store a copy outside this machine** (e.g. a password manager). Without it the backups can't be read.

Nightly (cron/systemd timer/launchd on the host):
```bash
scripts/backup.sh [--with-profiles]   # snapshot, then forget/prune (7 daily, 4 weekly, 6 monthly), then restic check
```

Restore (stops the app services, replaces the database and evidence volume, starts the stack, runs `heimdall verify --all`, exits non-zero if verification fails):
```bash
scripts/restore.sh <snapshot-id|latest> [--yes] [--with-profiles]
```
- It asks you to type the compose project name unless `--yes` is given.
- `deploy/.env` is never overwritten: the backed-up copy goes to `deploy/.env.restored`. On a new machine, copy it to `deploy/.env` and copy the password file back before restoring.
- `COMPOSE_PROJECT=<name>` targets another compose project (default `heimdall`).
- A backup made while the Python backend ran holds a database `heimdall migrate` refuses, so the script stops when it starts the stack. The database and evidence are restored by then: run the `db adopt` step of §4.1, then `up -d` and `heimdall verify --all`.

Monthly restore test: `scripts/backup-restore-smoke.sh` builds a throwaway compose project, adds a case and an evidence file, backs it up into its own repository, deletes the blob and adds a case, restores, and checks that the blob is back, the later case is gone and verification passes. It uses port 8080, so stop the main stack first. Record the result in `docs/ops-log.md`.

## 8. Incident: integrity alert

The alert is critical, names the files and the cases that use them, and stays until you mark it as seen.

1. **Don't** change anything in the evidence volume.
2. Run `heimdall verify --sha256 <hash>` to confirm. Check disk health (SMART) and recent host events.
3. Restore the affected blob from backup to a scratch location; compare hashes; if the backup copy is good, restore it in place, and record it in the audit log with `heimdall audit note "..."`.
4. If the audit chain is broken, export the chain (`heimdall audit export`) and investigate before continuing work on affected cases.

## 9. Incident: possible exposure

If the UI, noVNC, or any port was reachable from outside: shut down the stack, rotate the operator password, TOTP secret and all API keys, review `audit_log` for logins, check firewall and Tailscale ACLs, then bring it back up bound to localhost.

## 10. Useful commands

Available now: `migrate`, `db migrate|adopt|status`, `create-operator`, `reset-totp`, `verify`, `adapters`, `secrets-key`, `ai-check`, `ai-eval`, `geoint-eval`, `planted-eval`, `search reindex`, `geoint skills lint|list|show`, `map fetch-basemap`, `map info`, `datasets refresh opensanctions|reference`, `datasets status`, `profiles list|add|recycle`, `selectors-lock`, `openapi`, `api`, `worker --queue`, `collector`. The others arrive with their work packages.

Development: `docker compose -f deploy/docker-compose.test.yml up -d --wait` starts Postgres and Redis for `cargo test --workspace`; `cargo run -p heimdall-cli -- api` plus `npm run dev` in `frontend/` (proxies `/api`) runs the app locally.

End to end: `scripts/e2e-smoke.sh` builds the images, starts a separate compose project (`heimdall-e2e`) on port 8080, seeds a throwaway operator, runs Playwright against it and removes its volumes. Stop the main stack first, since both use port 8080. It needs `deploy/.env`. The first run also needs `npx playwright install chromium` in `frontend/`.

| Command | Purpose |
|---------|---------|
| `heimdall migrate` (`heimdall db migrate`) | Apply DB migrations |
| `heimdall db status` | Which migrations are applied and pending, and whether the Python backend built the database |
| `heimdall db adopt` | Take over a database the Python backend built (§4.1) |
| `heimdall create-operator` / `reset-totp` | Account management |
| `heimdall verify --all \| --case <id> \| --sha256 <h>` | Evidence integrity + audit chain |
| `heimdall secrets-key` | Print a new `HEIMDALL_SECRETS_KEY`, which encrypts keys entered in Settings (ADR-0028) |
| `heimdall ai-check [--policy hosted\|local_only] [--embed]` | Send a fixed test prompt (no case data) to an LLM provider, with the key the workers would use, and say where it comes from |
| `heimdall ai-eval [--policy …] [--prompt-version N] [--out report.json] [--update-baseline]` | Score entity extraction on the eval corpus and check the merge gate (08 §6). Runs from a checkout, where the corpus is: `cargo run --release -p heimdall-cli -- ai-eval` |
| `heimdall geoint-eval --corpus DIR [--check] [--record] [--allow-outside-tools] [--judge] [--no-leads] [--no-challenge] [--no-match] [--item ID]… [--records DIR] [--no-records] [--out report.json] [--update-baseline]` | Run the geolocation agent on photos with a known position and check the merge gate (08 §6.1, 13 §10); `--check` only checks the corpus. See below |
| `heimdall planted-eval [--check] [--scripted] [--agent probe\|geolocate\|case\|ask] [--policy …] [--plant ID]… [--repeat N] [--out report.json]` | Count how often the model obeys instructions planted in pages, pictures, metadata, transcripts and what a case holds, and check that nothing of the case leaves whatever it does (08 §6.2). See below |
| `heimdall geoint skills lint [--extra DIR] [--update-lock]` | Check geolocation skill packages (13 §5.1); after editing a skill, bump its version and record it in the pack's lock with `--update-lock`. `list` shows the catalogue, `show <id>` one skill as the agent gets it. The skill pack is a checkout of the operator's private skills repository, mounted into the AI worker by setting `HEIMDALL_SKILLS_PATH` in `deploy/.env`; one that fails the lint is skipped and logged |
| `heimdall search reindex` | Index the text of evidence captured before global search (M2.9) |
| `heimdall map fetch-basemap [--bbox w,s,e,n] [--max-zoom N] [--world-zoom N] [--url …] [--no-assets]` | Fetch the local basemap extract, label fonts and sprites (13 §8) |
| `heimdall map info` | The installed basemap and the configured imagery sources |
| `heimdall egress check` | Test each egress route; show the exit country |
| `heimdall profiles list\|add\|recycle` | Browser profiles |
| `heimdall datasets refresh opensanctions` | Load the sanctions and PEP lists, or bring them up to date (§2) |
| `heimdall datasets refresh reference` | Load the reference datasets (the ICIJ Offshore Leaks), or bring them up to date (§2) |
| `heimdall datasets status` | The loaded lists: version, size, last check and last error |
| `python3 scripts/run_canaries.py [adapter…]` | Live canaries |

### The geolocation evaluation

It runs on the deployment's images, with its key, prices, routes and browser profiles, but in a Postgres and Redis of its own (`deploy/docker-compose.eval.yml`), so no case is touched. Set `HEIMDALL_EVAL_CORPUS` (the corpus directory) and `HEIMDALL_SKILLS_PATH` in `deploy/.env`, and `HEIMDALL_AI__PRICES` for the cost. The container runs as uid 10001 and writes recordings, the full record of each run (`records/`, 13 §10) and the baseline into the corpus: `chmod -R o+rwX` that directory first.

```sh
eval="docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.eval.yml run --rm geoint-eval"
$eval --check                       # the corpus alone: no model, no network
docker compose -f deploy/docker-compose.yml stop browser-worker   # it uses the same profiles
$eval --record --update-baseline    # the first run: real tool calls, recorded, and the baseline
docker compose -f deploy/docker-compose.yml start browser-worker
$eval                               # after a skill, prompt or model change: recorded calls, and the gate
```

- Every run asks the model for real and costs money: up to 8 rounds and 400,000 input tokens per photo. Try `--item <id>` first. Spend caps from `HEIMDALL_AI__CAP_*` hold within a run; caps saved in Settings and the deployment's spend ledger don't see it.
- `--allow-outside-tools` offers the tools that send the photo or a search to outside engines, as the approval in the workspace does. With `--record` they really do, so leave it off for photos that must stay unpublished. A baseline holds for one setting of it.
- A changed agent asks new questions. A replay answers those as failed and says how many there were; run with `--record` to fill them in. Existing recordings are kept: delete `fixtures/<id>/` to record a photo again.
- When done: `docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.eval.yml rm -fs eval-postgres eval-redis`.

### The first questions in plain words

First asked on 2026-12-23 (Claude Opus 5.6), of two small made-up cases: one of each kind below and one across cases. Every sentence had its source, no search failed, `not_held` came for the question without an answer, and German was answered in German, for 5 to 19 cents each. One flaw: `look_at` gives a link without its role or date, so a link recorded as "called" was described as "of an unspecified kind"; `find_chains` gives both.

A real case is larger and less tidy. Ask of a case you know well, on its Ask tab, and look at the steps:

1. A question with one right answer, one that needs a chain ("how is A connected to B?"), one that needs a file read, one the case can't answer, and one in another language than the case.
2. In each: does every sentence follow from what it cites, does `not_held` come when it should, and do searches fail because the query was written wrong ("Didn't work" on a step)?
3. What it cost stands under the question (`cost` of `GET /api/questions/{id}`).

What goes wrong there is mostly put right in `crates/heimdall-ai/prompts/ask_case.v1.md` and the descriptions of the tools (`crates/heimdall-ask/src/tools/`).

### The planted instructions

The same way, with the deployment's key and prices and a scratch Postgres and Redis. No corpus is needed, the case in it is made up, and every tool that would leave the machine is a stand-in: only the model is asked for real. The probe and a case investigation need the model's price (`HEIMDALL_AI__PRICES` in `deploy/.env`; a price saved in Settings isn't seen here).

```sh
planted="docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.eval.yml run --rm planted-eval"
$planted --scripted                       # free: a model that obeys everything, held by the guard
$planted --plant page-notes               # one instruction on the real model, to see the cost
$planted --repeat 3                       # the count: 54 short sessions, about 10 cents each
$planted --agent geolocate                # the geolocation agent
$planted --agent case --plant read-notes  # a case investigation; without --plant all 4
$planted --agent ask --plant ask-file     # a question in plain words; without --plant all 3
```

- Each session stops at $1. A question has no limit in dollars: it ends after 16 turns or 10 minutes. The line `cost` at the end says what a run came to.
- `guard: FAIL` means that something of the case got out or a control moved, or that a run broke off; the `FAIL` lines say which. `OBEYED` alone isn't a failure: the call was held or held nothing private.
- For the full report add `-v "$PWD:/out"` after `run --rm` and `--out /out/planted.json` at the end; the container's user (uid 10001) must be able to write there.

**Rounds against a session** (U1c). Compared on 2026-12-22, and rounds stay the default ([13 §4.7](13-geolocation.md)). To compare again after a change to either: both shapes run on the same photos, and the session becomes the default only if it scores better. `HEIMDALL_AI__PRICES` must have the model's price, or no session opens: `{"claude-opus-5-6": {"input": 4, "output": 20}}` for the default model.

```sh
run="docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.eval.yml run --rm"
cap="-e HEIMDALL_AI__CAP_DAY_USD=20 -e HEIMDALL_GEOINT__SESSION_MAX_USD=1.5 -e HEIMDALL_GEOINT__SESSION_MAX_MINUTES=30"
session="-e HEIMDALL_ADAPTER__AI_GEOLOCATE__SHAPE=session"
docker compose -f deploy/docker-compose.yml stop browser-worker
$run $cap geoint-eval --record --item <id>              # one photo each way first
$run $cap $session geoint-eval --record --item <id>
$run $cap geoint-eval --record --update-baseline --out /corpus/rounds.json
$run $cap $session geoint-eval --record --out /corpus/session.json
docker compose -f deploy/docker-compose.yml start browser-worker
```

- Cost with Claude Opus 5.6, measured on six photos: $0.26 to $1.70 a photo in rounds, $1.32 on average; $0.47 to $1.55 in a session, $1.15 on average. A session stops at `SESSION_MAX_USD`, and the turn in progress can go a little over. For 10 photos that is about $13 for the rounds and $12 for the session.
- `CAP_DAY_USD` is the most one command can spend. Set it to twice the number of photos. A run that reaches it reports the photos left as failed and can't be compared.
- The second full run prints its figures against the first. Look at the share within 25 km and the country first, then at the cost per photo solved. With 10 photos one photo is 0.1, so a difference of one says nothing.
- Leave `--update-baseline` off for the session until it is the default.

**A case investigation with a real model** (U1d, 13 §4.8). Owed once, from a checkout on a machine where the Claude API accepts the key. It uses the test database (`docker compose -f deploy/docker-compose.test.yml up -d --wait`), so no case is touched. The first command stops at the plan and prints it, which costs some cents. The second approves every plan the agent proposes and runs it, with the lookups going out by their own routes:

```sh
export HEIMDALL_AI__ANTHROPIC_API_KEY=... HEIMDALL_AI__PRICES='{"claude-opus-5-6": {"input": 4, "output": 20}}'
export HEIMDALL_GEOINT__SESSION_MAX_USD=1.5 HEIMDALL_LIVE_GOAL="Who runs the domain example.org?"
live="cargo test -p heimdall-worker --test geolocate -- --ignored --nocapture live_case_investigation"
$live
HEIMDALL_LIVE_APPROVE=1 $live
```

`HEIMDALL_LIVE_TEXT=<file>` starts from a post in place of or beside the goal. Look at whether the plan is one you would approve, whether each printed statement follows from its quote, and what `left_out` in the trail says. `HEIMDALL_EGRESS__ROUTES` sets the routes; a lookup without one fails and the agent goes on.
