import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it } from "vitest"

import type { EntityDetail, ProposalOut } from "@/api/gen/types.gen"
import { api, makeCase, makeEvidence, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

const CASE = makeCase().id
const PAGE = "4b1d0c6a7e2f93d85c0a1e4f6b2d8c9a0e3f5a7b9c1d2e4f6a8b0c2d4e6f8a0b"
const META = {
  provider: "anthropic",
  model: "claude-test",
  prompt: "extract_entities.v1",
}

function person(): ProposalOut {
  return {
    id: "01K6RUN0000000000000000001.hd-u-person",
    run_id: "01K6RUN0000000000000000001",
    entity_id: "hd-u-person",
    entity_schema: "Person",
    caption: "Jana Kovacs",
    entity_live: false,
    adapter: "ai_extract",
    model: "claude-test",
    prompt: "extract_entities.v1",
    created_at: "2026-10-11T10:00:00Z",
    targets: {},
    statements: [
      {
        id: 11,
        prop: "name",
        prop_type: "name",
        value: "Jana Kovacs",
        evidence_sha256: PAGE,
        confidence: 0.7,
        ai_meta: {
          ...META,
          quote: "Northwind's director, Jana Kovacs",
          start: 10,
          end: 43,
        },
      },
      {
        id: 12,
        prop: "email",
        prop_type: "email",
        value: "jana@northwind.example",
        evidence_sha256: PAGE,
        confidence: 0.7,
        ai_meta: {
          ...META,
          quote: "jana@northwind.example",
          start: 60,
          end: 82,
        },
      },
    ],
  }
}

function ownership(): ProposalOut {
  return {
    ...person(),
    id: "01K6RUN0000000000000000001.hd-u-own",
    entity_id: "hd-u-own",
    entity_schema: "Ownership",
    caption: "Ownership",
    targets: { "hd-company": "Northwind Shipping Ltd" },
    statements: [
      {
        id: 21,
        prop: "owner",
        prop_type: "entity",
        value: "hd-company",
        evidence_sha256: PAGE,
        confidence: 0.7,
        ai_meta: {
          ...META,
          quote: "bought by Northwind Shipping Ltd",
          start: 0,
          end: 32,
        },
      },
    ],
  }
}

const accepted = { caption: "Jana Kovács" } as EntityDetail

describe("AI proposals (AI-001, AI-002)", () => {
  it("shows each value with its quote and the not checked mark", async () => {
    server.use(
      http.get(api(`/cases/${CASE}/ai/proposals`), () =>
        HttpResponse.json({ items: [person(), ownership()] })
      )
    )
    await renderApp(`/cases/${CASE}/proposals`)
    const card = await screen.findByRole("article", { name: /Jana Kovacs/ })
    expect(within(card).getByText("Not checked")).toBeInTheDocument()
    expect(within(card).getByText("Written by AI")).toBeInTheDocument()
    expect(
      within(card).getByText("claude-test · extract_entities.v1")
    ).toBeInTheDocument()
    expect(
      within(card).getByText("“Northwind's director, Jana Kovacs”")
    ).toBeInTheDocument()
    // A link shows the entity it points at, not its ID.
    const link = screen.getByRole("article", { name: /Ownership/ })
    expect(within(link).getByText("Northwind Shipping Ltd")).toBeInTheDocument()
    expect(within(link).queryByRole("button", { name: /Edit/ })).toBeNull()
  })

  it("accepts the ticked lines with the operator's edits", async () => {
    let body: unknown = null
    let items = [person()]
    server.use(
      http.get(api(`/cases/${CASE}/ai/proposals`), () =>
        HttpResponse.json({ items })
      ),
      http.post(
        api("/ai/proposals/:id/accept"),
        async ({ request, params }) => {
          expect(params.id).toBe(person().id)
          body = await request.json()
          items = []
          return HttpResponse.json(accepted)
        }
      )
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/proposals`)
    await screen.findByRole("article", { name: /Jana Kovacs/ })
    await user.click(screen.getByLabelText("email"))
    await user.click(screen.getByRole("button", { name: "Edit name" }))
    const input = screen.getByLabelText("New value for name")
    await user.clear(input)
    expect(screen.getByRole("button", { name: "Accept 1 of 2" })).toBeDisabled()
    expect(screen.getByText(/edited value can't be empty/)).toBeInTheDocument()
    await user.type(input, "Jana Kovács")
    await user.click(screen.getByRole("button", { name: "Accept 1 of 2" }))
    await waitFor(() =>
      expect(body).toEqual({
        statement_ids: [11],
        edits: { "11": "Jana Kovács" },
      })
    )
    expect(
      await screen.findByText("No proposals to review")
    ).toBeInTheDocument()
  })

  it("rejects a proposal", async () => {
    let rejected = ""
    server.use(
      http.get(api(`/cases/${CASE}/ai/proposals`), () =>
        HttpResponse.json({ items: rejected ? [] : [person()] })
      ),
      http.post(api("/ai/proposals/:id/reject"), ({ params }) => {
        rejected = String(params.id)
        return HttpResponse.json({ rejected: 2 })
      })
    )
    await renderApp(`/cases/${CASE}/proposals`)
    await screen.findByRole("article", { name: /Jana Kovacs/ })
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Reject" }))
    await waitFor(() => expect(rejected).toBe(person().id))
    expect(
      await screen.findByText("No proposals to review")
    ).toBeInTheDocument()
  })

  it("extracts from a text evidence item and opens the job", async () => {
    const page = makeEvidence({
      sha256: PAGE,
      mime: "text/html",
      original_name: "post.html",
    })
    let body: unknown = null
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [page, makeEvidence()], next_cursor: null })
      ),
      http.post(api(`/cases/${CASE}/ai/extract`), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(
          { job_id: makeJob().id, evidence_sha256: PAGE },
          { status: 202 }
        )
      }),
      http.get(api("/jobs/:id"), () => HttpResponse.json(makeJob()))
    )
    const user = userEvent.setup()
    const { router } = await renderApp(
      `/cases/${CASE}/evidence?view=list&sha=${makeEvidence().sha256}`
    )
    const image = await screen.findByLabelText("Selected evidence")
    expect(
      within(image).queryByRole("button", { name: "Extract entities" })
    ).toBeNull()
    await user.click(await screen.findByText("post.html"))
    const detail = await screen.findByLabelText("Selected evidence")
    await user.click(
      within(detail).getByRole("button", { name: "Extract entities" })
    )
    await waitFor(() => expect(body).toEqual({ evidence_sha256: PAGE }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        `/cases/${CASE}/jobs/${makeJob().id}`
      )
    )
  })
})
