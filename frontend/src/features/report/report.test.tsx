import { act, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { EntityOut, ExportOut } from "@/api/gen/types.gen"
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

  it("makes none for an archived case, and says when the server can't", async () => {
    serve([done])
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    const { unmount } = await renderApp(URL)
    expect(await screen.findByText(/Reopen it to make/)).toBeVisible()
    expect(screen.queryByRole("button", { name: "Make report" })).toBeNull()
    unmount()

    server.use(
      http.get(api(`/cases/${CASE}/exports`), () =>
        HttpResponse.json(
          { title: "Not found", status: 404, detail: "Not Found" },
          { status: 404 }
        )
      )
    )
    await renderApp(URL)
    expect(
      await screen.findByText("This server can't make reports yet")
    ).toBeVisible()
  })
})
