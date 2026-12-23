import { act, fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  AdapterOut,
  FusedGroup,
  FusionOut,
  JobIn,
  JobOut,
  ResultOut,
  RunOut,
} from "@/api/gen/types.gen"
import { FakeEventSource } from "@/test/event-source"
import { api, demoAdapter, makeEvidence, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = "01K6CASE000000000000000001"
const VIDEO = "f".repeat(64)
const F1 = "1".repeat(64)
const F2 = "2".repeat(64)
const F3 = "3".repeat(64)
const CROP = "c".repeat(64)
const base = makeJob().runs[0]

function adapter(
  name: string,
  title: string,
  over: Partial<AdapterOut> = {}
): AdapterOut {
  return { ...demoAdapter, name, title, kind: "browser", ...over }
}
const ADAPTERS = [
  adapter("revimg_yandex", "Yandex Images"),
  adapter("revimg_google_lens", "Google Lens"),
  adapter("revimg_tineye", "TinEye", {
    enabled: false,
    off_reason: "turned off",
  }),
]

function run(over: Partial<RunOut>): RunOut {
  return { ...base, ...over }
}

function keyframe(sha256: string, t: number): ResultOut {
  return {
    id: `k${t}`,
    run_id: "01K6RUNKEYS",
    kind: "Keyframe",
    payload: {
      sha256,
      video_sha256: VIDEO,
      timestamp_s: t,
      reason: "scene",
      scene_score: 0.9,
      phash: "0",
      width: 320,
      height: 180,
    },
    created_at: "2026-10-10T00:00:00Z",
  }
}

const keyframesJob: JobOut = makeJob({
  id: "01K6JOBKEYS",
  recipe: "reverse_video_search",
  input: { video_sha256: VIDEO },
  runs: [
    run({
      id: "01K6RUNKEYS",
      adapter: "media_keyframes",
      input: { video_sha256: VIDEO },
      queue: "media",
    }),
  ],
})

type Posted = { body: JobIn }

/** What GET /api/fusion returns for a job without thumbnails: one group per page, best rank first. */
function fusionOf(job: JobOut, results: ResultOut[]): FusionOut {
  const adapterOf = new Map(job.runs.map((r) => [r.id, r.adapter]))
  const groups: FusedGroup[] = results
    .filter((r) => r.kind === "RevImgHit")
    .map((r) => {
      const h = r.payload as {
        frame_sha256: string
        rank: number
        page_url: string
        page_title?: string
        match_type: string
      }
      const engine = (adapterOf.get(r.run_id) ?? "").replace("revimg_", "")
      const exact = h.match_type === "exact"
      return {
        key: h.page_url,
        canonical_url: h.page_url,
        page_url: h.page_url,
        page_title: h.page_title,
        engines: [engine],
        frames: [h.frame_sha256],
        match_types: [h.match_type],
        best_rank: h.rank,
        urls: [h.page_url],
        hits: [{ ...h, engine }],
        score: {
          engines: 1,
          frames: 1,
          exact,
          engine_points: 2,
          frame_points: 1,
          exact_points: exact ? 2 : 0,
          total: exact ? 5 : 3,
        },
      }
    })
    .sort((a, b) => a.best_rank - b.best_rank)
  return {
    job_id: job.id,
    case_id: CASE,
    job_status: job.status,
    hits: groups.length,
    thumbnails_pending: false,
    weights: {
      engine_weight: 2,
      frame_weight: 1,
      exact_match_bonus: 2,
      phash_max_distance: 6,
    },
    groups,
    computed_at: "2026-10-10T00:00:00Z",
  }
}

/** Serves jobs by id and records every job the page starts. */
function serveJobs(
  jobs: JobOut[],
  results: Record<string, ResultOut[]>,
  posted: Posted[],
  created = "01K6JOBNEW"
) {
  server.use(
    http.get(api("/adapters"), () =>
      HttpResponse.json([demoAdapter, ...ADAPTERS])
    ),
    http.get(api("/jobs/:id"), ({ params }) => {
      const job = jobs.find((j) => j.id === params.id)
      return job
        ? HttpResponse.json(job)
        : HttpResponse.json(
            { title: "Not found", status: 404 },
            { status: 404 }
          )
    }),
    http.get(api("/jobs/:id/results"), ({ params }) =>
      HttpResponse.json(results[String(params.id)] ?? [])
    ),
    http.get(api("/fusion/:id"), ({ params }) => {
      const job = jobs.find((j) => j.id === params.id)
      return job
        ? HttpResponse.json(fusionOf(job, results[job.id] ?? []))
        : HttpResponse.json(
            { title: "Not found", status: 404 },
            { status: 404 }
          )
    }),
    http.get(api("/evidence/:sha"), ({ params }) => {
      const sha = String(params.sha)
      if (sha === CROP)
        return HttpResponse.json(
          makeEvidence({
            sha256: sha,
            original_name: "crop.png",
            derived_from_sha256: F2,
            transform: { op: "crop" },
          })
        )
      const t = { [F1]: 0, [F2]: 15, [F3]: 30 }[sha]
      return HttpResponse.json(
        makeEvidence({
          sha256: sha,
          mime: "image/jpeg",
          derived_from_sha256: VIDEO,
          transform:
            t === undefined ? null : { op: "keyframe", timestamp_s: t },
        })
      )
    }),
    http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
      posted.push({ body: (await request.json()) as JobIn })
      return HttpResponse.json({ job_id: created }, { status: 202 })
    })
  )
}

