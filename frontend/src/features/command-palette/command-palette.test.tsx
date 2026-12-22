import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { PivotOut, SearchHit } from "@/api/gen/types.gen"
import { api, demoAdapter, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

vi.mock("@/features/graph/cytoscape-view", () => ({
  CytoscapeView: () => <div data-testid="canvas" />,
}))

const CASE = makeCase().id
const OTHER = "01K6CASE000000000000000002"
const SHA = "9f2c41d0b8a7e3c155d09fa2c4e18b670a3d9e2f71c6b458e2d1a90c77b3e41a"

const cases = [
  makeCase(),
  makeCase({ id: OTHER, title: "Harbour crane", tags: ["port"] }),
  makeCase({
    id: "01K6CASE000000000000000003",
    title: "Old harbour",
    status: "archived",
  }),
]

function entity(id: string, title: string, caseId = CASE): SearchHit {
  return {
    kind: "entity",
    id,
    case_id: caseId,
    case_title: cases.find((c) => c.id === caseId)?.title ?? "",
    title,
    snippet: [],
    rank: 1,
    ts: "2026-10-03T08:30:00Z",
    entity_schema: "Person",
  }
}

const pivot = (overrides: Partial<PivotOut>): PivotOut => ({
  adapter: "revimg_yandex",
  title: "Yandex Images",
  kind: "Image",
  value: SHA,
  input: { image_sha256: SHA },
  enabled: true,
  off_reason: null,
  noisy: false,
  ...overrides,
})

function mockCases() {
  server.use(
    http.get(api("/cases"), () =>
      HttpResponse.json({ items: cases, next_cursor: null })
    )
  )
}

function mockSearch(hits: SearchHit[]) {
  const seen: URLSearchParams[] = []
  server.use(
    http.get(api("/cases/:id/entities"), ({ request, params }) => {
      const q = new URL(request.url).searchParams.get("q") ?? ""
      return HttpResponse.json({
        items: hits
          .filter(
            (h) =>
              h.case_id === params.id &&
              h.title.toLowerCase().includes(q.toLowerCase())
          )
          .map((h) => ({ id: h.id, caption: h.title, schema: "Person" })),
      })
    }),
    http.get(api("/search"), ({ request }) => {
      const params = new URL(request.url).searchParams
      seen.push(params)
      return HttpResponse.json({ items: hits, next_cursor: null })
    })
  )
  return seen
}

function mockGraph(pivots: PivotOut[], caseOfEntity = CASE) {
  const jobs: unknown[] = []
  const node = {
    id: "e-jane",
    case_id: caseOfEntity,
    schema: "Person",
    caption: "Jane Doe",
    fingerprint: null,
    merged_into: null,
    created_at: "2026-10-11T08:00:00Z",
    updated_at: "2026-10-11T08:00:00Z",
  }
  server.use(
    http.get(api(`/cases/${CASE}/graph`), () =>
      HttpResponse.json({
        nodes: [{ ...node, depth: 0 }],
        edges: [],
        truncated: false,
      })
    ),
    http.get(api(`/cases/${CASE}/graph/facets`), () =>
      HttpResponse.json({
        schemata: { Person: 1 },
        sources: {},
        seen_from: null,
        seen_to: null,
      })
    ),
    http.get(api("/entities/:id/merges"), () => HttpResponse.json([])),
    http.get(api("/entities/e-jane"), () =>
      HttpResponse.json({ ...node, properties: {}, statements: [] })
    ),
    http.get(api("/entities/e-jane/pivots"), () => HttpResponse.json(pivots)),
    http.get(api("/jobs/:id"), () => new Promise<never>(() => {})),
    http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
      jobs.push(await request.json())
      return HttpResponse.json({ job_id: "j1" }, { status: 202 })
    })
  )
  return jobs
}

