# 0019 — Result thumbnails are fetched by an adapter and served from the case's copy

- **Status:** Proposed
- **Date:** 2026-10-11
- **Related requirements:** MV-004, MV-005, EVD-008, NFR-009; 06 §2 and §5, 07 §2 (`GET /api/thumbs`)

## Context
Fusion (MV-004) merges result groups whose thumbnails look alike, so it needs a pHash of each hit's thumbnail, and the UI has to show those thumbnails without the operator's browser contacting the engines' CDNs (06 §5). 07 listed `GET /api/thumbs?url=` as a "cached, egress-routed" proxy, which reads as the API fetching third-party URLs itself. That conflicts with two hard rules: the API never calls external services (every source goes behind an adapter), and all outbound traffic goes through `core.egress` with a rate limit, failing closed when the route is down. An API-side fetch would also run inside a request, with no retry, rate limit, cancellation or provenance.

## Decision
- **A `media_thumbs` adapter** (kind `api`, `default` queue, `vpn` route, source `thumbs`) fetches a list of thumbnail URLs through `ctx.http`. Every hop is checked with `check_public_url` (redirects are followed by hand), bodies are capped at 2 MB, and anything Pillow can't read as JPEG, PNG, WebP, GIF or BMP is skipped. Each thumbnail is captured as an evidence item (`origin` download, `source_url` the URL the engine listed), so the evidence store gives it its pHash, like every image.
- **The job runner adds the run.** When an engine run succeeds, `jobs.thumbs.add_thumbs_run` adds one `media_thumbs` run to the same job for the hits' thumbnail URLs the case doesn't already hold and no other run of the job has asked for. The job, and its SSE stream, ends only once fusion has every pHash it can get. The adapter can be switched off like any other; fusion then groups by page only.
- **`GET /api/fusion/{job_id}`** is computed on each call from the job's `RevImgHit` results and the case's thumbnail copies, so it shows the results so far while engines are still running. `RevImgHit.thumb_phash` stays unset; the pHash lives on the evidence item.
- **`GET /api/thumbs?case_id=&url=`** serves the case's copy of a thumbnail (image types only, `sandbox` CSP, private cache), and 404 until `media_thumbs` has fetched it. The API itself makes no outbound request.

## Alternatives considered
- **Fetch in the API, through `core.egress`:** what 07 first described. Simple for the UI, but it breaks the adapter rule and leaves the fetches without rate limits, retries or provenance; a slow CDN would hold API requests open.
- **Fetch inside each engine adapter:** the hits and the thumbnails would arrive together, but `ctx.http` takes a token from the engine's bucket for each request (Yandex: 1 per 25 s), so 50 thumbnails would take 20 minutes.
- **A separate fusion job:** keeps the search job's runs to engines only, but the UI would have to find and follow a second job, and the search wouldn't be "done" when its job is.

## Consequences
- Thumbnails are case evidence: they show in the evidence list and can be verified and tombstoned like anything else. A deleted thumbnail drops out of fusion and the proxy.
- The search job contains `media_thumbs` runs next to the engine runs; the UI tells them apart by the `revimg_` prefix.
- Google Lens "Exact matches" gives no thumbnail URL (in the recorded page its images are 1×1 `data:` placeholders that script fills in), so Lens hits group by page only until its parser reads one.
- Looking thumbnails up by `source_url` is a scan of the case's evidence rows; an index on `(case_id, source_url)` can follow if cases grow large.
