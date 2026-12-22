# 11 — Data Source Catalogue

Version 0.1 · checked 2026-10-03. This is the research-backed list of sources Heimdall integrates, with access method and limits. **Confidence:** ✅ confirmed on the official page or repo; ◐ from secondary sources or search snippets; ❓ unverified. Before building an adapter, re-check anything not marked ✅ and update this file with the date.

Adapter rate limits in `adapter.toml` must not exceed the limits listed here.

## Reverse image search engines (browser adapters; [ADR-0002](adr/0002-browser-automation-for-search-engines.md))

| Engine | Adapter | Access | Notes | Conf. |
|--------|---------|--------|-------|-------|
| Google Lens | `revimg_google_lens` | Web UI via browser | No official reverse-image API. Strict bot detection: start at 1 search / 20–30 s per profile (adapter: 1 / 30 s). Checked 2026-10-04 from a residential exit: upload via camera button → "upload a file"; a fresh profile gets "unusual traffic" (reCAPTCHA) and, once solved by hand, the profile searches without challenges. Lens results have an "Exact matches" tab (`udm=48`) with title, site, date and image size per match; every link is `/goto?url=<token>`, a redirect whose Location is the page (resolved without following it). | ✅ no API |
| Yandex Images | `revimg_yandex` | Web UI via browser | Required engine (owner decision). Same pacing as Google (adapter: 1 search / 25 s). Checked 2026-10-04 from a residential exit, headed Chromium: upload works without login or CAPTCHA; results at `/images/search?cbir_id=…`, pages containing the image on `cbir_page=sites` (20 per load). After ~15 searches in 25 min with fresh profiles, results stayed on loading placeholders for minutes (soft throttling, no CAPTCHA seen); warmed, persistent profiles and the configured pacing matter. | ✅ no API |
| Bing Visual Search | ~~`revimg_bing`~~ (dropped) | — | The Bing Search APIs, including Visual Search, were retired on 2025-08-11. Checked 2026-10-04: the web UI no longer does reverse image search either. An uploaded image becomes a caption (e.g. "Eiffel Tower", "Noisy Television Static Image") plus an ordinary keyword search, and the old visual-search view (`/images/search?view=detailv2…`) redirects there. No "pages with this image". The upload is refused (HTTP 400) when the browser announces automation (ADR-0014). Dropped from MV-003 by owner decision. | ✅ |
| TinEye | `revimg_tineye` | Web UI via browser | Gives a first-seen/crawl date, which is useful for provenance. The paid API's current price is unknown (only 2015 pricing was found). Checked 2026-10-04: a fresh Playwright profile (headless or headed) gets a Cloudflare "Verify you are human" checkbox before the home page, so each profile needs a hand-off solve (warm-up) first. Re-checked the same day: after a human solve, the check reloads in a loop for an automation-driven browser, so the web UI can't be used. Adapter parked (owner decision); the paid API is the likely route. | ◐ |
| Baidu, Sogou | `revimg_baidu`, `revimg_sogou` | Web UI | Should-have; good for Chinese-language content. | ❓ |
| Google Cloud Vision Web Detection | `revimg_gcv` (optional) | API key | First 1,000 units/month free, then $3.50 / 1,000. An optional extra signal. | ✅ |

### Result thumbnails

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| Engine image CDNs (e.g. `avatars.mds.yandex.net` for Yandex) | `media_thumbs` (MV-004, ADR-0021) | Plain `GET` of the thumbnail URLs the engines list, over `vpn` like the engines. No published limits; the adapter takes 4 / s, burst 8, 2 concurrent (bucket `thumbs`), at most 2 MB a thumbnail. Google Lens lists no thumbnail URL. Not checked live yet (2026-10-11: no route from the build sandbox). | ❓ |

## Media tooling (bundled, self-hosted)