async function openPalette(user: ReturnType<typeof userEvent.setup>) {
  await user.keyboard("{Control>}k{/Control}")
  const dialog = await screen.findByRole("dialog", { name: "Command palette" })
  const input = within(dialog).getByRole("combobox")
  await waitFor(() => expect(input).toHaveFocus())
  return dialog
}

const highlighted = (dialog: HTMLElement) =>
  within(dialog)
    .getAllByRole("option")
    .find((o) => o.getAttribute("aria-selected") === "true")

describe("command palette (UI-004)", () => {
  it("opens and closes with the shortcut and from the rail", async () => {
    await renderApp("/cases")
    const user = userEvent.setup()
    await screen.findByRole("heading", { name: "Cases" })
    await openPalette(user)
    await user.keyboard("{Control>}k{/Control}")
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    await user.keyboard("{Meta>}k{/Meta}")
    await screen.findByRole("dialog", { name: "Command palette" })
    await user.keyboard("map{Control>}k{/Control}{Control>}k{/Control}")
    // Reopened at once, it starts over.
    expect(await screen.findByRole("combobox")).toHaveValue("")
    await user.keyboard("{Escape}")
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    await user.click(screen.getByRole("button", { name: "Command palette" }))
    await screen.findByRole("dialog", { name: "Command palette" })
  })

  it("jumps to a case by its title, open cases first", async () => {
    mockCases()
    mockSearch([])
    const { router } = await renderApp("/cases")
    const user = userEvent.setup()
    const dialog = await openPalette(user)
    const list = await within(dialog).findByRole("group", { name: "Cases" })
    // Archived cases show only when searched for.
    expect(within(list).queryByText("Old harbour")).toBeNull()
    await user.keyboard("harb")
    expect(
      within(list)
        .getAllByRole("option")
        .map((o) => o.textContent)
    ).toEqual(["Harbour crane", "Old harbourArchived"])
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${OTHER}`)
    )
    expect(screen.queryByRole("dialog")).toBeNull()
  })

  it("finds entities here and in other cases and opens one in the graph", async () => {
    mockCases()
    mockGraph([])
    const seen = mockSearch([
      entity("e-jane", "Jane Doe"),
      entity("e-j2", "Jane Roe", OTHER),
    ])
    const { router } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    const dialog = await openPalette(user)
    await user.keyboard("jane")
    const here = await within(dialog).findByRole("group", {
      name: "Entities in this case",
    })
    const jane = await within(here).findByRole("option", { name: /Jane Doe/ })
    const others = within(dialog).getByRole("group", {
      name: "Entities in other cases",
    })
    expect(
      within(others)
        .getAllByRole("option")
        .map((o) => o.textContent)
    ).toEqual(["Jane RoePerson, Harbour crane"])
    expect(within(here).getAllByRole("option")).toHaveLength(1)
    // One search per pause in typing, only for entities.
    expect(new Set(seen.map((p) => p.get("q")))).toEqual(new Set(["jane"]))
    expect(seen.every((p) => p.getAll("kind").join() === "entity")).toBe(true)
    // The hit arrived after "Search everything", and is still what Enter opens.
    expect(highlighted(dialog)).toBe(jane)
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.href).toBe(
        `/cases/${CASE}/graph?root=e-jane`
      )
    )
  })

  it("keeps the item the operator moved to when entities arrive", async () => {
    mockCases()
    let answer: (() => void) | undefined
    server.use(
      http.get(api("/search"), async () => {
        await new Promise<void>((resolve) => (answer = resolve))
        return HttpResponse.json({
          items: [entity("e-map", "Map room", OTHER)],
          next_cursor: null,
        })
      })
    )
    const { router } = await renderApp("/cases")
    const user = userEvent.setup()
    const dialog = await openPalette(user)
    await user.keyboard("map{ArrowDown}")
    expect(highlighted(dialog)).toHaveTextContent("Search everything")
    await waitFor(() => expect(answer).toBeDefined())
    answer?.()
    await within(dialog).findByRole("option", { name: /Map room/ })
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.href).toBe("/search?q=map")
    )
  })

  it("says when no entity matches or the search fails", async () => {
    mockSearch([])
    await renderApp("/cases")
    const user = userEvent.setup()
    const dialog = await openPalette(user)
    await user.keyboard("zzz")
    expect(
      await within(dialog).findByText(
        "None found. Entities match on whole words here."
      )
    ).toBeInTheDocument()
    server.use(
      http.get(api("/search"), () =>
        HttpResponse.json(
          { title: "Unavailable", status: 503, detail: "database is down" },
          { status: 503 }
        )
      )
    )
    await user.keyboard("y")
    expect(
      await within(dialog).findByText(/database is down/)
    ).toBeInTheDocument()
  })

  it("runs a tool on the entity open in the graph", async () => {
    mockSearch([entity("e-jane", "Jane Doe")])
    const jobs = mockGraph([
      pivot({}),
      pivot({
        adapter: "revimg_google_lens",
        title: "Google Lens",
        enabled: false,
        off_reason: "turned off",
      }),
      pivot({ adapter: "ti_dns", title: "DNS lookup", noisy: true }),
    ])
    await renderApp(`/cases/${CASE}/graph?root=e-jane`)
    const user = userEvent.setup()
    await screen.findByRole("heading", { name: "Jane Doe" })
    const dialog = await openPalette(user)
    const tools = await within(dialog).findByRole("group", {
      name: "Run on Jane Doe",
    })
    expect(
      await within(tools).findByRole("option", { name: /Google Lens/ })
    ).toHaveAttribute("aria-disabled", "true")
    expect(
      within(tools).getByRole("option", { name: /DNS lookup/ })
    ).toHaveTextContent("Off: needs noisy actions on for this case")
    // The entity's own value finds the entity, never a tool that would run on it.
    await user.keyboard("9f2c")
    expect(within(dialog).queryByRole("group", { name: /^Run on/ })).toBeNull()
    await user.clear(within(dialog).getByRole("combobox"))
    await user.keyboard("yandex{Enter}")
    expect(await screen.findByText("Started Yandex Images")).toBeInTheDocument()
    expect(jobs).toEqual([
      { adapters: ["revimg_yandex"], input: { image_sha256: SHA } },
    ])
  })

  it("opens an entity of another case, and the one open in the graph, on its own page", async () => {
    mockCases()
    mockGraph([pivot({})])
    mockSearch([entity("e-j2", "Jane Roe", OTHER)])
    server.use(
      http.get(api("/entities/:id/across"), () =>
        HttpResponse.json({ status: 404, title: "Not found" }, { status: 404 })
      )
    )
    const { router } = await renderApp(`/cases/${CASE}/graph?root=e-jane`)
    const user = userEvent.setup()
    await screen.findByRole("heading", { name: "Jane Doe" })
    let dialog = await openPalette(user)
    await user.keyboard("across")
    await within(dialog).findByRole("option", {
      name: "See Jane Doe across cases",
    })
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.href).toBe("/entities/e-jane")
    )
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    dialog = await openPalette(user)
    await user.keyboard("roe")
    await within(dialog).findByRole("option", { name: /Jane Roe/ })
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.href).toBe("/entities/e-j2")
    )
  })

  it("offers no tools on an entity that is closed or belongs to another case", async () => {
    mockGraph([pivot({})], OTHER)
    await renderApp(`/cases/${CASE}/graph?root=e-jane`)
    const user = userEvent.setup()
    await screen.findByText("This entity belongs to another case.")
    let dialog = await openPalette(user)
    expect(within(dialog).queryByRole("group", { name: /^Run on/ })).toBeNull()
    await user.keyboard("{Escape}")
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())

    mockGraph([pivot({})])
    await renderApp(`/cases/${CASE}/graph?root=e-jane`)
    const close = await screen.findAllByRole("button", { name: "Close entity" })
    await screen.findByRole("heading", { name: "Jane Doe" })
    await user.click(close.at(-1)!)
    dialog = await openPalette(user)
    expect(within(dialog).queryByRole("group", { name: /^Run on/ })).toBeNull()
  })

  it("opens the job form with the tool picked, and no tools for an archived case", async () => {
    mockSearch([])
    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([
          demoAdapter,
          { ...demoAdapter, name: "ti_dns", title: "DNS lookup" },
          { ...demoAdapter, name: "off", title: "DNS off", enabled: false },
        ])
      )
    )
    const { unmount } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    await screen.findByRole("heading", { name: "Grain terminal fire" })
    let dialog = await openPalette(user)
    await user.keyboard("dns")
    const tools = await within(dialog).findByRole("group", {
      name: "Run a tool in this case",
    })
    expect(within(tools).getAllByRole("option")).toHaveLength(1)
    await user.keyboard("{Enter}")
    const form = await screen.findByRole("dialog", { name: "New job" })
    expect(await within(form).findByLabelText("Tool or recipe")).toHaveValue(
      "ti_dns"
    )
    // The shortcut leaves an open form alone.
    await user.keyboard("{Control>}k{/Control}")
    expect(screen.queryByRole("dialog", { name: "Command palette" })).toBeNull()
    unmount()

    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    await renderApp(`/cases/${CASE}`)
    await screen.findByText("Archived")
    dialog = await openPalette(user)
    await user.keyboard("dns")
    await within(dialog).findByText(/None found/)
    expect(
      within(dialog).queryByRole("group", { name: "Run a tool in this case" })
    ).toBeNull()
  })

  it("asks what is written as a question, and nothing else, with Enter (AI-015)", async () => {
    mockCases()
    mockSearch([])
    const asked: unknown[] = []
    server.use(
      http.post(api("/questions"), async ({ request }) => {
        asked.push(await request.json())
        return HttpResponse.json({ id: "Q1" }, { status: 201 })
      })
    )
    const { router } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    let dialog = await openPalette(user)
    await user.keyboard("anna lind")
    const all = await within(dialog).findByRole("option", {
      name: /^Ask every case/,
    })
    expect(all).toHaveAttribute("aria-selected", "false")
    await user.keyboard("{Enter}")
    await waitFor(() => expect(router.state.location.pathname).toBe("/search"))
    expect(asked).toEqual([])

    await router.navigate({ to: "/cases/$caseId", params: { caseId: CASE } })
    dialog = await openPalette(user)
    await user.keyboard("who owns it?")
    await waitFor(() =>
      expect(
        within(dialog).getByRole("option", { name: /^Ask this case/ })
      ).toHaveAttribute("aria-selected", "true")
    )
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/ask/Q1`)
    )
    expect(asked).toEqual([{ question: "who owns it?", case_ids: [CASE] }])
  })

  it("doesn't ask every case with Enter in a case no hosted model may see (AI-015)", async () => {
    mockCases()
    mockSearch([])
    const asked: unknown[] = []
    server.use(
      http.get(api(`/cases/${CASE}`), () =>
        HttpResponse.json(makeCase({ llm_policy: "local_only" }))
      ),
      http.post(api("/questions"), async ({ request }) => {
        asked.push(await request.json())
        return HttpResponse.json({ id: "Q1" }, { status: 201 })
      })
    )
    const { router } = await renderApp(`/cases/${CASE}`)
    const user = userEvent.setup()
    const dialog = await openPalette(user)
    await user.keyboard("who owns it?")
    const here = await within(dialog).findByRole("option", {
      name: /^Ask this case.*Off: its AI choice/,
    })
    expect(here).toHaveAttribute("aria-disabled", "true")
    expect(
      within(dialog).getByRole("option", { name: /^Ask every case/ })
    ).toHaveAttribute("aria-selected", "false")
    await user.keyboard("{Enter}")
    await waitFor(() => expect(router.state.location.pathname).toBe("/search"))
    expect(asked).toEqual([])
  })
})
