import { act, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  AdapterOut,
  JobOut,
  RecipeBrief,
  RecipeOut,
  RecipeStep,
} from "@/api/gen/types.gen"
import { FakeEventSource } from "@/test/event-source"
import { api, demoAdapter, makeEvidence, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = "01K6CASE000000000000000001"
const VIDEO = "f".repeat(64)
const F1 = "1".repeat(64)
const F2 = "2".repeat(64)
const base = makeJob().runs[0]

function step(
  key: string,
  title: string,
  status: RecipeStep["status"],
  notes: string[] = []
): RecipeStep {
  return {
    key,
    title,
    status,
    notes,
    runs: [],
    chosen: [],
    investigation_id: null,
  }
}

const waiting: RecipeBrief = {
  phase: "waiting",
  question: {
    step: "frames",
    prompt: "Pick the frames to search.",
    min: 1,
    max: 1,
  },
  steps: [
    step("save", "Save the video", "done"),
    step("inspect", "Metadata and frames", "done", [
      "Content Credentials is off (turned off)",
    ]),
    step("frames", "Pick frames", "waiting"),
    step("search", "Search the frames", "pending"),
    step("geolocate", "Open a geolocation", "pending"),
  ],
}

function videoJob(over: Partial<JobOut> = {}): JobOut {
  return makeJob({
    id: "01K6JOBVIDEO",
    recipe: "new_video",
    input: { url: "https://video.example/1" },
    recipe_run: waiting,
    runs: [
      { ...base, id: "r1", adapter: "media_ingest", status: "succeeded" },
      {
        ...base,
        id: "r2",
        adapter: "media_keyframes",
        status: "succeeded",
        input: { video_sha256: VIDEO },
      },
    ],
    ...over,
  })
}

const engine: AdapterOut = {
  ...demoAdapter,
  name: "revimg_yandex",
  title: "Yandex Images",
  kind: "browser",
}

function serve(job: () => JobOut) {
  const keyframe = (sha256: string, timestamp_s: number) => ({
    id: `k${timestamp_s}`,
    run_id: "r2",
    kind: "Keyframe",
    payload: { sha256, timestamp_s, width: 320, height: 180 },
    created_at: "2026-10-10T00:00:00Z",
  })
  server.use(
    http.get(api("/adapters"), () => HttpResponse.json([demoAdapter, engine])),
    http.get(api(`/cases/${CASE}/jobs`), () =>
      HttpResponse.json({ items: [job()], next_cursor: null })
    ),
    http.get(api("/jobs/:id"), () => HttpResponse.json(job())),
    http.get(api("/jobs/:id/results"), () =>
      HttpResponse.json([keyframe(F1, 0), keyframe(F2, 15)])
    ),
    http.get(api("/evidence/:sha"), ({ params }) =>
      HttpResponse.json(makeEvidence({ sha256: String(params.sha) }))
    ),
    http.get(api("/fusion/:id"), () =>
      HttpResponse.json({
        job_id: job().id,
        case_id: CASE,
        job_status: "running",
        hits: 0,
        thumbnails_pending: false,
        weights: {
          engine_weight: 2,
          frame_weight: 1,
          exact_match_bonus: 2,
          phash_max_distance: 6,
        },
        groups: [],
        computed_at: "2026-10-10T00:00:00Z",
      })
    )
  )
}

describe("recipes (CORE-013)", () => {
  it("shows the steps of a recipe's job and that it waits for the operator", async () => {
    serve(() => videoJob())
    await renderApp(`/cases/${CASE}/jobs`)
    const card = within(
      await screen.findByRole("region", {
        name: "New video: https://video.example/1",
      })
    )
    const steps = within(card.getByRole("list", { name: "Steps" }))
    expect(steps.getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "1Save the videoDone",
      "2Metadata and framesDoneContent Credentials is off (turned off)",
      "3Pick framesNeeds you",
      "4Search the framesTo come",
      "5Open a geolocationTo come",
    ])
    // The job runs, but nothing goes on until the frames are picked.
    expect(card.queryByText("Running")).toBeNull()
    expect(card.getByRole("link", { name: "Pick frames" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/jobs/01K6JOBVIDEO`
    )
  })

  it("answers with the picked frames and goes on in the same job", async () => {
    let job = videoJob()
    serve(() => job)
    let answer: unknown
    server.use(
      http.post(
        api("/jobs/01K6JOBVIDEO/recipe/answer"),
        async ({ request }) => {
          answer = await request.json()
          job = videoJob({
            recipe_run: {
              phase: "running",
              question: null,
              steps: [
                ...waiting.steps.slice(0, 2),
                step("frames", "Pick frames", "done"),
                step("search", "Search the frames", "running"),
                step("geolocate", "Open a geolocation", "pending"),
              ],
            },
            runs: [
              ...job.runs,
              {
                ...base,
                id: "r3",
                adapter: "revimg_yandex",
                input: { image_sha256: F2 },
              },
            ],
          })
          return HttpResponse.json({}, { status: 202 })
        }
      )
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/jobs/01K6JOBVIDEO`)
    await screen.findByRole("heading", { name: "Pick frames to search" })
    await user.click(await screen.findByRole("button", { name: "0:00.0" }))
    await user.click(screen.getByRole("button", { name: "0:15.0" }))
    // The recipe takes one frame, whatever this many engines would allow.
    expect(
      screen.getByText("One search takes at most 1 frame with 1 engine.")
    ).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "0:00.0" }))
    await user.click(
      screen.getByRole("switch", {
        name: "Also open a geolocation on the first frame",
      })
    )
    await user.click(
      screen.getByRole("button", { name: "Search 1 frame on 1 engine" })
    )
    expect(
      await screen.findByRole("heading", { name: "Reverse search results" })
    ).toBeInTheDocument()
    expect(answer).toEqual({
      chosen: [F2],
      input: { engines: ["revimg_yandex"], geolocate: true },
    })
    expect(screen.getByRole("list", { name: "Steps" })).toHaveTextContent(
      "Search the framesRunning"
    )
  })

  it("keeps the engines and the geolocation it was started with", async () => {
    const other = { ...engine, name: "revimg_other", title: "Other engine" }
    const job = videoJob({
      input: {
        url: "https://video.example/1",
        engines: ["revimg_yandex"],
        geolocate: true,
      },
    })
    serve(() => job)
    let answer: unknown
    server.use(
      http.get(api("/adapters"), () => HttpResponse.json([engine, other])),
      http.post(
        api("/jobs/01K6JOBVIDEO/recipe/answer"),
        async ({ request }) => {
          answer = await request.json()
          return HttpResponse.json({}, { status: 202 })
        }
      )
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/jobs/01K6JOBVIDEO`)
    await user.click(await screen.findByRole("button", { name: "0:15.0" }))
    expect(
      screen.getByRole("switch", {
        name: "Also open a geolocation on the first frame",
      })
    ).toBeChecked()
    await user.click(
      screen.getByRole("button", { name: "Search 1 frame on 1 engine" })
    )
    await waitFor(() =>
      expect(answer).toEqual({
        chosen: [F2],
        input: { engines: ["revimg_yandex"], geolocate: true },
      })
    )
  })

  it("turns to the frames when the recipe starts to wait", async () => {
    let job = videoJob({
      recipe_run: {
        phase: "running",
        question: null,
        steps: [
          step("save", "Save the video", "done"),
          step("inspect", "Metadata and frames", "running"),
        ],
      },
    })
    serve(() => job)
    await renderApp(`/cases/${CASE}/jobs/01K6JOBVIDEO`)
    // The keyframes are there, but the recipe hasn't asked yet.
    await screen.findByRole("list", { name: "Steps" })
    expect(
      screen.queryByRole("heading", { name: "Pick frames to search" })
    ).toBeNull()
    job = videoJob()
    act(() =>
      FakeEventSource.latest().emit({
        id: 1,
        job_id: job.id,
        run_id: null,
        adapter: null,
        type: "waiting_for_input",
        ts: "2026-10-10T00:00:01Z",
        payload: { step: "frames", options: 2 },
      })
    )
    expect(
      await screen.findByRole("heading", { name: "Pick frames to search" })
    ).toBeInTheDocument()
  })

  it("starts over as a recipe, not with the tools that failed", async () => {
    serve(() =>
      videoJob({
        status: "partial",
        recipe_run: { ...waiting, phase: "done", question: null },
      })
    )
    let started: unknown
    server.use(
      http.post(api(`/cases/${CASE}/recipes`), async ({ request }) => {
        started = await request.json()
        return HttpResponse.json({ job_id: "j2" }, { status: 202 })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/jobs`)
    await user.click(await screen.findByRole("button", { name: "Run again" }))
    await waitFor(() =>
      expect(started).toEqual({
        recipe: "new_video",
        input: { url: "https://video.example/1" },
      })
    )
  })

  it("is started from the New job form, with the server's words for a bad input", async () => {
    const recipe = (over: Partial<RecipeOut>): RecipeOut => ({
      name: "domain_pivot",
      title: "Domain pivot",
      summary: "Looks up a domain.",
      steps: [],
      tools: [],
      enabled: true,
      off_reason: null,
      input_schema: {
        type: "object",
        required: ["domain"],
        properties: {
          domain: { type: "string", title: "Domain" },
          max_subdomains: { type: "integer", title: "Subdomains", default: 25 },
        },
      },
      ...over,
    })
    const started: unknown[] = []
    server.use(
      http.get(api("/recipes"), () =>
        HttpResponse.json([
          recipe({}),
          recipe({ name: "new_video", title: "New video", enabled: false }),
        ])
      ),
      http.post(api(`/cases/${CASE}/recipes`), async ({ request }) => {
        started.push(await request.json())
        return started.length === 1
          ? HttpResponse.json(
              {
                title: "Unprocessable",
                status: 422,
                detail: "input rejected by Domain pivot",
                errors: [
                  { loc: ["body", "input", "domain"], msg: "no such domain" },
                ],
              },
              { status: 422 }
            )
          : HttpResponse.json({ job_id: "j1" }, { status: 202 })
      })
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}`)
    await user.click(await screen.findByRole("button", { name: "New job" }))
    const dialog = within(await screen.findByRole("dialog"))
    const select = await dialog.findByLabelText("Tool or recipe")
    // The first tool stays the first choice; a recipe that can't start isn't one.
    expect(select).toHaveValue("demo_echo")
    expect(dialog.queryByRole("option", { name: "New video" })).toBeNull()
    await user.selectOptions(
      select,
      await dialog.findByRole("option", { name: "Domain pivot" })
    )
    expect(dialog.getByText("Looks up a domain.")).toBeInTheDocument()
    await user.type(dialog.getByLabelText("Domain"), "example.com")
    await user.click(dialog.getByRole("button", { name: "Start job" }))
    expect(await dialog.findByText("no such domain")).toBeInTheDocument()
    await user.click(dialog.getByRole("button", { name: "Start job" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/jobs`)
    )
    expect(started[1]).toEqual({
      recipe: "domain_pivot",
      input: { domain: "example.com", max_subdomains: 25 },
    })
  })
})
