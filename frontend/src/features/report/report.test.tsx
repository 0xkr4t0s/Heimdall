import { act, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  EntityOut,
  ExportOut,
  LatestNarrative,
  NarrativeDraftOut,
} from "@/api/gen/types.gen"
import { FakeEventSource } from "@/test/event-source"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = makeCase().id
const URL = `/cases/${CASE}/report`
const JOB = "01K6JOB0000000000000000009"

const done: ExportOut = {
  job_id: JOB,
  status: "succeeded",
  title: "For the insurer",
  created_at: "2026-12-22T10:00:00Z",
  finished_at: "2026-12-22T10:01:00Z",
  error: null,
  dossier_id: null,
  result: {
    title: "For the insurer",
    report_sha256: "a".repeat(64),
    report_size: 2_097_152,
    zip_sha256: "b".repeat(64),
    zip_size: 5_242_880,
    manifest_sha256: "c".repeat(64),
    entities: 12,
    evidence: 1,
    notes: 0,
    locations: 1,
    left_out: 2,
    timestamp: { state: "off" },
  },
  report_available: true,
  zip_available: true,
}
const running: ExportOut = {
  ...done,
  status: "running",
  finished_at: null,
  result: null,
  report_available: false,
  zip_available: false,
}

const entity = (id: string, caption: string, schema: string): EntityOut => ({
  id,
  caption,
  schema,
  case_id: CASE,
  created_at: "2026-10-03T08:31:00Z",
  updated_at: "2026-10-03T08:31:00Z",
  fingerprint: null,
  merged_into: null,
})

/** Serves the list of exports, and keeps what the form sends. */
function serve(list: ExportOut[]) {
  const sent: unknown[] = []
  const state = { list, sent }
  server.use(
    http.get(api(`/cases/${CASE}/exports`), () =>
      HttpResponse.json(state.list)
    ),
    http.post(api(`/cases/${CASE}/export`), async ({ request }) => {
      sent.push(await request.json())
      state.list = [running, ...state.list]
      return HttpResponse.json({ job_id: JOB }, { status: 202 })
    }),
    http.get(api(`/cases/${CASE}/entities`), () =>
      HttpResponse.json({
        items: [
          entity("e1", "Ada Byron", "Person"),
          entity("e2", "Quay Holdings", "Company"),
        ],
        next_cursor: null,
      })
    ),
    http.get(api(`/cases/${CASE}/evidence`), () =>
      HttpResponse.json({
        items: [
          makeEvidence(),
          makeEvidence({
            sha256: "d".repeat(64),
            original_name: "old-report.zip",
            adapter: "case_export",
          }),
        ],
        next_cursor: null,
      })
    )
  )
  return state
}