describe("video workspace (MV-001)", () => {
  it("streams frames in, then searches the chosen frames on the engines that are on", async () => {
    const posted: Posted[] = []
    const results: Record<string, ResultOut[]> = {
      [keyframesJob.id]: [keyframe(F2, 15)],
    }
    serveJobs([keyframesJob], results, posted)
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/jobs/${keyframesJob.id}`)

    expect(
      await screen.findByRole("heading", { name: "Pick frames to search" })
    ).toBeInTheDocument()
    expect(screen.getByLabelText("Source video")).toHaveAttribute(
      "src",
      `/api/evidence/${VIDEO}/content?case_id=${CASE}`
    )
    expect(
      await screen.findByRole("button", { name: "0:15.0" })
    ).toBeInTheDocument()

    // A new frame arrives live.
    results[keyframesJob.id] = [keyframe(F1, 0), keyframe(F2, 15)]
    const source = FakeEventSource.latest()
    act(() =>
      source.emit({
        id: 1,
        job_id: keyframesJob.id,
        run_id: "01K6RUNKEYS",
        adapter: "media_keyframes",
        type: "result",
        ts: "2026-10-10T00:00:01Z",
        payload: {},
      })
    )
    const first = await screen.findByRole("button", { name: "0:00.0" })
    const strip = screen.getByRole("list", { name: "Frames" })
    expect(
      within(strip)
        .getAllByRole("button", { pressed: false })
        .map((b) => b.getAttribute("aria-label"))
    ).toEqual(["0:00.0", "0:15.0"])

    await user.click(first)
    await user.click(screen.getByRole("button", { name: "0:15.0" }))
    expect(first).toHaveAttribute("aria-pressed", "true")

    // TinEye is off platform-wide; Google Lens is switched off for this search.
    expect(
      screen.getByRole("switch", { name: "Search with TinEye" })
    ).toHaveAttribute("data-disabled")
    await user.click(
      screen.getByRole("switch", { name: "Search with Google Lens" })
    )
    await user.click(
      screen.getByRole("button", { name: "Search 2 frames on 1 engine" })
    )

    await waitFor(() => expect(posted).toHaveLength(1))
    expect(posted[0].body).toEqual({
      adapters: ["revimg_yandex"],
      input: { max_results: 50 },
      each: [{ image_sha256: F1 }, { image_sha256: F2 }],
      recipe: "reverse_video_search",
    })
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        `/cases/${CASE}/jobs/01K6JOBNEW`
      )
    )
    expect(
      window.localStorage.getItem("heimdall:reverse-search:engines-off")
    ).toBe('["revimg_google_lens"]')
  })

  it("crops a frame into derived evidence and adds it to the frames", async () => {
    const posted: Posted[] = []
    const done = makeJob({
      id: "01K6JOBCROP",
      status: "succeeded",
      runs: [
        run({ id: "01K6RUNCROP", adapter: "media_crop", status: "succeeded" }),
      ],
    })
    serveJobs(
      [
        {
          ...keyframesJob,
          status: "succeeded",
          runs: [{ ...keyframesJob.runs[0], status: "succeeded" }],
        },
        done,
      ],
      {
        [keyframesJob.id]: [keyframe(F2, 15)],
        [done.id]: [
          {
            id: "c1",
            run_id: "01K6RUNCROP",
            kind: "Crop",
            payload: {
              sha256: CROP,
              source_sha256: F2,
              x: 10,
              y: 20,
              width: 100,
              height: 50,
            },
            created_at: "2026-10-10T00:00:00Z",
          },
        ],
      },
      posted,
      done.id
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/jobs/${keyframesJob.id}`)
    // UI-006: every keyframe can open a geolocation investigation.
    expect(
      await screen.findByRole("button", { name: "Geolocate 0:15.0" })
    ).toBeInTheDocument()
    await user.click(await screen.findByRole("button", { name: "Crop 0:15.0" }))

    const dialog = await screen.findByRole("dialog")
    const img = within(dialog).getByAltText("Frame to crop")
    Object.defineProperty(img, "naturalWidth", { value: 320 })
    Object.defineProperty(img, "naturalHeight", { value: 180 })
    fireEvent.load(img)
    const field = (name: string) => within(dialog).getByLabelText(name)
    await user.type(field("Left"), "10")
    await user.clear(field("Top"))
    await user.type(field("Top"), "20")
    await user.clear(field("Width"))
    await user.type(field("Width"), "100")
    await user.clear(field("Height"))
    await user.type(field("Height"), "50")
    await user.click(within(dialog).getByRole("button", { name: "Crop frame" }))

    await waitFor(() => expect(posted).toHaveLength(1))
    expect(posted[0].body).toEqual({
      adapters: ["media_crop"],
      input: { image_sha256: F2, x: 10, y: 20, width: 100, height: 50 },
    })
    const source = FakeEventSource.latest()
    expect(source.url).toBe(`/api/jobs/${done.id}/events`)
    act(() =>
      source.emit({
        id: 1,
        job_id: done.id,
        run_id: null,
        adapter: null,
        type: "job_status",
        ts: "2026-10-10T00:00:01Z",
        payload: { status: "succeeded" },
      })
    )
    const crop = await screen.findByRole("button", { name: "Crop of 0:15.0" })
    expect(crop).toHaveAttribute("aria-pressed", "true") // a new crop is chosen for the search
    expect(router.state.location.search).toEqual({ crops: [CROP] })
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
  })
})

