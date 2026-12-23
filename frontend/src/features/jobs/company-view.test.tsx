import { render, screen } from "@testing-library/react"
import { describe, expect, it } from "vitest"

import type { ResultOut } from "@/api/gen/types.gen"
import { ResultList } from "./result-view"

const ResultView = (p: { result: ResultOut; caseId: string }) => (
  <ResultList results={[p.result]} caseId={p.caseId} />
)

function show(kind: string, payload: Record<string, unknown>) {
  const result: ResultOut = {
    id: "01K6RESULT0000000000000001",
    run_id: "01K6RUN0000000000000000001",
    created_at: "2026-12-22T09:00:00Z",
    kind,
    payload,
  }
  render(<ResultView caseId="01K6CASE0000000000000000001" result={result} />)
}

function party(name: string, more: Record<string, unknown> = {}) {
  return {
    name,
    title: null,
    birth: null,
    nationality: null,
    occupation: null,
    jurisdiction: null,
    number: null,
    lei: null,
    url: null,
    ...more,
  }
}

describe("company results (INV-005)", () => {
  it("says how each register answered", () => {
    show("CompanyLookup", {
      query: "Harbour Trading",
      read_as: "name",
      sources: [
        { source: "companies_house", status: "failed", detail: "HTTP 500" },
        { source: "gleif", status: "found", detail: null },
        {
          source: "opencorporates",
          status: "not_asked",
          detail: "no key: set EXAMPLE",
        },
      ],
      companies: 1,
      candidates: 0,
    })
    expect(screen.getByText("failed: HTTP 500")).toHaveClass("text-warning")
    expect(screen.getByText("found")).toBeInTheDocument()
    expect(
      screen.getByText("not asked: no key: set EXAMPLE")
    ).toBeInTheDocument()
  })

  it("lists a company's officers, owners and subsidiaries, former ones folded", () => {
    show("CompanyRecord", {
      source: "companies_house",
      name: "HARBOUR TRADING LIMITED",
      jurisdiction: "gb",
      number: "01234567",
      lei: null,
      status: "active",
      legal_form: "ltd",
      incorporated: "1999-02-03",
      dissolved: null,
      address: { full: "1 Harbour Road, Exampleton" },
      headquarters: null,
      previous_names: ["EXAMPLE QUAY LIMITED"],
      other_names: [],
      activities: ["SIC 46900"],
      url: "https://register.example/company/01234567",
      officers: [
        {
          party: party("Jane EXAMPLE", { birth: "1971-07" }),
          role: "director",
          from: "2010-04-01",
          to: null,
        },
        {
          party: party("Sam PLACEHOLDER"),
          role: "director",
          from: "1999-02-03",
          to: "2010-04-01",
        },
      ],
      owners: [
        {
          party: party("Harbour Holding GmbH", {
            jurisdiction: "de",
            number: "HRB 1234",
          }),
          control: [],
          percentage: "50-75",
          ownership_type: "direct",
          from: null,
          to: null,
        },
      ],
      subsidiaries: [party("Harbour France SAS")],
      subsidiaries_total: 120,
      notes: ["Post to the registered office is returned"],
    })
    expect(
      screen.getByRole("link", { name: "HARBOUR TRADING LIMITED" })
    ).toHaveAttribute("href", "https://register.example/company/01234567")
    expect(
      screen.getByText("Companies House · GB 01234567")
    ).toBeInTheDocument()
    expect(screen.getByText("Officers (1)")).toBeInTheDocument()
    expect(
      screen.getByText("director · since 2010-04-01 · born 1971-07")
    ).toBeInTheDocument()
    expect(screen.getByText("1 former")).toBeInTheDocument()
    expect(
      screen.getByText("director · 1999-02-03 to 2010-04-01")
    ).not.toBeVisible()
    expect(
      screen.getByText("direct parent · 50-75% of shares · DE HRB 1234")
    ).toBeInTheDocument()
    expect(screen.getByText("Subsidiaries (1 of 120)")).toBeInTheDocument()
    expect(
      screen.getByText("Post to the registered office is returned")
    ).toBeInTheDocument()
  })

  it("says how to look up a company of a similar name", () => {
    show("CompanyCandidate", {
      sources: ["companies_house", "gleif"],
      name: "HARBOUR TRADING LLP",
      jurisdiction: "gb",
      number: "OC300001",
      lei: null,
      status: "active",
      address: null,
      query: "gb:OC300001",
    })
    expect(
      screen.getByText("Companies House + GLEIF · GB OC300001 · active")
    ).toBeInTheDocument()
    expect(screen.getByText("gb:OC300001")).toBeInTheDocument()
  })
})