describe("CORE-011 the Report tab", () => {
  it("makes a report of the whole case and follows it to its files", async () => {
    const state = serve([])
    const user = userEvent.setup()
    await renderApp(URL)
    await user.click(await screen.findByRole("button", { name: "Make report" }))
    expect(await screen.findByText("Waiting to start")).toBeVisible()
    expect(state.sent).toEqual([
      {
        title: "",
        opening: "",
        entities: "all",
        evidence: "cited",
        notes: "all",
        narrative: null,
      },
    ])

    const event = (id: number, type: string, payload: object) =>
      act(() =>
        FakeEventSource.latest().emit({
          id,
          job_id: JOB,
          run_id: type === "job_status" ? null : "r1",
          adapter: "case_export",
          type,
          ts: "2026-12-22T10:00:30Z",
          payload,
        })
      )
    event(1, "progress", { pct: 40, msg: "Packing evidence" })
    expect(await screen.findByText("Packing evidence")).toBeVisible()
    state.list = [done]
    event(2, "job_status", { status: "succeeded" })
    const link = await screen.findByRole("link", { name: /Download ZIP/ })
    expect(link).toHaveAttribute(
      "href",
      `/api/evidence/${"b".repeat(64)}/content?case_id=${CASE}`
    )
    expect(link).toHaveTextContent("5.0 MB")
    expect(screen.getByRole("link", { name: /Download report/ })).toBeVisible()
    expect(
      screen.getByText(
        /12 entities, 1 confirmed location, 1 evidence file, 0 notes\. 2 files it cites are not in the ZIP/
      )
    ).toBeVisible()
  })

  it("sends only what was ticked", async () => {
    const state = serve([])
    const user = userEvent.setup()
    await renderApp(URL)
    await user.type(await screen.findByLabelText("Title"), "For the insurer")
    await user.type(screen.getByLabelText("Opening text"), "Read this first")
    const choose = async (group: string, option: string) =>
      user.click(
        within(screen.getByRole("group", { name: group })).getByRole("button", {
          name: option,
        })
      )
    await choose("Entities", "Choose")
    await choose("Evidence files", "Choose")
    await choose("Notes", "None")
    const make = screen.getByRole("button", { name: "Make report" })
    expect(make).toBeDisabled()

    const entities = await screen.findByRole("list", {
      name: "Entities to include",
    })
    await user.type(
      screen.getByRole("searchbox", { name: "Filter entities to include" }),
      "company"
    )
    expect(within(entities).getAllByRole("checkbox")).toHaveLength(1)
    await user.click(
      within(entities).getByRole("checkbox", { name: /Quay Holdings/ })
    )
    // An earlier report isn't offered.
    const files = await screen.findByRole("list", { name: "Files to include" })
    expect(within(files).getAllByRole("checkbox")).toHaveLength(1)
    await user.click(within(files).getByRole("checkbox"))
    await user.click(make)
    await waitFor(() =>
      expect(state.sent).toEqual([
        {
          title: "For the insurer",
          opening: "Read this first",
          entities: ["e2"],
          evidence: [makeEvidence().sha256],
          notes: [],
          narrative: null,
        },
      ])
    )
  })

  it("says why a report failed, and why one has no time stamp", async () => {
    serve([
      { ...running, status: "failed", error: "evidence file is missing" },
      {
        ...done,
        job_id: "j2",
        result: {
          ...done.result!,
          timestamp: { state: "failed", detail: "the authority said no" },
        },
      },
      {
        ...done,
        job_id: "j3",
        report_available: false,
        zip_available: false,
        result: {
          ...done.result!,
          timestamp: { state: "stamped", sha256: "f".repeat(64), at: null },
        },
      },
    ])
    await renderApp(URL)
    const list = await screen.findByRole("list", { name: "Reports made" })
    const [failed, unstamped, deleted] = within(list).getAllByRole("listitem")
    expect(failed).toHaveTextContent("Failed")
    expect(failed).toHaveTextContent("evidence file is missing")
    expect(unstamped).toHaveTextContent(
      "no trusted time stamp: the authority said no"
    )
    expect(deleted).toHaveTextContent("deleted from the evidence")
    expect(
      within(deleted!).getByRole("link", { name: "Download time stamp" })
    ).toHaveAttribute("href", expect.stringContaining("f".repeat(64)))
  })

  it("makes none for an archived case", async () => {
    serve([done])
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    await renderApp(URL)
    expect(await screen.findByText(/Reopen it to make/)).toBeVisible()
    expect(screen.queryByRole("button", { name: "Make report" })).toBeNull()
  })
})

const citation = {
  entity_id: null,
  caption: null,
  statement_id: null,
  note_id: null,
  evidence_sha256: null,
  source: null,
  quote: null,
}
const draft: NarrativeDraftOut = {
  job_id: "01K6JOB000000000000000000D",
  run_id: "01K6RUN000000000000000000D",
  created_at: "2026-12-22T10:00:00Z",
  provider: "anthropic",
  model: "claude-opus-5-6",
  prompt: "report_narrative.v1",
  focus: "",
  text: "## The fire\n\nAda Byron owns the quay [1]. It burned in May [2].",
  sources: [
    {
      ...citation,
      ref: "F1",
      text: "Ada Byron: owner Quay Holdings",
      entity_id: "e1",
      caption: "Ada Byron",
      statement_id: 7,
    },
    { ...citation, ref: "N1", text: "Fire in May", note_id: "n1" },
  ],
  sentences: 2,
  uncited: 1,
  dropped: [],
  entities: 2,
  notes: 1,
  locations: 0,
  files: 1,
  truncated: false,
}

/** Serves the drafts, and keeps what each was asked for. */
function serveDrafts(latest: LatestNarrative) {
  const state = { latest, asked: [] as unknown[] }
  server.use(
    http.get(api(`/cases/${CASE}/export/narrative`), () =>
      HttpResponse.json(state.latest)
    ),
    http.post(api(`/cases/${CASE}/export/narrative`), async ({ request }) => {
      state.asked.push(await request.json())
      state.latest = { latest: draft, pending_job_id: null, error: null }
      return HttpResponse.json({ job_id: draft.job_id }, { status: 202 })
    })
  )
  return state
}
const none: LatestNarrative = {
  latest: null,
  pending_job_id: null,
  error: null,
}