| Tool | Use | Status / licence | Conf. |
|------|-----|------------------|-------|
| InVID-WeVerify plugin (AFP-Medialab/verification-plugin) | Reference for features (keyframes, magnifier, forensic filters); some back-end services may be reusable | Active; v0.93 on 2026-07-28; last commit 2026-10-02; MIT | ✅ |
| ffmpeg / ffprobe | Keyframes (`select` on the scene score, ADR-0015), probing | Mature; Debian 5.1 in the image, checked 2026-10-04 | ✅ |
| ExifTool | Metadata (`media_metadata`, MV-007): `-j -G1 -a -n` without the System group (host paths and file dates), plus ffprobe's format and streams for video | Mature; Debian 12.x in the image, checked 2026-10-10 (12.76 in local tests) | ✅ |
| yt-dlp | Video download (`media_ingest`, MV-008). Pinned in `uv.lock` and `tools/py/yt-dlp/requirements.txt` with the `default,curl-cffi,deno` extras (JS-challenge solver, impersonation). Bump with `scripts/update_tools.sh`. Rate: 1 download / 10 s, burst 3, 2 concurrent (shared `ytdlp` bucket; no published limits). Checked 2026-10-03 from a datacenter IP: Dailymotion, X/Twitter and archive.org download without login; YouTube answers "Sign in to confirm you're not a bot" and Vimeo needs a logged-in session (both reported as `Blocked`; a VPN exit or research-account cookies may be needed) | Very active; update often | ✅ |
| C2PA library (`c2pa` 0.92.9, contentauth/c2pa-rs) | Content Credentials (`media_c2pa`, MV-017) through `heimdall-c2pa`, offline: no manifest kept elsewhere is fetched and no revocation is looked up. Signers are judged by the C2PA trust lists (c2pa-org/conformance-public, fetched 2026-12-22), built into the program | Active, a release about weekly; checked 2026-12-22 | ✅ |
| imagehash | Reference for pHash; Heimdall computes the same hash with numpy + Pillow (`heimdall.core.imaging`, ADR-0015) | Mature | ✅ |
| Tesseract | OCR (`media_ocr`, MV-016): eng+rus+ara by default (traineddata `tesseract-ocr-eng/rus/ara` in the image; add a package per extra language), TSV output for line boxes and confidences, `OMP_THREAD_LIMIT=1` per run | Mature; Debian 5.3 in the image, checked 2026-10-10 (5.3.4 in local tests) | ✅ |
| faster-whisper (Whisper on CTranslate2) | Transcription (`media_transcribe`, AI-005, ADR-0018): the `small` multilingual model (int8, CPU) baked into the image under `/models/whisper`; ffmpeg decodes the first audio track to 16 kHz mono first; Silero VAD skips silence; `task=translate` gives English. Never downloads at run time (`local_files_only`, `HF_HUB_OFFLINE`). One run at a time per worker, 4 threads | Active; 1.2.1 pinned in `uv.lock` (ctranslate2 4.8.2), checked 2026-10-10. MIT; models from `Systran/faster-whisper-*` on Hugging Face | ✅ |
| Google Fact Check Tools API (`v1alpha1`) | `fact_google` (MV-010, W1.6): `claims:search` by words and `claims:imageSearch` by a public image's address, `GET` with the key in the `X-Goog-Api-Key` header | Free with an API key (`HEIMDALL_ADAPTER__FACT_GOOGLE__API_KEY`; enable the API in the key's Google Cloud project). The quota is the project's and not published; the adapter takes 1 request / s, burst 3, 1 concurrent (bucket `google_factcheck`), over `vpn`. Parameters and answer fields from its discovery document, read 2026-12-22; without a key it answers 403, with a wrong one 400 `API_KEY_INVALID` (both recorded that day). Searches with a real key not checked yet | ✅ protocol, ❓ quota, results |

## Page capture and web archives

| Service | Adapter | Access / limits | Conf. |
|---------|---------|-----------------|-------|
| Target pages | `capture_page` (EVD-003) | Browser on the `capture` profiles over `vpn`. 1 page load / 5 s, burst 2, 1 concurrent; archive submissions and status polls of a run take tokens from the same bucket. | — |
| Internet Archive Save Page Now | `capture_page` with `archive: true` (EVD-004) | Anonymous `GET https://web.archive.org/save/<url>` through `ctx.http`: the answer is a redirect to (or `Content-Location` of) `/web/<14-digit timestamp>/<url>`, or the SPN2 status page with a job id polled at `/save/status/<job>` (JSON `status`, `timestamp`, `original_url`). Not checked live yet (2026-10-10: the build sandbox has no route to web.archive.org); the anonymous rate limit is unpublished, so a 429 is reported, not retried. | ❓ |
| archive.today | `capture_page` with `archive: true` (EVD-004) | No API: `GET <archive_today_url>/submit/?anyway=1&url=<url>` in the browser, then wait (≤ `archive_timeout_s`) for `/wip/<id>` to become `/<id>`; any of its mirror domains counts. CAPTCHAs are common and go to the operator once. Not checked live yet (same reason). | ❓ |

