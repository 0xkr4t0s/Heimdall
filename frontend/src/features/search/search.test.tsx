import { act, fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  AdapterOut,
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
    const { router } = await renderApp(`/cases/${CASE}/evidence`)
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