describe("search results (MV-001/003/009)", () => {
  const search = makeJob({
    id: "01K6JOBSRCH",
    recipe: "reverse_video_search",
    input: {
      max_results: 50,
      each: [{ image_sha256: F1 }, { image_sha256: F3 }],
    },
    runs: [
      run({
        id: "01K6RUNY1",
        adapter: "revimg_yandex",
        queue: "browser",
        status: "succeeded",
        input: { image_sha256: F1 },
      }),
      run({
        id: "01K6RUNG1",
        adapter: "revimg_google_lens",
        queue: "browser",
        status: "running",
        input: { image_sha256: F1 },
      }),
      run({
        id: "01K6RUNY3",
        adapter: "revimg_yandex",
        queue: "browser",
        status: "failed",
        error_class: "Blocked",
        error_message: "challenge page",
        input: { image_sha256: F3 },
      }),
      run({
        id: "01K6RUNG3",
        adapter: "revimg_google_lens",
        queue: "browser",
        status: "queued",
        input: { image_sha256: F3 },
      }),
    ],
  })
  const hit = (
    id: string,
    runId: string,
    frame: string,
    rank: number,
    url: string,
    title: string
  ): ResultOut => ({
    id,
    run_id: runId,
    kind: "RevImgHit",
    payload: {
      engine: "x",
      frame_sha256: frame,
      rank,
      page_url: url,
      canonical_url: url,
      page_title: title,
      match_type: "exact",
    },
    created_at: "2026-10-10T00:00:00Z",
  })

  it("shows each engine's state per frame, its results live, and captures a page", async () => {
    const posted: Posted[] = []
    const results: Record<string, ResultOut[]> = {
      [search.id]: [
        hit(
          "h1",
          "01K6RUNY1",
          F1,
          1,
          "https://news.example/fire",
          "Grain terminal fire"
        ),
      ],
    }
    serveJobs([search], results, posted, "01K6JOBCAPT")
    const captured: unknown[] = []
    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([
          ...ADAPTERS,
          adapter("capture_page", "Page capture"),
        ])
      ),
      http.post(api(`/cases/${CASE}/captures`), async ({ request }) => {
        captured.push(await request.json())
        return HttpResponse.json({ job_id: "01K6JOBCAPT" }, { status: 202 })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/jobs/${search.id}`)

    expect(
      await screen.findByRole("heading", { name: "Reverse search results" })
    ).toBeInTheDocument()
    expect(
      await screen.findByRole("heading", { name: "2 frames on 2 engines" })
    ).toBeInTheDocument()
    const grid = screen.getByRole("region", { name: "Engines and frames" })
    expect(
      await within(grid).findByRole("columnheader", { name: "Yandex Images" })
    ).toBeInTheDocument()
    expect(within(grid).getByText("Blocked")).toBeInTheDocument()
    expect(within(grid).getByText("1 result")).toBeInTheDocument()

    const link = await screen.findByRole("link", {
      name: "Grain terminal fire",
    })
    expect(link).toHaveAttribute("href", "https://news.example/fire")
    expect(link).toHaveAttribute("rel", "noreferrer noopener")

    // Google Lens asks for the operator, then reports a result.
    const source = FakeEventSource.latest()
    act(() =>
      source.emit({
        id: 5,
        job_id: search.id,
        run_id: "01K6RUNG1",
        adapter: "revimg_google_lens",
        type: "needs_human",
        ts: "2026-10-10T00:00:01Z",
        payload: { reason: "CAPTCHA" },
      })
    )
    expect(
      await screen.findByRole("link", { name: "Open live browser" })
    ).toHaveAttribute(
      "href",
      `/cases/${CASE}/jobs/${search.id}/handoff/01K6RUNG1`
    )
    results[search.id] = [
      ...results[search.id],
      hit(
        "h2",
        "01K6RUNG1",
        F1,
        2,
        "https://archive.example/post",
        "Archived post"
      ),
    ]
    act(() =>
      source.emit({
        id: 6,
        job_id: search.id,
        run_id: "01K6RUNG1",
        adapter: "revimg_google_lens",
        type: "result",
        ts: "2026-10-10T00:00:02Z",
        payload: {},
      })
    )
    expect(
      await screen.findByRole("link", { name: "Archived post" })
    ).toBeInTheDocument()

    // Filter by engine.
    await user.click(screen.getByRole("button", { name: /^Yandex Images/ }))
    expect(
      screen.queryByRole("link", { name: "Archived post" })
    ).not.toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: /^All engines/ }))

    // Filter by frame: the second frame has no results yet.
    await user.click(within(grid).getByRole("button", { name: /0:30.0/ }))
    expect(
      screen.getByText("Results appear here as each engine finishes.")
    ).toBeInTheDocument()
    await user.click(within(grid).getByRole("button", { name: /0:30.0/ }))

    const row = screen
      .getByRole("link", { name: "Grain terminal fire" })
      .closest("tr") as HTMLElement
    await user.click(within(row).getByRole("button", { name: "Capture page" }))
    await waitFor(() => expect(captured).toHaveLength(1))
    expect(captured).toEqual([{ url: "https://news.example/fire" }])
    expect(
      await within(row).findByRole("button", { name: "Capturing" })
    ).toBeDisabled()
  })

  it("shows fused results with the score's parts, merged pages and proxied thumbnails (MV-004/005)", async () => {
    const thumb = "https://avatars.example-cdn.net/i?id=7"
    const group: FusedGroup = {
      key: "https://news.example/fire",
      canonical_url: "https://news.example/fire",
      page_url: "https://news.example/fire",
      page_title: "Grain terminal fire",
      domain: "news.example",
      thumb_url: thumb,
      thumb_sha256: "9".repeat(64),
      engines: ["google_lens", "yandex"],
      frames: [F1, F3],
      match_types: ["exact", "unknown"],
      earliest: "2019-05-01T00:00:00Z",
      best_rank: 1,
      urls: ["https://news.example/fire", "https://mirror.example/copy"],
      hits: [
        {
          engine: "yandex",
          frame_sha256: F1,
          rank: 1,
          page_url: "https://news.example/fire",
          match_type: "unknown",
        },
        {
          engine: "google_lens",
          frame_sha256: F3,
          rank: 2,
          page_url: "https://mirror.example/copy",
          match_type: "exact",
        },
      ],
      hints: { yandex: ["Fire at the grain terminal"] },
      score: {
        engines: 2,
        frames: 2,
        exact: true,
        engine_points: 4,
        frame_points: 2,
        exact_points: 2,
        total: 8,
      },
    }
    const results = {
      [search.id]: [
        hit(
          "h1",
          "01K6RUNY1",
          F1,
          1,
          "https://news.example/fire",
          "Grain terminal fire"
        ),
      ],
    }
    serveJobs([{ ...search, status: "succeeded" }], results, [])
    server.use(
      http.get(api("/fusion/:id"), () =>
        HttpResponse.json({
          ...fusionOf(search, []),
          hits: 2,
          thumbnails_pending: true,
          groups: [group],
        })
      )
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/jobs/${search.id}`)

    const link = await screen.findByRole("link", {
      name: "Grain terminal fire",
    })
    const row = link.closest("tr") as HTMLElement
    expect(
      within(row).getByText(/1 more page with this picture/)
    ).toBeInTheDocument()
    expect(
      within(row).getByText("Fire at the grain terminal")
    ).toBeInTheDocument()
    expect(
      within(row).getByText("Google Lens, Yandex Images")
    ).toBeInTheDocument()
    expect(within(row).getByText("0:00.0, 0:30.0")).toBeInTheDocument()
    expect(within(row).getByText("1 May 2019")).toBeInTheDocument()
    expect(
      within(row).getByLabelText(
        "Score 8: 4 for 2 engines, 2 for 2 frames, 2 exact match"
      )
    ).toHaveTextContent("8")
    expect(
      within(row).getByText("4 for 2 engines + 2 for 2 frames + 2 exact match")
    ).toBeInTheDocument()
    const img = row.querySelector("img") as HTMLImageElement
    expect(img.getAttribute("src")).toBe(
      `/api/thumbs?case_id=${CASE}&url=${encodeURIComponent(thumb)}`
    )
    expect(screen.getByText("Fetching thumbnails")).toBeInTheDocument()

    // The frame filter keeps groups that include the frame.
    const grid = screen.getByRole("region", { name: "Engines and frames" })
    await user.click(within(grid).getByRole("button", { name: /0:30.0/ }))
    expect(
      screen.getByRole("link", { name: "Grain terminal fire" })
    ).toBeInTheDocument()

    await user.click(within(grid).getByRole("button", { name: /0:30.0/ }))

    // By engine: each engine's own results with their rank.
    await user.click(screen.getByRole("button", { name: "By engine" }))
    expect(
      screen.getByRole("columnheader", { name: "Rank" })
    ).toBeInTheDocument()
    expect(
      screen.queryByRole("columnheader", { name: "Score" })
    ).not.toBeInTheDocument()
  })

  it("adds a fused result to the graph, then shows it as in the graph (MV-009)", async () => {
    const results = {
      [search.id]: [
        hit(
          "h1",
          "01K6RUNY1",
          F1,
          1,
          "https://news.example/fire",
          "Grain terminal fire"
        ),
      ],
    }
    serveJobs([{ ...search, status: "succeeded" }], results, [])
    const added: unknown[] = []
    let inGraph: string[] = []
    server.use(
      http.get(api("/fusion/:id"), () => {
        const fused = fusionOf(search, results[search.id])
        return HttpResponse.json({
          ...fused,
          groups: fused.groups.map((g) => ({ ...g, entity_ids: inGraph })),
        })
      }),
      http.post(api("/fusion/:id/graph"), async ({ request }) => {
        added.push(await request.json())
        inGraph = ["hd-0123"]
        return HttpResponse.json({
          entities: [
            { id: "hd-0123", caption: "Grain terminal fire", created: true },
          ],
        })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/jobs/${search.id}`)

    const row = (
      await screen.findByRole("link", { name: "Grain terminal fire" })
    ).closest("tr") as HTMLElement
    await user.click(within(row).getByRole("button", { name: "Add to graph" }))
    await waitFor(() =>
      expect(added).toEqual([{ key: "https://news.example/fire" }])
    )
    const link = await within(row).findByRole("link", { name: "In graph" })
    expect(link.getAttribute("href")).toBe(`/cases/${CASE}/graph`)
  })

  it("keeps offering the pages of a group that aren't in the graph yet (MV-009)", async () => {
    serveJobs([{ ...search, status: "succeeded" }], {}, [])
    const two: FusedGroup = {
      ...fusionOf(search, [
        hit(
          "h1",
          "01K6RUNY1",
          F1,
          1,
          "https://news.example/fire",
          "Grain terminal fire"
        ),
      ]).groups[0],
      urls: ["https://news.example/fire", "https://mirror.example/copy"],
      // The first page was captured on its own, so only it is an entity.
      entity_ids: ["hd-0123"],
    }
    server.use(
      http.get(api("/fusion/:id"), () =>
        HttpResponse.json({ ...fusionOf(search, []), groups: [two] })
      )
    )
    await renderApp(`/cases/${CASE}/jobs/${search.id}`)
    const row = (
      await screen.findByRole("link", { name: "Grain terminal fire" })
    ).closest("tr") as HTMLElement
    expect(
      within(row).getByRole("button", { name: "Add 1 more" })
    ).toBeInTheDocument()
    expect(
      within(row).queryByRole("link", { name: "In graph" })
    ).not.toBeInTheDocument()
  })

  it("offers no capture action while page capture is not installed", async () => {
    serveJobs(
      [{ ...search, status: "succeeded" }],
      {
        [search.id]: [
          hit(
            "h1",
            "01K6RUNY1",
            F1,
            1,
            "https://news.example/fire",
            "Grain terminal fire"
          ),
        ],
      },
      []
    )
    await renderApp(`/cases/${CASE}/jobs/${search.id}`)
    await screen.findByRole("link", { name: "Grain terminal fire" })
    expect(
      screen.queryByRole("button", { name: "Capture page" })
    ).not.toBeInTheDocument()
  })
})

describe("reverse image search (MV-006)", () => {
  it("searches an image from the case, and sends a video to its keyframes", async () => {
    const posted: Posted[] = []
    serveJobs(
      [keyframesJob],
      { [keyframesJob.id]: [] },
      posted,
      keyframesJob.id
    )
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({
          items: [
            makeEvidence({
              sha256: F1,
              mime: "image/jpeg",
              original_name: "screenshot.jpg",
            }),
            makeEvidence({
              sha256: VIDEO,
              mime: "video/mp4",
              original_name: "clip.mp4",
            }),
          ],
          next_cursor: null,
        })
      ),
      http.get(api("/evidence/:sha"), ({ params }) =>
        HttpResponse.json(
          makeEvidence({
            sha256: String(params.sha),
            mime: "image/jpeg",
            original_name: "screenshot.jpg",
          })
        )
      )
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/reverse-search`)
    await user.click(
      await screen.findByRole("button", { name: "screenshot.jpg" })
    )
    expect(router.state.location.search).toEqual({ images: [F1] })
    const chosen = screen.getByRole("region", { name: "Images to search" })
    expect(
      await within(chosen).findByRole("button", { name: "screenshot.jpg" })
    ).toBeInTheDocument()

    await user.click(
      await screen.findByRole("button", { name: "Search 1 frame on 2 engines" })
    )
    await waitFor(() => expect(posted).toHaveLength(1))
    expect(posted[0].body).toEqual({
      adapters: ["revimg_google_lens", "revimg_yandex"],
      input: { max_results: 50 },
      each: [{ image_sha256: F1 }],
      recipe: "reverse_image_search",
    })
  })

  it("turns a video into keyframes and opens the video workspace", async () => {
    const posted: Posted[] = []
    serveJobs(
      [keyframesJob],
      { [keyframesJob.id]: [] },
      posted,
      keyframesJob.id
    )
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({
          items: [
            makeEvidence({
              sha256: VIDEO,
              mime: "video/mp4",
              original_name: "clip.mp4",
            }),
          ],
          next_cursor: null,
        })
      )
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/evidence?view=list`)
    await user.click(
      await screen.findByRole("button", { name: "Pick frames to search" })
    )
    await waitFor(() => expect(posted).toHaveLength(1))
    expect(posted[0].body).toEqual({
      adapters: ["media_keyframes"],
      input: { video_sha256: VIDEO },
      recipe: "reverse_video_search",
    })
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        `/cases/${CASE}/jobs/${keyframesJob.id}`
      )
    )
  })
})