## Trusted timestamps (EVD-006)

An authority is the operator's choice (`HEIMDALL_TIMESTAMP__URL`, 05 §6); the default worker asks for at most one token per `HEIMDALL_TIMESTAMP__INTERVAL_S` (15 s). Checked 2026-12-22 on the providers' pages; no authority was reachable from the build sandbox, so none has been tried live.

| Authority | URL | Access / limits | Conf. |
|-----------|-----|-----------------|-------|
| FreeTSA | `https://freetsa.org/tsr` | Free. Root: `https://freetsa.org/files/cacert.pem`. Signs with a P-384 key since March 2026. No limits given on its front page. | ◐ |
| DigiCert | `http://timestamp.digicert.com` | Free. Root: DigiCert Trusted Root G4. No limits given. | ◐ |
| Sectigo | `http://timestamp.sectigo.com` | Free. Asks scripts to wait 15 s or more between requests, hence the default pause. | ◐ |

## Threat intel

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| crt.sh | `ti_crtsh` | Free JSON endpoint (`?q=<domain>&output=json`, `%.<domain>` for names under it); no fingerprint in the JSON, so each kept certificate is a further request (`?d=<id>`, PEM). Slow and flaky (502/503, or an HTML error page with status 200 when its query times out), so retry with backoff (the runner does). No published rate limit; Heimdall takes 1 request per 2 s (burst 3), one run at a time (unverified). Not cached between runs: re-runs land on the same entities and identical answers on the same evidence blobs, so a cache would only save requests; revisit if crt.sh starts refusing. A `?d=` download may be a precertificate (CT poison extension), whose fingerprint differs from the served certificate's. | ◐ |
| RDAP (via IANA bootstrap) | `ti_rdap` | Free, no key. `https://data.iana.org/rdap/dns.json` (RFC 9224) names each TLD's service; the adapter keeps it per worker for a day. Asks the registry about the domain one label below its ICANN suffix (private suffixes such as github.io ignored), then the registrar's record when the registry links to it (`related`, thin registries such as .com). No published limits for anonymous RDAP (Verisign and others answer 429 when pushed); the adapter takes 1 request / s, burst 3, 2 concurrent (bucket `rdap`), over `vpn`. Answers over 2 MB and redirects off HTTPS are refused. Some ccTLDs have no RDAP service (e.g. .de); the run then ends with nothing emitted. Not checked live yet (2026-10-12: no route from the build sandbox). | ✅ access, ❓ limits |
| DNS | `ti_dns` | DNS-over-HTTPS (RFC 8484, wire format by `POST`) through `ctx.http`, so over the run's route ([ADR-0025](adr/0025-dns-lookups-over-doh-through-the-egress-route.md)); dnspython only builds and parses messages. Resolver `https://cloudflare-dns.com/dns-query` by default (`HEIMDALL_ADAPTER__TI_DNS__RESOLVER_URL`); Cloudflare publishes no DoH rate limit. The adapter takes 5 queries / s, burst 10, 2 concurrent (bucket `dns`), one query per record type, over `vpn`. Not checked live yet (2026-10-12). | ✅ protocol, ❓ limits |
| Passive DNS (SecurityTrails, DNSDB, Mnemonic, CIRCL) | `ti_pdns_*` | Key-gated; free tiers vary. CIRCL needs a request. Re-check before building. | ❓ |
| Shodan / Censys | `ti_shodan`, `ti_censys` | Key-gated | ❓ |
| Have I Been Pwned | `ti_hibp` | Paid API key | ◐ |
| Ahmia (Tor search) | `ti_ahmia` | Free; through Tor | ◐ |
| urlscan.io | `ti_urlscan` | Free search API with a key; use private submissions only | ❓ limits |
| SpiderFoot | (reference/vendored modules) | **Effectively unmaintained:** last release v4.0 (2022-04-07), last commit on the default branch 2023-11-05. MIT. A fork, "Mirage" (poppopjmp/spiderfoot), exists but hasn't been evaluated. | ✅ |

