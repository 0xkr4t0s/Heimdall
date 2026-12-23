import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type {
  EntityDetail,
  MergeOut,
  StatementOut,
  SuggestionOut,
} from "@/api/gen/types.gen"
import { ThemeProvider } from "@/components/theme-provider"
import { Toaster } from "@/components/ui/sonner"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

import { EntityResolution } from "./entity-resolution"

const CASE = "01K6CASE000000000000000001"
const ref = (id: string, caption: string) => ({
  id,
  schema: "Person",
  caption,
})

function statement(over: Partial<StatementOut>): StatementOut {
  return {
    id: 1,
    entity_id: "hd-u-jane",
    prop: "name",
    prop_type: "name",
    value: "Jane Doe",
    origin: "adapter",
    adapter: "inv_username",
    run_id: null,
    evidence_sha256: null,
    confidence: 1,
    observed_at: "2026-10-11T09:00:00Z",
    first_seen: "2026-10-11T09:00:00Z",
    last_seen: "2026-10-11T09:00:00Z",
    ai_status: null,
    retracted_at: null,
    ...over,
  }
}

function entity(over: Partial<EntityDetail> = {}): EntityDetail {
  return {
    id: "hd-u-jane",
    case_id: CASE,
    schema: "Person",
    caption: "Jane Doe",
    fingerprint: null,
    merged_into: null,
    created_at: "2026-10-11T09:00:00Z",
    updated_at: "2026-10-11T09:00:00Z",
    properties: { name: ["Jane Doe"], email: ["jane@example.com"] },
    statements: [
      statement({ id: 1 }),
      statement({
        id: 2,
        prop: "email",
        prop_type: "email",
        value: "jane@example.com",
      }),
    ],
    ...over,
  }
}

function renderPanel(e: EntityDetail, onOpen = vi.fn()) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  })
  render(
    <ThemeProvider>
      <QueryClientProvider client={client}>
        <EntityResolution entity={e} onOpen={onOpen} />
        <Toaster />
      </QueryClientProvider>
    </ThemeProvider>
  )
  return onOpen
}

describe("merge suggestions (GRAPH-003)", () => {
  it("lists suggestions on the case overview and merges or keeps apart", async () => {
    const suggestion: SuggestionOut = {
      id: "01K6SUGG0000000000000000001",
      case_id: CASE,
      reason: "same name and birth date",
      score: 0.9,
      status: "open",
      entity_a: ref("hd-u-a", "Jane Doe"),
      entity_b: ref("hd-u-b", "jane doe"),
      created_at: "2026-10-11T09:00:00Z",
    }
    let open = [suggestion]
    const decided: string[] = []
    server.use(
      http.get(api(`/cases/${CASE}/merge-suggestions`), () =>
        HttpResponse.json({ items: open })
      ),
      http.post(
        api(`/cases/${CASE}/merge-suggestions/:id/:decision`),
        ({ params }) => {
          decided.push(String(params.decision))
          open = []
          return new HttpResponse(null, { status: 204 })
        }
      )
    )
    await renderApp(`/cases/${CASE}`)
    const card = await screen.findByRole("alert", {
      name: "Jane Doe and jane doe",
    })
    expect(
      within(card).getByText("Jane Doe and jane doe may be the same Person")
    ).toBeInTheDocument()
    expect(
      within(card).getByText(/Same name and birth date · score 0.90/)
    ).toBeInTheDocument()
    await userEvent
      .setup()
      .click(within(card).getByRole("button", { name: "Merge" }))
    await waitFor(() => expect(decided).toEqual(["accept"]))
    await waitFor(() =>
      expect(screen.queryByText("Merge suggestions")).not.toBeInTheDocument()
    )
  })

  it("shows nothing when there are no suggestions", async () => {
    await renderApp(`/cases/${CASE}`)
    await screen.findByRole("heading", { name: "What this case says so far" })
    expect(screen.queryByText("Merge suggestions")).not.toBeInTheDocument()
  })
})

describe("cross-case matches (GRAPH-006)", () => {
  it("flags entities also in other cases on the overview, linking both", async () => {
    const OTHER = "01K6CASE000000000000000002"
    server.use(
      http.get(api(`/cases/${CASE}/cross-case-matches`), () =>
        HttpResponse.json({
          items: [
            {
              entity: ref("hd-jane", "Jane Doe"),
              matches: [
                {
                  entity: ref("hd-jane-2", "J. Doe"),
                  case_id: OTHER,
                  case_title: "Harbour fire",
                  reason: "same email",
                },
              ],
            },
          ],
          truncated: true,
        })
      )
    )
    await renderApp(`/cases/${CASE}`)
    const notice = await screen.findByRole("alert", {
      name: "1 entity is also in another case",
    })
    expect(
      within(notice).getByRole("link", { name: "Jane Doe" })
    ).toHaveAttribute("href", `/cases/${CASE}/graph?root=hd-jane`)
    expect(
      within(notice).getByRole("link", { name: "Harbour fire" })
    ).toHaveAttribute("href", `/cases/${OTHER}/graph?root=hd-jane-2`)
    expect(
      within(notice).getByText("Only the first matches are listed.")
    ).toBeInTheDocument()
  })

  it("shows no notice when nothing matches", async () => {
    await renderApp(`/cases/${CASE}`)
    await screen.findByRole("heading", { name: "What this case says so far" })
    expect(screen.queryByText(/also in/)).not.toBeInTheDocument()
  })
})