describe("AI-003 the drafted narrative", () => {
  it("drafts from the choice, and puts in only what the operator took over", async () => {
    const state = serve([])
    const drafts = serveDrafts(none)
    const user = userEvent.setup()
    await renderApp(URL)
    // Enter in the focus drafts; it doesn't make the report.
    await user.type(
      await screen.findByLabelText("Narrative focus"),
      "the fire{Enter}"
    )
    const preview = await screen.findByRole("article", { name: "Draft" })
    expect(drafts.asked).toEqual([
      { entities: "all", evidence: "cited", notes: "all", focus: "the fire" },
    ])
    expect(state.sent).toEqual([])
    expect(preview).toHaveTextContent("Written by AI")
    expect(preview).toHaveTextContent("claude-opus-5-6")
    expect(preview).toHaveTextContent("1 sentence without a source left out")
    expect(
      within(preview).getByRole("heading", { name: "The fire" })
    ).toBeVisible()

    const make = screen.getByRole("button", { name: "Make report" })
    await user.click(make)
    await waitFor(() => expect(state.sent).toHaveLength(1))
    expect(state.sent[0]).toMatchObject({ narrative: null })

    await user.click(
      within(preview).getByRole("button", { name: "Edit and use" })
    )
    const text = screen.getByLabelText("Narrative text")
    expect(text).toHaveValue(draft.text)
    const sources = () => screen.getByRole("list", { name: "Sources" })
    expect(within(sources()).getAllByRole("listitem")).toHaveLength(2)
    expect(
      within(sources()).getByRole("link", { name: /Ada Byron: owner/ })
    ).toHaveAttribute("target", "_blank")

    // A source nothing cites any more goes from the list.
    await user.clear(text)
    await user.type(text, "It burned [[2].")
    expect(within(sources()).getAllByRole("listitem")).toHaveLength(1)
    await user.click(make)
    await waitFor(() => expect(state.sent).toHaveLength(2))
    expect(state.sent[1]).toMatchObject({
      narrative: { run_id: draft.run_id, text: "It burned [2]." },
    })

    await user.click(
      screen.getByRole("button", { name: "Leave out of the report" })
    )
    expect(screen.queryByLabelText("Narrative text")).toBeNull()
  })

  it("keeps the text while the operator looks something up", async () => {
    serve([])
    serveDrafts({ ...none, latest: draft })
    const user = userEvent.setup()
    const { router } = await renderApp(URL)
    await user.click(
      await screen.findByRole("button", { name: "Edit and use" })
    )
    await user.type(screen.getByLabelText("Narrative text"), " Mine.")
    await act(() =>
      router.navigate({ to: "/cases/$caseId/notes", params: { caseId: CASE } })
    )
    await waitFor(() =>
      expect(screen.queryByLabelText("Narrative text")).toBeNull()
    )
    await act(() =>
      router.navigate({ to: "/cases/$caseId/report", params: { caseId: CASE } })
    )
    expect(await screen.findByLabelText("Narrative text")).toHaveValue(
      `${draft.text} Mine.`
    )
  })

  it("says why a narrative was refused, and which source is unknown", async () => {
    serve([])
    serveDrafts({ ...none, latest: draft })
    server.use(
      http.post(api(`/cases/${CASE}/export`), () =>
        HttpResponse.json(
          {
            title: "Invalid input",
            status: 422,
            detail: "request does not match the schema",
            errors: [
              {
                loc: ["body", "narrative"],
                msg: "Drafted from more than this",
              },
            ],
          },
          { status: 422 }
        )
      )
    )
    const user = userEvent.setup()
    await renderApp(URL)
    await user.click(
      await screen.findByRole("button", { name: "Edit and use" })
    )
    await user.click(screen.getByRole("button", { name: "Make report" }))
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Drafted from more than this"
    )
    await user.type(screen.getByLabelText("Narrative text"), " And [[9].")
    expect(screen.getByRole("alert")).toHaveTextContent(
      "[9] is not among this draft's sources"
    )
  })

  it("says why a draft failed, and that AI is off", async () => {
    serve([])
    serveDrafts({ ...none, error: "the daily cap is used up" })
    const { unmount } = await renderApp(URL)
    expect(
      await screen.findByText(/last draft failed: the daily cap/)
    ).toBeVisible()
    unmount()
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: "disabled" }))
      )
    )
    await renderApp(URL)
    expect(await screen.findByText(/AI is off for this case/)).toBeVisible()
    expect(screen.queryByRole("button", { name: "Draft with AI" })).toBeNull()
  })
})
