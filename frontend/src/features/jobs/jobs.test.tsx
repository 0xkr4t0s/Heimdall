import { act, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { AdapterOut } from "@/api/gen/types.gen"
import { FakeEventSource } from "@/test/event-source"
import { api, demoAdapter, makeEvidence, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = "01K6CASE000000000000000001"
const job = makeJob()
const run = job.runs[0]

describe("tool names (UI-009)", () => {
  const items = [
    job,
    makeJob({
      id: "01K6JOB0000000000000000002",
      recipe: "page_capture",
      input: {},
      runs: [run, { ...run, id: "01K6RUN0000000000000000002" }],
    }),
  ]

  it.each(["", "/jobs"])("shows titles, not ids, on %s", async (tab) => {
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ items, next_cursor: null })
      )
    )
    await renderApp(`/cases/${CASE}${tab}`)
    expect(await screen.findByText("Demo echo: hello")).toBeInTheDocument()
    // Two runs of one tool name it once, and a recipe without a name doesn't show its id.
    expect(screen.getAllByText("Demo echo").length).toBeGreaterThan(0)
    expect(screen.queryByText(/demo_echo|page_capture/)).toBeNull()
  })
})

describe("jobs panel (UI-002)", () => {
  it("streams live progress and closes the stream when the job finishes", async () => {
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ items: [job], next_cursor: null })
      )
    )
    await renderApp(`/cases/${CASE}/jobs`)
    await screen.findByText("Demo echo")
    const source = FakeEventSource.latest()
    expect(source.url).toBe(`/api/jobs/${job.id}/events`)
    const base = {
      job_id: job.id,
      adapter: "demo_echo",
      ts: "2026-10-03T08:39:02Z",
    }
    act(() => {
      source.emit({
        ...base,
        id: 1,
        run_id: run.id,
        type: "progress",
        payload: { pct: 40, msg: "echo 2/5: hello" },
      })
      source.emit({
        ...base,
        id: 2,
        run_id: run.id,
        type: "result",
        payload: { step: 2 },
      })
    })
    expect(await screen.findByText("echo 2/5: hello")).toBeInTheDocument()
    expect(screen.getByText(/1 results, 0 evidence/)).toBeInTheDocument()
    act(() => {
      source.emit({
        ...base,
        id: 3,
        run_id: run.id,
        type: "run_status",
        payload: {
          status: "failed",
          error_class: "ParseError",
          error_message: "layout changed",
        },
      })
      source.emit({
        ...base,
        id: 4,
        run_id: null,
        type: "job_status",
        payload: { status: "failed" },
      })
    })
    expect(await screen.findByText("ParseError")).toBeInTheDocument()
    expect(source.closed).toBe(true)
  })

  it("resumes a run that is waiting for the operator (UI-003)", async () => {
    let resumed = ""
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ items: [job], next_cursor: null })
      ),
      http.post(api("/runs/:id/resume"), ({ params }) => {
        resumed = String(params.id)
        return HttpResponse.json(
          { run_id: params.id, status: "resuming" },
          { status: 202 }
        )
      })
    )
    await renderApp(`/cases/${CASE}/jobs`)
    await screen.findByText("Demo echo")
    act(() =>
      FakeEventSource.latest().emit({
        id: 1,
        job_id: job.id,
        run_id: run.id,
        adapter: "demo_echo",
        ts: "",
        type: "needs_human",
        payload: { reason: "Solve the challenge, then resume" },
      })
    )
    expect(
      await screen.findByText("Solve the challenge, then resume")
    ).toBeInTheDocument()
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Resume" }))
    await waitFor(() => expect(resumed).toBe(run.id))
  })

  it("cancels a running job (CORE-005)", async () => {
    let cancelled = false
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ items: [job], next_cursor: null })
      ),
      http.post(api("/jobs/:id/cancel"), () => {
        cancelled = true
        return HttpResponse.json({ ...job, status: "cancelled" })
      })
    )
    await renderApp(`/cases/${CASE}/jobs`)
    await userEvent
      .setup()
      .click(await screen.findByRole("button", { name: "Cancel" }))
    await waitFor(() => expect(cancelled).toBe(true))
  })

  it("shows a failed run's error and runs only the failed adapters again", async () => {
    const failed = makeJob({
      status: "partial",
      finished_at: "2026-10-03T08:40:00Z",
      runs: [
        { ...run, status: "succeeded" },
        {
          ...run,
          id: "01K6RUN0000000000000000002",
          adapter: "demo_flaky",
          status: "failed",
          error_class: "SourceUnavailable",
          error_message: "upstream 503",
        },
      ],
    })
    let body: unknown
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ items: [failed], next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(
          { job_id: "01K6JOB0000000000000000002" },
          {
            status: 202,
          }
        )
      })
    )
    await renderApp(`/cases/${CASE}/jobs`)
    expect(await screen.findByText("SourceUnavailable")).toBeInTheDocument()
    expect(screen.getByText(": upstream 503")).toBeInTheDocument()
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Run again" }))
    await waitFor(() =>
      expect(body).toEqual({
        adapters: ["demo_flaky"],
        input: failed.input,
        recipe: null,
      })
    )
  })

  it("asks the failed sources of a nearby search again with its question", async () => {
    const question = {
      point: { lat: 56, lon: 12.6 },
      radius_m: 5000,
      area: null,
      from: "2026-12-20T08:00:00Z",
      to: "2026-12-20T10:00:00Z",
      together: { within_m: 500, minutes: 10 },
    }
    const failed = makeJob({
      status: "partial",
      recipe: "nearby",
      input: { question, not_asked: [] },
      runs: [
        { ...run, adapter: "geo_gdelt", status: "succeeded" },
        {
          ...run,
          id: "01K6RUN0000000000000000002",
          adapter: "geo_firms",
          status: "failed",
        },
      ],
    })
    let body: unknown
    server.use(
      http.get(api(`/cases/${CASE}/jobs`), () =>
        HttpResponse.json({ items: [failed], next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/nearby`), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({}, { status: 202 })
      })
    )
    await renderApp(`/cases/${CASE}/jobs`)
    expect(await screen.findByText("What else was here")).toBeInTheDocument()
    expect(screen.getByRole("link", { name: "Open results" })).toHaveAttribute(
      "href",
      expect.stringMatching(
        new RegExp(`^/cases/${CASE}/map/nearby\\?.*km=5.*job=${failed.id}`)
      )
    )
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Run again" }))
    await waitFor(() =>
      expect(body).toEqual({ ...question, sources: ["geo_firms"] })
    )
  })

  it("starts a job from a form built from the adapter's input schema", async () => {
    let body: unknown
    server.use(
      http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({ job_id: job.id }, { status: 202 })
      })
    )
    const { router } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "New job" }))
    const dialog = await screen.findByRole("dialog")
    await user.type(
      await within(dialog).findByLabelText("Message"),
      "harbour fire"
    )
    const steps = within(dialog).getByLabelText(/Steps/)
    expect(steps).toHaveValue(3)
    await user.clear(steps)
    await user.type(steps, "2")
    await user.click(within(dialog).getByRole("button", { name: "Start job" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/jobs`)
    )
    expect(body).toEqual({
      adapters: ["demo_echo"],
      input: { message: "harbour fire", steps: 2, ask_human: false },
    })
  })

  it("asks for a file of the case, never for its hash (UI-011)", async () => {
    const ocr: AdapterOut = {
      ...demoAdapter,
      name: "media_ocr",
      title: "Text in images",
      input_schema: {
        type: "object",
        required: ["image_sha256"],
        properties: {
          image_sha256: {
            type: "string",
            pattern: "^[0-9a-f]{64}$",
            title: "Image Sha256",
            description: "SHA-256 of an image in this case",
          },
        },
      },
    }
    const asked: string[] = []
    const quay = makeEvidence({ original_name: "quay.png", phash: "ff" })
    const note = makeEvidence({
      sha256: "b".repeat(64),
      original_name: "note.txt",
      mime: "text/plain",
    })
    let body: unknown
    server.use(
      http.get(api("/adapters"), () => HttpResponse.json([ocr])),
      http.get(api(`/cases/${CASE}/evidence`), ({ request }) => {
        const query = new URL(request.url).searchParams
        const kinds = query.getAll("kind").join()
        const q = query.get("q") ?? ""
        asked.push(`${kinds}|${q}`)
        const items = (kinds ? [quay] : [quay, note]).filter((i) =>
          i.original_name!.includes(q)
        )
        return HttpResponse.json({ items, next_cursor: null })
      }),
      http.get(api("/evidence/:sha"), ({ params }) =>
        HttpResponse.json(params.sha === note.sha256 ? note : quay)
      ),
      http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json({ job_id: job.id }, { status: 202 })
      })
    )
    const { router } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "New job" }))
    const dialog = within(await screen.findByRole("dialog"))
    const search = await dialog.findByLabelText("Image")
    expect(dialog.getByText("An image in this case")).toBeInTheDocument()
    expect(dialog.queryByText(/sha/i)).toBeNull()
    await user.type(search, "nothing{Enter}")
    expect(await dialog.findByText("No file matches.")).toBeInTheDocument()
    expect(body).toBeUndefined()
    await user.clear(search)
    await user.click(await dialog.findByRole("button", { name: /quay\.png/ }))

    // The chosen file stands in the field; another one can be chosen, of any kind.
    const change = await dialog.findByRole("button", { name: "Change Image" })
    expect(change).toHaveFocus()
    expect(await dialog.findByText("quay.png")).toBeInTheDocument()
    await user.click(change)
    expect(dialog.getByRole("button", { name: /quay\.png/ })).toHaveAttribute(
      "aria-pressed",
      "true"
    )
    expect(dialog.queryByText("note.txt")).toBeNull()
    await user.click(dialog.getByRole("button", { name: "Show every file" }))
    await user.click(await dialog.findByRole("button", { name: /note\.txt/ }))
    expect(await dialog.findByText("note.txt")).toBeInTheDocument()
    expect(asked).toContain("image|")
    expect(asked).toContain("image|nothing")
    expect(asked.at(-1)).toBe("|")

    await user.click(dialog.getByRole("button", { name: "Start job" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/jobs`)
    )
    expect(body).toEqual({
      adapters: ["media_ocr"],
      input: { image_sha256: note.sha256 },
    })
  })

  it("keeps what was typed in a list with the tool it was typed for", async () => {
    const tool = (name: string) => ({
      ...demoAdapter,
      name,
      title: `Tool ${name}`,
      input_schema: {
        type: "object",
        properties: {
          bbox: { type: "array", items: { type: "number" }, title: "Box" },
        },
      },
    })
    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([tool("a"), tool("b")])
      )
    )
    await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "New job" }))
    const dialog = within(await screen.findByRole("dialog"))
    await user.type(await dialog.findByLabelText(/Box/), "1, 2")
    await user.selectOptions(dialog.getByLabelText("Tool or recipe"), "b")
    expect(dialog.getByLabelText(/Box/)).toHaveValue("")
    await user.selectOptions(dialog.getByLabelText("Tool or recipe"), "a")
    expect(dialog.getByLabelText(/Box/)).toHaveValue("1, 2")
  })
})