## Investigations

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| Maigret | `inv_username` (primary) | Active; v0.6.6 (2026-09-18); MIT; ~5,900 sites (top 500 by default, `top_sites`); recursive search; profile parsing; JSON/HTML/PDF/XMind/CSV output. Pinned in `tools/py/maigret/requirements.txt`. Run with `--no-autoupdate`, so the site list is the one in the pinned release. Rate: 1 tool run / 10 s, burst 4, 1 concurrent (shared `username` bucket; each run makes one request per site, 50 in parallel). Checked 2026-10-12 | ✅ |
| Sherlock | `inv_username` (secondary) | Active; v0.16.2 (2026-09-08); MIT; ~480 sites. Pinned in `tools/py/sherlock/requirements.txt`; run with `--local` (bundled site list), but it still asks the GitHub API for a newer release on each start, through the run's route. Same `username` bucket. Checked 2026-10-12 | ✅ |
| holehe | `inv_holehe` | Open source; maintenance status ❓ | ❓ |
| UK Companies House | `inv_companies_house` | Free account plus API key; **600 requests / 5 min**; HTTP 429 when exceeded; meant for live lookups, not bulk | ✅ limit, ◐ free |
| GLEIF | `inv_gleif` | Public API (api.gleif.org); price and limits not confirmed (believed free, no key) | ❓ |
| OpenCorporates | `inv_opencorporates` | Paid: Essentials £2,250/yr (500 calls/month, 200/day); Starter £6,600/yr; Basic £12,000/yr. Free public-benefit access may exist by application (sources conflict). Key-gated, off by default. | ◐ |
| OpenSanctions | `inv_opensanctions_match` | Bulk FtM datasets downloadable; the paid hosted API is ~€0.10/query. Heimdall uses the bulk download plus local matching. | ✅ |

## Geospatial

### Flights (ADS-B)

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| adsb.lol | `geo_adsblol` (primary) | Free API, same request format as the ADS-B Exchange API; free historical data downloads; rate limit varies with load; may require an API key from feeding in future | ◐ |
| airplanes.live | `geo_airplaneslive` (fallback) | Free, no key; **1 request/s**; no SLA | ◐ |
| adsb.fi | `geo_adsbfi` (fallback) | Free, no key, `opendata.adsb.fi/api`; **1 request/s** public; attribution requested | ✅ |
| OpenSky Network | `geo_opensky` (history) | OAuth2 client credentials. Anonymous 400 credits/day; registered **4,000 credits/day**, 5 s resolution; tracks limited to the last 30 days; state vectors cost 1–4 credits depending on bbox | ✅ |
| ADS-B Exchange | `geo_adsbx` (optional) | RapidAPI "Community API" ~$10/month for 10k requests | ◐ |

### Ships (AIS)

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| aisstream.io | `geo_aisstream` (primary) | Free WebSocket `wss://stream.aisstream.io/v0/stream`; API key; server-side only (no browser connections); **3 connections** per account/IP; subscription must be sent within 3 s; bounding boxes required; ≤200 MMSI filter; ≤1 subscription update/s; no SLA, no replay | ✅ |
| AISHub | — | Only for contributors: you must feed your own AIS receiver (≥10 vessels, ≥90% uptime). Possible later if the owner runs a receiver. | ✅ |
| Global Fishing Watch | `geo_gfw` (optional) | Free token; 50,000 requests/day, 1.5M/month; HTTP 429 when exceeded, with 24 h / 30-day blocks; fishing-vessel focus | ✅ |
| MarineTraffic (Kpler), VesselFinder, Spire (now Kpler) | — | Sales-only / paid. Not planned. | ◐ |

### Satellite imagery

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| Copernicus Data Space Ecosystem | `geo_cdse` | Free account. Sentinel-1/2 (~10 m). OData, STAC, S3, Sentinel Hub APIs, openEO. Monthly: 10,000 Sentinel Hub requests (300/min), 50,000 COG requests, 10,000 openEO units; downloads 12 TB / rolling 30 days, then 1 MB/s; 4 concurrent connections | ✅ |
| Sentinel Hub on Planet Insights Platform | — | Paid (~€83/month Basic) | ◐ |
| SkyFi | `geo_skyfi` (M6+, manual) | Pay per image, no minimums: optical from ~$15, SAR from ~$450. API existence unconfirmed. | ◐ |
| Planet, UP42, Maxar/Vantor | — | Expensive or sales-only. Not planned. | ◐ |