describe("merge, split and undo (GRAPH-004)", () => {
  it("undoes a merge from the history", async () => {
    const merge: MergeOut = {
      id: "01K6MERGE000000000000000001",
      case_id: CASE,
      kept_id: "hd-u-jane",
      merged: ref("hd-u-jd", "J. Doe"),
      actor: "system",
      reason: "same email",
      ts: "2026-10-11T09:05:00Z",
      undone_at: null,
    }
    let undone = ""
    server.use(
      http.get(api("/entities/:id/merges"), () =>
        HttpResponse.json({ items: [merge] })
      ),
      http.post(api("/merges/:id/undo"), ({ params }) => {
        undone = String(params.id)
        return HttpResponse.json({
          ...merge,
          undone_at: "2026-10-11T10:00:00Z",
        })
      })
    )
    renderPanel(entity())
    expect(
      await screen.findByText(/Automatically: same email/)
    ).toBeInTheDocument()
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Undo merge of J. Doe" }))
    await waitFor(() => expect(undone).toBe(merge.id))
  })

  it("merges another entity found by name into this one", async () => {
    let body: unknown
    server.use(
      http.get(api("/entities/:id/merges"), () =>
        HttpResponse.json({ items: [] })
      ),
      http.get(api(`/cases/${CASE}/entities`), ({ request }) => {
        expect(new URL(request.url).searchParams.get("q")).toBe("doe")
        return HttpResponse.json({
          items: [entity(), entity({ id: "hd-u-jd", caption: "J. Doe" })],
          next_cursor: null,
        })
      }),
      http.post(api("/entities/merge"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(entity())
      })
    )
    const onOpen = renderPanel(entity())
    const user = userEvent.setup()
    await user.type(screen.getByLabelText("Find an entity to merge"), "doe")
    await user.click(
      await screen.findByRole("button", {
        name: "Merge J. Doe into this entity",
      })
    )
    await waitFor(() =>
      expect(body).toEqual({ keep: "hd-u-jane", merge: ["hd-u-jd"] })
    )
    expect(
      screen.queryByRole("button", { name: "Merge Jane Doe into this entity" })
    ).not.toBeInTheDocument()
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith("hd-u-jane"))
  })

  it("splits the chosen statements into a new entity", async () => {
    let body: unknown
    server.use(
      http.get(api("/entities/:id/merges"), () =>
        HttpResponse.json({ items: [] })
      ),
      http.post(api("/entities/:id/split"), async ({ request }) => {
        body = await request.json()
        return HttpResponse.json(
          { ...entity({ id: "hd-u-new", caption: "jane@example.com" }) },
          { status: 201 }
        )
      })
    )
    const onOpen = renderPanel(entity())
    const user = userEvent.setup()
    const button = screen.getByRole("button", { name: "Split into new entity" })
    expect(button).toBeDisabled()
    await user.click(screen.getByRole("checkbox", { name: /jane@example.com/ }))
    await user.click(button)
    await waitFor(() => expect(body).toEqual({ statement_ids: [2] }))
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith("hd-u-new"))
    // Choosing every statement would leave nothing behind.
    await user.click(screen.getByRole("checkbox", { name: /Jane Doe/ }))
    await user.click(screen.getByRole("checkbox", { name: /jane@example.com/ }))
    expect(button).toBeDisabled()
  })

  it("names a statement's tool by its title (UI-009)", async () => {
    server.use(
      http.get(api("/entities/:id/merges"), () =>
        HttpResponse.json({ items: [] })
      )
    )
    renderPanel(
      entity({
        statements: [
          statement({ id: 1, adapter: "demo_echo" }),
          statement({ id: 2, adapter: null, origin: "operator" }),
        ],
      })
    )
    expect(await screen.findByText("Demo echo")).toBeInTheDocument()
    expect(screen.getByText("You")).toBeInTheDocument()
  })

  it("points a merged entity at the one it was merged into", async () => {
    const onOpen = renderPanel(entity({ merged_into: "hd-u-root" }))
    await userEvent
      .setup()
      .click(screen.getByRole("button", { name: "Open it" }))
    expect(onOpen).toHaveBeenCalledWith("hd-u-root")
  })
})
