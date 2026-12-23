import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { render, screen, within } from "@testing-library/react"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type {
  CaseSanctionsOut,
  EntitySanctionsOut,
  SanctionsDataset,
  SanctionsMatch,
} from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

import { EntitySanctions } from "./sanctions"

const CASE = "01K6CASE000000000000000001"
const ENTITY = "hd-u-ivan"

const dataset: SanctionsDataset = {
  name: "sanctions",
  title: "Consolidated Sanctions",
  version: "20261222-test",
  entities: 73000,
  loaded_at: "2026-12-22T04:23:00Z",
  checked_at: "2026-12-22T04:23:00Z",
  last_error: null,
}

const match: SanctionsMatch = {
  id: "Q1",
  schema: "Person",
  caption: "Ivan Petrovsky",
  score: 0.874,
  name: { name: "Petrovski, Ivan", listed: "Ivan Petrovsky", score: 0.974 },
  identifiers: ["1027700000000"],
  adjustments: [
    { aspect: "birth_date", agrees: true, points: 0.05 },
    { aspect: "country", agrees: false, points: -0.1 },
  ],
  topics: ["role.pep", "sanction", "made.up"],
  countries: ["ru"],
  birth_dates: ["1970-03-04"],
  positions: ["Minister of Ports"],
  datasets: ["sanctions"],
  sources: ["xx_list"],
  listings: [
    {
      authority: "Harbour Office",
      program: "PORTS",
      reason: "Closed the port",
      status: null,
      start_date: "2022-03-01",
      end_date: null,
      source_url: "https://list.example.org/1",
    },
  ],
}

function show(over: Partial<EntitySanctionsOut>) {
  server.use(
    http.get(api(`/entities/${ENTITY}/sanctions`), () =>
      HttpResponse.json({
        entity_id: ENTITY,
        screened: true,
        datasets: [dataset],
        matches: [],
        total: 0,
        cut_short: false,
        ...over,
      } satisfies EntitySanctionsOut)
    )
  )
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  render(
    <QueryClientProvider client={queryClient}>
      <EntitySanctions entityId={ENTITY} />
    </QueryClientProvider>
  )
  return screen.findByRole("region", { name: "Sanctions and PEP" })
}

describe("sanctions and PEP screening of an entity (INV-006)", () => {
  it("shows each match with its score and what speaks for and against it", async () => {
    const section = await show({ matches: [match], total: 30, cut_short: true })
    const item = within(section)
    expect(item.getByText("Ivan Petrovsky")).toBeInTheDocument()
    expect(item.getByText("score 0.87")).toBeInTheDocument()
    expect(item.getByText("politically exposed")).toBeInTheDocument()
    expect(item.getByText("sanctioned")).toBeInTheDocument()
    // A topic without a label is shown as it is.
    expect(item.getByText("made.up")).toBeInTheDocument()
    expect(item.getByText("born 1970-03-04 · RU")).toBeInTheDocument()
    expect(item.getByText("Minister of Ports")).toBeInTheDocument()
    expect(
      item.getByText(
        "same identifier 1027700000000 · Petrovski, Ivan ~ Ivan Petrovsky · birth date fits · country differs"
      )
    ).toBeInTheDocument()
    expect(
      item.getByText("Harbour Office, PORTS, since 2022-03-01")
    ).toBeInTheDocument()
    const source = item.getByRole("link", { name: "source" })
    expect(source).toHaveAttribute("href", "https://list.example.org/1")
    expect(source).toHaveAttribute("rel", "noreferrer noopener")
    expect(item.getByText("The best 1 of 30 matches.")).toBeInTheDocument()
    expect(item.getByText(/Too many listed names/)).toBeInTheDocument()
  })

  it("says that nothing matched, and in which lists", async () => {
    const section = await show({
      datasets: [{ ...dataset, last_error: "OpenSanctions answered 503" }],
    })
    expect(section).toHaveTextContent("No match in the loaded lists.")
    expect(section).toHaveTextContent("Consolidated Sanctions, loaded")
    expect(section).toHaveTextContent(
      "The last update failed: OpenSanctions answered 503"
    )
  })

  it("says so when no list is loaded", async () => {
    const section = await show({ datasets: [] })
    expect(section).toHaveTextContent("Not screened: no list is loaded.")
    expect(section).toHaveTextContent("heimdall datasets refresh opensanctions")
    expect(section).not.toHaveTextContent("No match")
  })
})

describe("sanctions and PEP screening of a case (INV-006)", () => {
  it("names who may be listed on the overview", async () => {
    server.use(
      http.get(api(`/cases/${CASE}/sanctions`), () =>
        HttpResponse.json({
          case_id: CASE,
          datasets: [dataset],
          items: [
            {
              entity: { id: ENTITY, schema: "Person", caption: "I. Petrovski" },
              matches: [{ ...match, topics: ["sanction"] }],
              total: 3,
              cut_short: false,
            },
          ],
          screened: 300,
          total: 420,
        } satisfies CaseSanctionsOut)
      )
    )
    await renderApp(`/cases/${CASE}`)
    const notice = await screen.findByRole("alert", {
      name: "1 entity may be on a sanctions or PEP list",
    })
    expect(
      within(notice).getByRole("link", { name: "I. Petrovski" })
    ).toHaveAttribute("href", `/cases/${CASE}/graph?root=${ENTITY}`)
    expect(notice).toHaveTextContent(
      "I. Petrovski: Ivan Petrovsky, sanctioned, score 0.87 and 2 more"
    )
    expect(notice).toHaveTextContent(
      "Only the 300 people and organisations changed last were screened, of 420."
    )
  })

  it.each([
    [
      "that not everyone was compared",
      () =>
        HttpResponse.json({
          case_id: CASE,
          datasets: [dataset],
          items: [],
          screened: 300,
          total: 420,
        } satisfies CaseSanctionsOut),
      "No match in the sanctions and PEP lists so far",
      "300 people and organisations changed last were screened, of 420.",
    ],
    [
      "that the screening failed",
      () => HttpResponse.json({ detail: "out of order" }, { status: 422 }),
      "The people and organisations of this case could not be screened",
      "out of order",
    ],
  ])("says %s", async (_, answer, name, text) => {
    server.use(http.get(api(`/cases/${CASE}/sanctions`), answer))
    await renderApp(`/cases/${CASE}`)
    expect(await screen.findByRole("alert", { name })).toHaveTextContent(text)
  })

  it("shows no notice when nobody matches", async () => {
    await renderApp(`/cases/${CASE}`)
    await screen.findByRole("heading", { name: "What this case says so far" })
    expect(screen.queryByText(/PEP list/)).not.toBeInTheDocument()
  })
})