### Geolocation tools (MG, 13)

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| OpenStreetMap Overpass API (public instances) | `geo_overpass` (MG.5a) | Free, no key. Default instance `overpass-api.de` (FOSSGIS): for OSM community use, one-off queries; about 10,000 queries and 1 GB of downloads a day per user; a few slots per IP, HTTP 429 when they are busy and 504 when the server sheds load; default query timeout 180 s. Heimdall: 1 query per 5 s (burst 2), one at a time, `[timeout:90]`, `[maxsize:]` 256 MiB, area cap 2,500 km², 500 hits. Other public instances (private.coffee, VK Maps) or a self-hosted one via `HEIMDALL_ADAPTER__GEO_OVERPASS__ENDPOINT`. Checked 2026-12-18 against the [Overpass manual](https://dev.overpass-api.de/overpass-doc/en/preface/commons.html) and the [OSM wiki](https://wiki.openstreetmap.org/wiki/Overpass_API). From the build sandbox the connection to overpass-api.de closes right after the tunnel opens (2026-12-18), so its fixtures are still hand-written. | ✅ |
| Overture Maps (monthly GeoParquet files) | `geo_overture` (U3, GEO-029) | Free, no account: the public bucket `overturemaps-us-west-2` (`https://overturemaps-us-west-2.s3.us-west-2.amazonaws.com/release/<release>/theme=…/type=…/`), listed with S3's `list-type=2` and read by range request with `If-Match`. No published request limit. One release a month; the bucket keeps the last two (60 days at most, [release calendar](https://docs.overturemaps.org/release-calendar/)). Used: `transportation/segment` (128 files, 73 GB), `base/{water,land,land_use,infrastructure}`, `buildings/building` (277 GB), `places/place`, `divisions/division_area`. Files are sorted by place, with bounds per file and row group and no page index; `source_tags` in the base theme holds the original OpenStreetMap tags. Attribution shown and kept in the evidence: "© OpenStreetMap contributors, Overture Maps Foundation" ([attribution](https://docs.overturemaps.org/attribution)). Heimdall: 200 requests/s (burst 400), 16 at a time, one run at a time, at most 12,000 MB per run. Checked live 2026-12-22 on release 2026-12-16.0 (13 §6.8). | ✅ |
| Nominatim (OSM) | `geo_nominatim` (MG.5a) | Free, no key. OSMF instance `nominatim.openstreetmap.org`: an absolute maximum of 1 request/s from one machine and one thread; a User-Agent or Referer that names the application (library and browser defaults are refused); results cached client-side, repeat queries get blocked; no bulk geocoding (scheduled scripts at most 4/min) and no autocomplete; attribution shown. Heimdall: 1 request/s (burst 1), one at a time, User-Agent `Heimdall-geolocation/1.0` (`HEIMDALL_ADAPTER__GEO_NOMINATIM__CLIENT_NAME`), identical requests answered from the worker's memory for a day. Checked 2026-12-18 against the [usage policy](https://operations.osmfoundation.org/policies/nominatim/); fixtures recorded and the live canary passed the same day. | ✅ |
| Mapillary API v4 | `geo_streetlevel` (MG.5c) | Free account; a client token (`HEIMDALL_ADAPTER__GEO_STREETLEVEL__ACCESS_TOKEN`, from the [developer dashboard](https://www.mapillary.com/dashboard/developers)), sent as an `Authorization: OAuth` header. `graph.mapillary.com/images` searches a `bbox` under 0.01 square degrees and returns at most 5,000 photos in no stated order; its point search stops at 50 m and prefers recent and 360° photos, so Heimdall uses the box. Limits per application: 10,000 searches and 60,000 photo lookups a minute. Pictures come from signed addresses on another host (not documented which, or for how long they hold). Heimdall: 5 requests/s (burst 5), two runs at a time, 1,000 photos per search. Checked 2026-12-22 against the [API documentation](https://www.mapillary.com/developer/api-documentation); no token was at hand, so the fixture is hand-written and the live canary has yet to run. | ❓ |
| Google Maps Street View (built, MG.5d); other web street-view viewers later (Yandex Panoramas, Baidu, Kakao, Naver, Mapy.cz, KartaView) | `geo_streetview` | Web viewer driven by the browser runtime on warm profiles (bucket `streetview`). Positions are set through the documented Maps URLs form (`/maps/@?api=1&map_action=pano&viewpoint=<lat>,<lon>&heading=&pitch=&fov=`, optional `pano=<id>`); the panorama id, its position and the camera are read back from the address the viewer settles on, the capture date from the page. No published limit for the web viewer, so the pacing is ours: 1 page per 4 s, burst 2, one run at a time, at most 40 pages per run (`max_loads`) and 12 steps per walk (`max_steps`). Consent is dismissed; challenges and sign-in walls go to the operator. Checked live 2026-12-18 (views, a walk, a pinned panorama, a position without one; about 5.5 s per view; no consent page or challenge was shown). The page needs `www.google.com`, `www.gstatic.com`, `maps.gstatic.com`, and for the picture `streetviewpixels-pa.clients6.google.com` (Google's own panoramas) and `lh3.googleusercontent.com` (visitors' photo spheres). | ✅ |
| Protomaps basemap (`.pmtiles`) | `heimdall map fetch-basemap` (MG.4) | Daily planet builds at `build.protomaps.com/<YYYYMMDD>.pmtiles`, listed at `build-metadata.protomaps.dev/builds.json` (the last week's builds are kept). The command reads only the directories and tiles it needs with HTTP range requests (4 at a time, retried with backoff on 429/5xx) and writes a local extract that the API serves. OSM data under ODbL: the map shows "© OpenStreetMap contributors". Not fetched live from the build sandbox (2026-12-18: host not reachable there). | ◐ |
| Protomaps basemap assets (fonts, sprites) | `heimdall map fetch-basemap` (MG.4) | `github.com/protomaps/basemaps-assets` over `raw.githubusercontent.com`: Noto Sans glyph ranges (256 per font, 404 for ranges a font lacks) and the v4 sprites; 8 at a time. Checked 2026-12-18 (paths answer). | ✅ |
| XYZ imagery (operator-configured) | tile service, `geo_tiles` (MG.4) | Whatever the operator sets in `HEIMDALL_MAP__IMAGERY`; each source has its own `rate` (default 2 / s, burst 4, bucket `tiles:<name>`), `route` (default `vpn`) and tile size cap (2 MB), and an `encoding` (`image`; `terrarium` or `mapbox` make it an elevation source for `geo_terrain`, hidden from the map). Tiles are cached for `refresh_days` (30); 404 is cached as "no tile". | — |
| Sun position (NOAA solar calculator algorithm, after Meeus) | `geo_suncalc` (MG.5b) | Local computation, no network and no dependency; checked against NREL SPA to within 0.06° (golden cases in `geo_suncalc/fixtures/golden_spa.json`). Rate limit only bounds CPU (10 / s). | ✅ |
| GeoCLIP (`geoclip` on PyPI) | `geo_prior` (**deferred**, GEO-018, ADR-0032) | Open-source image geolocalisation model (NeurIPS 2023); licence and model size unverified. Deferred out of MG on 2026-12-18; a Bellingcat test of 2026-10-22 (52 unpublished photos) ranked it below every frontier model but one | ❓ |
| Natural Earth admin-0, RESOLVE Ecoregions 2017 | solver data | Bundled in the backend package; see [Geolocation solver layers](#geolocation-solver-layers-bundled) | ✅ |
| DuckDuckGo, HTML results page (`html.duckduckgo.com/html/`) | `web_search` (MG.5e, GEO-023) | Chosen 2026-12-18 as the engine whose results page is most stable: server-rendered, no scripts, one `GET` (`?q=<terms>`, optional region `kl=`), about 30 results a page, class names (`.result`, `.result__a`, `.result__snippet`, `.result__url`) unchanged for years, and no consent screen; Google and Bing results pages use generated class names and challenge automation early. Result links go through the engine's own redirect (`/l/?uddg=<url>`), which the adapter unwraps; adverts (`.result--ad`, `/y.js`) are dropped. Driven through the browser kit on the warm profiles (source key `duckduckgo`); the "bots use DuckDuckGo too" challenge goes to the operator. No published limit: the adapter takes 1 search / 20 s per profile, burst 1, one run at a time. Read mode opens up to 5 result pages, one after the other with a human-paced gap, and keeps at most 200,000 characters of visible text each; it takes no search token. Checked live 2026-12-18 from a datacenter exit: a plain `GET` got the challenge (HTTP 202, `.anomaly-modal__modal`, pick-the-ducks puzzle) and a headless Chromium got a bare refusal page ("If this persists, please email us", a `mailto:error-lite+…` link), which the adapter reports as `Blocked`; so the engine wants a residential or VPN exit and a warm profile. That exit never got results: the results markup is read from current descriptions of the page, its fixtures are hand-written, and the canary has not passed yet | ◐ |
| Historical weather: Open-Meteo archive | `geo_weather`, `geo_chronolocate` (W1.3, GEO-025) | `https://archive-api.open-meteo.com/v1/archive`, no key: `latitude`, `longitude`, `start_date`, `end_date`, `hourly=<variables>`, `timeformat=unixtime` (GMT). Reanalysis by the hour: ERA5 (0.25°, from 1940, 5 days behind), ERA5-Land (0.1°), and ECMWF IFS (9 km, from 2017, no delay); the best is chosen by default. Precipitation, rain (mm) and snowfall (cm) are sums of the hour before the time stamp; snow depth is in metres. Errors are HTTP 400 with `{"error": true, "reason": …}`. Free: 600 calls a minute, 5,000 an hour, 10,000 a day, 300,000 a month; more than 10 variables or more than two weeks count as several calls. Data CC BY 4.0, named in every result. Heimdall: 1 request per 2 s, burst 2 (key `open_meteo`, both adapters), at most 366 days (1,096 for the chronolocation run) and 20 MB. The free limits are counted per address: from a shared exit (a VPN, a cloud) other people's calls can use up the day's quota, and the answer is then HTTP 429 `Daily API request limit exceeded`. Checked live 2026-12-22: answers, units and errors as documented, with values up to the end of the current day | ✅ |
| Elevation tiles: AWS Terrain Tiles (Mapzen/Tilezen "Joerd") | `geo_terrain` (MG.12b, GEO-028), through the tile service as an imagery source with `encoding: terrarium` | `https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png`: public S3 bucket in the AWS Open Data registry, no key or account, no published request limit (configured at 10 / s, burst 20). 256 px PNG tiles in Web Mercator, zooms 0–15 (16 answers 404), about 100–135 KB each; height in metres = R·256 + G + B/256 − 32768. Built from SRTM (30 m) on land between ±60°, GMTED at low zooms and high latitudes, finer national models in places (3DEP, EU-DEM, ArcticDEM and others) and ETOPO1 sea-floor depths, so sea areas are negative; a tile's `x-amz-meta-x-imagery-sources` header names what it was built from. Tiles date from 2017 and rarely change (`refresh_days` 365). The data providers ask for the attribution listed in `tilezen/joerd` `docs/attribution.md`. Checked 2026-12-18: tiles fetched, decoded and compared with a known summit (canary). Any other terrarium or Mapbox Terrain-RGB source works the same way. | ✅ |
| Satellite embeddings: AlphaEarth Foundations | `geo_embed` (W1.11, GEO-027) | Free, no account and no key: plain HTTPS reads of the public bucket `storage.googleapis.com/alphaearth_foundations` (listings, `HEAD`, range requests), although its README still says that the requester pays. Years 2017 to 2025, about 33,000 Cloud Optimized GeoTIFFs a year in UTM zones, 64 signed bytes per 10 m pixel (a value stands for sign(v) · (v / 127.5)², −128 is no data), coarser copies inside, zstd; found through the index `satellite_embedding/v1/annual/aef_index.parquet` (70 MB, of which 1.5 to 3 MB are read). About 46 MB per 10 km square and year at 10 m, a quarter of that for each step coarser. CC BY 4.0; the attribution "The AlphaEarth Foundations Satellite Embedding dataset is produced by Google and Google DeepMind." is in the layer result, its evidence record and under the map. No published request limit; Heimdall: 40 requests/s (burst 80), 8 at a time, one run at a time, at most 9 tiles per band and year. Checked 2026-12-22 on the real files (46.6 MB in 2.4 s; both canaries passed). | ✅ |
| Feature matchers | `geo_match` (MG.12a, GEO-020) | OpenCV SIFT with RANSAC (`opencv-python-headless`, Apache-2.0) first; LightGlue (Apache-2.0) with DISK (Apache-2.0) or ALIKED (BSD-3) as an option through ONNX Runtime; SuperPoint's weights carry a restrictive licence and are not used. Read 2026-12-18 from the LightGlue repository; MG.12a re-checks before adding a dependency | ◐ |

### Geolocation solver layers (bundled)

The solver (GEO-012, [13 §4.1](13-geolocation.md#41-the-solver-geo-012-mg6)) works offline from files in `backend/heimdall/geoint/data/` (about 10 MB, part of the backend package and so of every backend image). Checked 2026-12-18.

| Dataset | Used for | Source, version and licence | Conf. |
|---------|----------|-----------------------------|-------|
| Natural Earth, Admin 0 – Countries, 1:10m | Country units with ISO 3166-1 alpha-2 codes (`country_in`, `country_not_in`, `driving_side`) | v5.1.2, `ne_10m_admin_0_countries.geojson` from `github.com/nvkelso/natural-earth-vector` at tag `v5.1.2`. Public domain | ✅ |
| Natural Earth, Admin 0 – Map Subunits, 1:10m | Territories that carry an ISO code of their own but are filed under another country (French Guiana, Réunion, Svalbard, …) | v5.1.2, `ne_10m_admin_0_map_subunits.geojson`, same repository. Public domain | ✅ |
| Natural Earth, Admin 0 – Breakaway, Disputed Areas, 1:10m | Areas that count for more than one country code | v5.1.2, `ne_10m_admin_0_disputed_areas.geojson`, same repository. Public domain | ✅ |
| RESOLVE Ecoregions 2017 | The 14 terrestrial biomes (`biome`) | `Ecoregions2017.zip` from `storage.googleapis.com/teow2016/` (ecoregions.appspot.com). CC BY 4.0. Credit: Dinerstein et al. (2017), "An Ecoregion-Based Approach to Protecting Half the Terrestrial Realm", BioScience 67(6), doi:10.1093/biosci/bix014; Ecoregions 2017 © Resolve | ✅ |
| Left-driving countries | `driving_side` | `driving_side.json`: 75 ISO codes compiled by hand, cross-checked against worldstandards.eu's list on 2026-12-18 | ◐ |

- **Files.** `countries.wkb.gz` (4,290 polygons, 4.0 MB) and `biomes.wkb.gz` (the ecoregions dissolved to biomes, 32,179 polygons, 4.0 MB) are what candidates are tested against. `countries_coarse.wkb.gz` (0.5 MB, generalised to about 5 km) and `biomes_coarse.wkb.gz` (1.8 MB, about 10 km, without patches under about 100 km²) are what the candidate space is drawn from. `layers.json` records each source's URL, licence, credit and SHA-256, the country codes of every polygon, the biome of every polygon, and the SHA-256 of each layer file, which the solver checks when it loads them.
- **Build.** `scripts/build_geoint_data.py`, run from `backend/` on downloaded copies of the four sources (it does no network itself and takes about six minutes). The tables that decide codes (features without an ISO code, subunits, overlaps) are in the script. Rebuilding changes the hashes in `layers.json` and may change the solver's golden results, so a rebuild goes with a rerun of `tests/unit/test_geoint_solver.py`.
- **Country codes.** A unit can carry more than one code and units can overlap: a place counts for every code of every unit it lies in. Every ISO code Natural Earth assigns is covered.

### Conflict events

| Source | Adapter | Access / limits | Conf. |
|--------|---------|-----------------|-------|
| GDELT | `geo_gdelt` | Free; raw files, DOC/GEO APIs, BigQuery. Rate limits ❓ | ◐ |
| ACLED | `geo_acled` | Free myACLED account, but **a public email domain (e.g. Gmail) gets only the Open tier**; API access may need a request. Bans scraping, so use the API or exports. Check what your account gets before building. | ◐ |

## Graph and interop references

| Project | Relevance | Status | Conf. |
|---------|-----------|--------|-------|
| FollowTheMoney | Entity schema ([ADR-0005](adr/0005-followthemoney-entity-schema.md)) | Active | ✅ |
| OpenAleph (DARC) | FtM-based investigation platform; an interop target | Active soft fork of Aleph; open source (licence ❓) | ◐ |
| Aleph (OCCRP) | — | Open-source maintenance ended after Dec 2025; OCCRP moved to Aleph Pro | ◐ |
| OpenCTI | Possible threat-intel export target | Community Edition Apache-2.0; active | ◐ |
| Gephi | Offline analysis of graph exports | 0.11.2 (2026-05-09) | ◐ |
