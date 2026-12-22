import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { SearchHit } from "@/api/gen/types.gen"
import { api, demoAdapter, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { hitLabel } from "./search-page"

const CASE = makeCase().id
const SHA = "a".repeat(64)

function hit(overrides: Partial<SearchHit>): SearchHit {
  return {
    kind: "note",
    id: "01K6NOTE000000000000000001",
    case_id: CASE,
    case_title: "Grain terminal fire",
    title: "Berth 7",
    snippet: [
      { text: "Crane signage near the ", match: false },
      { text: "terminal", match: true },
      { text: ".", match: false },
    ],
    rank: 0.5,
    ts: "2026-10-03T08:30:00Z",
    ...overrides,
  }
}

const HITS: SearchHit[] = [
  hit({}),
  hit({
    kind: "evidence",
    id: SHA,
    title: "frame.ocr.txt",
    mime: "text/plain",
    op: "ocr",
    adapter: "media_ocr",
  }),
  hit({
    kind: "result",
    id: "01K6RESULT0000000000000001",
    title: "RevImgHit",
    adapter: "revimg_yandex",
    result_kind: "RevImgHit",
    job_id: "01K6JOB0000000000000000001",
    run_id: "01K6RUN0000000000000000001",
  }),
  hit({
    kind: "entity",
    id: "hd-0123",
    title: "Grain Runner",
    entity_schema: "Vessel",
  }),
]

function recordSearches(pages: Record<string, SearchHit[]> = {}) {
  const seen: URLSearchParams[] = []
  server.use(
    http.get(api("/search"), ({ request }) => {
      const params = new URL(request.url).searchParams
      seen.push(params)
      const cursor = params.get("cursor")
      if (cursor)
        return HttpResponse.json({
          items: pages[cursor] ?? [],
          next_cursor: null,
        })
      return HttpResponse.json({
        items: HITS,
        next_cursor: Object.keys(pages)[0] ?? null,
      })
    })
  )
  return seen
}

describe("global search (CORE-007)", () => {
  it("searches from the URL and shows where each hit came from", async () => {
    const seen = recordSearches()
    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([
          { ...demoAdapter, name: "revimg_yandex", title: "Yandex Images" },
        ])
      )
    )
    await renderApp("/search?q=terminal")
    const results = await screen.findByRole("list", { name: "Results" })
    expect(seen[0].get("q")).toBe("terminal")
    expect(within(results).getAllByText("terminal")[0].tagName).toBe("MARK")
    expect(within(results).getByText("OCR text")).toBeInTheDocument()
    expect(
      within(results).getByRole("link", { name: "Berth 7" })
    ).toHaveAttribute("href", `/cases/${CASE}/notes`)
    expect(
      within(results).getByRole("link", { name: "frame.ocr.txt" })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence?sha=${SHA}`)
    expect(
      await within(results).findByRole("link", {
        name: "RevImgHit from Yandex Images",
      })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/01K6JOB0000000000000000001`)
    expect(
      within(results).getByRole("link", { name: "Grain Runner" })
    ).toHaveAttribute("href", `/cases/${CASE}/graph`)
  })

  it("sends the words, the case and the kind", async () => {
    const seen = recordSearches()
    const { router } = await renderApp("/search")
    expect(
      await screen.findByText(/Search for a name, a handle/)
    ).toBeInTheDocument()
    const user = userEvent.setup()
    await user.type(screen.getByLabelText("Search for"), "volna{Enter}")
    await screen.findByRole("list", { name: "Results" })
    expect(router.state.location.search).toEqual({ q: "volna" })
    await user.click(screen.getByRole("button", { name: "Notes" }))
    await waitFor(() => expect(seen.at(-1)?.getAll("kind")).toEqual(["note"]))
    await user.click(screen.getByRole("button", { name: "Entities" }))
    await waitFor(() => expect(seen.at(-1)?.getAll("kind")).toEqual(["entity"]))
    await user.click(screen.getByLabelText("Case"))
    await user.click(
      await screen.findByRole("option", { name: "Grain terminal fire" })
    )
    await waitFor(() => expect(seen.at(-1)?.get("case_id")).toBe(CASE))
    expect(seen.at(-1)?.get("q")).toBe("volna")
  })

  it("loads more results with the cursor", async () => {
    const seen = recordSearches({
      c2: [hit({ id: "01K6NOTE000000000000000002", title: "Second page" })],
    })
    await renderApp("/search?q=terminal")
    await userEvent
      .setup()
      .click(await screen.findByRole("button", { name: "Show more results" }))
    expect(await screen.findByText("Second page")).toBeInTheDocument()
    expect(seen.at(-1)?.get("cursor")).toBe("c2")
  })

  it("says when nothing matches", async () => {
    server.use(
      http.get(api("/search"), () =>
        HttpResponse.json({ items: [], next_cursor: null })
      )
    )
    await renderApp("/search?q=zzz")
    expect(await screen.findByText(/Nothing matches “zzz”/)).toBeInTheDocument()
  })

  it("names hits by what they are", () => {
    expect(hitLabel(HITS[0])).toBe("Note")
    expect(hitLabel(HITS[1])).toBe("OCR text")
    expect(hitLabel(hit({ kind: "evidence", op: "transcribe" }))).toBe(
      "Transcript"
    )
    expect(hitLabel(hit({ kind: "evidence", mime: "text/html" }))).toBe(
      "Page text"
    )
    expect(hitLabel(hit({ kind: "evidence", mime: "text/plain" }))).toBe(
      "Text file"
    )
    expect(hitLabel(HITS[2])).toBe("Job result")
    expect(hitLabel(HITS[3])).toBe("Vessel")
    expect(
      hitLabel(hit({ kind: "entity", entity_schema: "HdWebResult" }))
    ).toBe("Web result")
    expect(hitLabel(hit({ kind: "entity", entity_schema: "Ownership" }))).toBe(
      "Entity"
    )
  })

  it("opens the evidence a hit links to, even on a later page", async () => {
    const first = makeEvidence({ original_name: "first.png" })
    const wanted = makeEvidence({ sha256: SHA, original_name: "frame.ocr.txt" })
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), ({ request }) =>
        new URL(request.url).searchParams.get("cursor")
          ? HttpResponse.json({ items: [wanted], next_cursor: null })
          : HttpResponse.json({ items: [first], next_cursor: "p2" })
      )
    )
    await renderApp(`/cases/${CASE}/evidence?sha=${SHA}`)
    // The detail pane is drawn again for the item once its page has loaded.
    await waitFor(() =>
      expect(
        within(screen.getByLabelText("Selected evidence")).getByText(SHA)
      ).toBeInTheDocument()
    )
  })
})
