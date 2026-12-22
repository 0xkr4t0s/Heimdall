import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type {
  CaseReferenceOut,
  EntityReferenceOut,
  ReferenceAddedOut,
  ReferenceDataset,
  ReferenceMatch,
} from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

import { EntityReference } from "./reference-shelf"

const CASE = "01K6CASE000000000000000001"
const ENTITY = "hd-u-bluewater"

const dataset: ReferenceDataset = {
  name: "example_leaks",
  title: "Example Leaks",
  publisher: "Example Press",
  version: "20261213-test",
  published_on: "2026-12-13",
  records: 1600000,
  links: 2300000,
  loaded_at: "2026-12-22T04:23:00Z",
  checked_at: "2026-12-22T04:23:00Z",
  last_error: null,
}

const match: ReferenceMatch = {
  dataset: "example_leaks",
  id: "n3",
  schema: "Company",
  caption: "Bluewater Harbor Holdings Ltd.",
  score: 0.914,
  name: {
    name: "Bluewater Harbour",
    listed: "Bluewater Harbor Holdings Ltd.",
    score: 0.95,
  },
  identifiers: [],
  adjustments: [{ aspect: "country", agrees: true, points: 0.05 }],
  properties: {
    jurisdiction: ["vg"],
    incorporationDate: ["2004-05-06"],
    publisher: ["Example Papers"],
  },
  source_url: "https://leaks.example.org/nodes/n3",
  links: [
    {
      schema: "Ownership",
      label: "shareholder of",
      outgoing: false,
      start_date: "2005-02-03",
      end_date: null,
      others: [
        {
          id: "n1",
          schema: "LegalEntity",
          caption: "Le Minh",
          source_url: "https://leaks.example.org/nodes/n1",
        },
      ],
    },
  ],
  links_total: 12,
  in_case: null,
}

function show(over: Partial<EntityReferenceOut>) {
  server.use(
    http.get(api(`/entities/${ENTITY}/reference`), () =>
      HttpResponse.json({
        entity_id: ENTITY,
        searched: true,
        datasets: [dataset],
        matches: [],
        total: 0,
        cut_short: false,
        ...over,
      } satisfies EntityReferenceOut)
    )
  )
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  const onOpen = vi.fn()
  render(
    <QueryClientProvider client={queryClient}>
      <EntityReference caseId={CASE} entityId={ENTITY} onOpen={onOpen} />
    </QueryClientProvider>
  )
  return { onOpen, section: screen.findByRole("region") }
}

describe("reference datasets of an entity (INV-011)", () => {
  it("shows a match with its facts, its source and its links", async () => {
    const section = await show({ matches: [match], total: 40, cut_short: true })
      .section
    expect(section).toHaveAccessibleName("Reference datasets")
    const item = within(section)
    expect(item.getByText("score 0.91")).toBeInTheDocument()
    expect(
      item.getByText("Company · VG · incorporated 2004-05-06")
    ).toBeInTheDocument()
    const record = item.getByRole("link", { name: "record" })
    expect(record).toHaveAttribute("href", "https://leaks.example.org/nodes/n3")
    expect(record).toHaveAttribute("rel", "noreferrer noopener")
    expect(
      within(item.getByLabelText("Links")).getByRole("listitem")
    ).toHaveTextContent("Le Minh: shareholder of this, since 2005-02-03")
    expect(section).toHaveTextContent("The first 1 of 12 links.")
    expect(section).toHaveTextContent("The best 1 of 40 matches.")
    expect(section).toHaveTextContent("Too many names are similar")
    expect(section).toHaveTextContent(
      "Example Leaks, Example Press, edition of 2026-12-13"
    )
  })

  it("adds a record to the case only when asked, and says what came", async () => {
    const asked: unknown[] = []
    server.use(
      http.post(
        api(`/cases/${CASE}/reference/records`),
        async ({ request }) => {
          asked.push(await request.json())
          return HttpResponse.json(
            {
              entity_id: "hd-n3",
              import_id: "01K6IMPORT0000000000000001",
              evidence_sha256: "a".repeat(64),
              links: 200,
              links_left_out: 50,
              created: 401,
              merged: 0,
              suggested: 1,
              statements: 900,
            } satisfies ReferenceAddedOut,
            { status: 201 }
          )
        }
      )
    )
    const section = await show({ matches: [match], total: 1 }).section
    expect(asked).toEqual([])
    await userEvent.click(
      within(section).getByRole("button", { name: "Add to case" })
    )
    expect(await within(section).findByRole("status")).toHaveTextContent(
      "Added with 200 links. 50 links left out. See the merge suggestions"
    )
    expect(asked).toEqual([{ dataset: "example_leaks", record: "n3" }])
  })

  it("opens a record the case already holds", async () => {
    const shown = show({ matches: [{ ...match, in_case: "hd-n3" }], total: 1 })
    const section = within(await shown.section)
    await userEvent.click(
      section.getByRole("button", { name: "Open in this case" })
    )
    expect(shown.onOpen).toHaveBeenCalledWith("hd-n3")
  })

  it("tells no match from nothing loaded", async () => {
    const section = await show({
      datasets: [{ ...dataset, last_error: "data.example.org answered 503" }],
    }).section
    expect(section).toHaveTextContent("No match in the loaded datasets.")
    expect(section).toHaveTextContent(
      "The last update failed: data.example.org"
    )
  })

  it("says so when no dataset is loaded", async () => {
    const section = await show({ datasets: [] }).section
    expect(section).toHaveTextContent("Not searched: no dataset is loaded.")
    expect(section).toHaveTextContent("heimdall datasets refresh reference")
    expect(section).not.toHaveTextContent("No match")
  })
})

describe("reference datasets of a case (INV-011)", () => {
  it("names who may be in them on the overview", async () => {
    server.use(
      http.get(api(`/cases/${CASE}/reference`), () =>
        HttpResponse.json({
          case_id: CASE,
          datasets: [dataset],
          items: [
            {
              entity: { id: ENTITY, schema: "Company", caption: "Bluewater" },
              matches: [match],
              total: 3,
              cut_short: false,
            },
          ],
          searched: 300,
          total: 420,
        } satisfies CaseReferenceOut)
      )
    )
    renderApp(`/cases/${CASE}`)
    const alert = await screen.findByRole("alert", {
      name: "1 entity may be in Example Leaks",
    })
    expect(alert).toHaveTextContent(
      "Bluewater: Bluewater Harbor Holdings Ltd., score 0.91 and 2 more"
    )
    expect(alert).toHaveTextContent("Only the 300 people and organisations")
    expect(
      within(alert).getByRole("link", { name: "Bluewater" })
    ).toHaveAttribute("href", expect.stringContaining(`root=${ENTITY}`))
  })
})
