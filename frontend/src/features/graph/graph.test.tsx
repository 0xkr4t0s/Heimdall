import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type {
  EntityDetail,
  FoundOut,
  GraphNode,
  GraphOut,
  LastRunOut,
  PivotOut,
  RecipePivotOut,
} from "@/api/gen/types.gen"
import { api, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"

// Cytoscape draws on a canvas jsdom doesn't have; the page's own entity list is what we drive.
vi.mock("./cytoscape-view", () => ({
  CytoscapeView: ({
    nodes,
    onExpand,
  }: {
    nodes: GraphNode[]
    onExpand: (id: string) => void
  }) => (
    <div data-testid="canvas">
      {nodes.map((n) => (
        <button key={n.id} type="button" onDoubleClick={() => onExpand(n.id)}>
          node {n.caption}
        </button>
      ))}
    </div>
  ),
}))

const CASE = "01K6CASE000000000000000001"
const SHA = "9f2c41d0b8a7e3c155d09fa2c4e18b670a3d9e2f71c6b458e2d1a90c77b3e41a"

function node(id: string, caption: string, schema: string, depth = 0) {
  return {
    id,
    case_id: CASE,
    schema,
    caption,
    fingerprint: null,
    merged_into: null,
    created_at: "2026-10-11T08:00:00Z",
    updated_at: "2026-10-11T08:00:00Z",
    depth,
  } satisfies GraphNode
}

const jane = node("e-jane", "Jane Doe", "Person")
const photo = node("e-photo", "photo.png", "Image")
const account = node("e-acct", "jdoe", "UserAccount", 1)

const detail: EntityDetail = {
  ...photo,
  properties: { fileName: ["photo.png"], contentHash: [SHA] },
  statements: [
    {
      id: 1,
      entity_id: "e-photo",
      prop: "fileName",
      prop_type: "string",
      value: "photo.png",
      origin: "adapter",
      adapter: "demo_echo",
      run_id: "r1",
      evidence_sha256: SHA,
      confidence: 0.8,
      observed_at: "2026-10-11T08:00:00Z",
      first_seen: "2026-10-11T08:00:00Z",
      last_seen: "2026-10-11T08:00:00Z",
      ai_status: null,
      retracted_at: null,
    },
    {
      id: 2,
      entity_id: "e-photo",
      prop: "title",
      prop_type: "string",
      value: "Port at dusk",
      origin: "ai",
      adapter: null,
      run_id: null,
      evidence_sha256: null,
      confidence: 0.5,
      observed_at: "2026-10-11T08:00:00Z",
      first_seen: "2026-10-11T08:00:00Z",
      last_seen: "2026-10-11T08:00:00Z",
      ai_status: "proposed",
      retracted_at: null,
    },
  ],
}

const pivots: PivotOut[] = [
  {
    adapter: "revimg_yandex",
    title: "Yandex Images (reverse search)",
    kind: "Image",
    value: SHA,
    input: { image_sha256: SHA },
    enabled: true,
    off_reason: null,
    noisy: false,
  },
  {
    adapter: "revimg_google_lens",
    title: "Google Lens (reverse search)",
    kind: "Image",
    value: SHA,
    input: { image_sha256: SHA },
    enabled: false,
    off_reason: "turned off",
    noisy: false,
  },
]

function mockGraph(onQuery: (q: URLSearchParams) => GraphOut) {
  server.use(
    http.get(api(`/cases/${CASE}/graph`), ({ request }) =>
      HttpResponse.json(onQuery(new URL(request.url).searchParams))
    ),
    http.get(api(`/cases/${CASE}/ai/proposals`), () =>
      HttpResponse.json({ items: [] })
    ),
    http.get(api("/entities/:id/merges"), () => HttpResponse.json([])),
    http.get(api(`/cases/${CASE}/graph/facets`), () =>
      HttpResponse.json({
        schemata: { Image: 1, Person: 1, UserAccount: 1 },
        sources: { demo_echo: 2, operator: 1 },
        seen_from: "2026-10-11T08:00:00Z",
        seen_to: "2026-10-11T08:00:00Z",
      })
    )
  )
}

const found = (kind: string, count: number): FoundOut => ({
  kind,
  count,
  found: count,
  says: [],
})

describe("graph view (GRAPH-005)", () => {
  it("shows a set from the Explorer, and says what is missing (GRAPH-011)", async () => {
    mockGraph((q) => {
      const root = q.get("root")
      if (!root) return { nodes: [jane, photo], edges: [], truncated: false }
      return { nodes: [jane, account], edges: [], truncated: false }
    })
    server.use(
      http.get(api(`/cases/${CASE}/graph`), ({ request }) =>
        new URL(request.url).searchParams.get("root") === "e-gone"
          ? HttpResponse.json(
              { title: "Not Found", status: 404, detail: "no such entity" },
              { status: 404 }
            )
          : undefined
      )
    )
    const ids = encodeURIComponent(JSON.stringify([jane.id, "e-gone"]))
    await renderApp(`/cases/${CASE}/graph?ids=${ids}`)
    const list = await screen.findByRole("navigation", {
      name: "Entities in view",
    })
    expect(await within(list).findByText("Jane Doe")).toBeInTheDocument()
    // A neighbour that wasn't chosen stays out.
    expect(within(list).queryByText("jdoe")).not.toBeInTheDocument()
    expect(
      screen.getByText(/1 of the chosen entities could not be shown/)
    ).toBeInTheDocument()
    await userEvent.click(
      screen.getByRole("button", { name: /show whole case/ })
    )
    expect(await screen.findByText("photo.png")).toBeInTheDocument()
  })

  it("asks how an entity is connected to the next one chosen (GRAPH-012)", async () => {
    mockGraph(() => ({ nodes: [jane, photo], edges: [], truncated: false }))
    let asked: unknown
    server.use(
      http.get(api("/entities/:id"), () => HttpResponse.json(detail)),
      http.get(api("/entities/:id/pivots"), () => HttpResponse.json([])),
      http.post(api("/explore"), () =>
        HttpResponse.json({ items: [], next_cursor: null, total: 0 })
      ),
      http.post(api("/explore/chains"), async ({ request }) => {
        asked = await request.json()
        return HttpResponse.json({
          chains: [],
          total: 0,
          more: false,
          from: 1,
          to: 1,
          both: 0,
          in_both: [],
          searched: 5,
          stopped: null,
          hubs: [],
          hubs_total: 0,
        })
      })
    )
    await renderApp(`/cases/${CASE}/graph`)
    const list = await screen.findByRole("navigation", {
      name: "Entities in view",
    })
    const user = userEvent.setup()
    await user.click(await within(list).findByText("photo.png"))
    await user.click(
      await screen.findByRole("button", { name: "Connected to…" })
    )
    expect(
      screen.getByText(/Choose what photo.png should be connected to/)
    ).toBeInTheDocument()
    await user.click(within(list).getByText("Jane Doe"))
    await waitFor(() =>
      expect(asked).toMatchObject({
        from: { ids: ["e-photo"] },
        to: { ids: ["e-jane"] },
      })
    )
  })

  it("filters by source and type and expands an entity's neighbours", async () => {
    const queries: URLSearchParams[] = []
    mockGraph((q) => {
      queries.push(q)
      if (q.get("root") === jane.id)
        return {
          nodes: [{ ...jane, depth: 0 }, account],
          edges: [
            {
              source_id: account.id,
              target_id: jane.id,
              rel_entity_id: null,
              schema: "UserAccount",
              prop: "owner",
              directed: true,
            },
          ],
          truncated: false,
        }
      if (q.getAll("source").includes("operator"))
        return { nodes: [jane], edges: [], truncated: false }
      return { nodes: [jane, photo], edges: [], truncated: false }
    })
    await renderApp(`/cases/${CASE}/graph`)
    const list = await screen.findByRole("navigation", {
      name: "Entities in view",
    })
    await within(list).findByText("photo.png")
    expect(within(list).getByText("2 entities")).toBeInTheDocument()

    const user = userEvent.setup()
    await user.click(screen.getByRole("button", { name: /Sources/ }))
    await user.click(
      await screen.findByRole("menuitemcheckbox", { name: /You/ })
    )
    await waitFor(() =>
      expect(within(list).queryByText("photo.png")).not.toBeInTheDocument()
    )
    expect(queries.at(-1)?.getAll("source")).toEqual(["operator"])

    await user.dblClick(screen.getByRole("button", { name: "node Jane Doe" }))
    await within(list).findByText("jdoe")
    const expansion = queries.find((q) => q.get("root") === jane.id)
    expect(expansion?.get("depth")).toBe("1")
    expect(expansion?.getAll("source")).toEqual(["operator"])
  })

  it("marks an entity that has values nobody has checked", async () => {
    mockGraph(() => ({ nodes: [jane, photo], edges: [], truncated: false }))
    const proposal = (entity_id: string, entity_live: boolean) => ({
      id: `${entity_id}-${entity_live}`,
      entity_id,
      entity_live,
      statements: [{ id: 1 }, { id: 2 }],
    })
    server.use(
      http.get(api(`/cases/${CASE}/ai/proposals`), () =>
        HttpResponse.json({
          items: [proposal(jane.id, true), proposal("not-in-the-graph", false)],
        })
      )
    )
    await renderApp(`/cases/${CASE}/graph`)
    const list = await screen.findByRole("navigation", {
      name: "Entities in view",
    })
    expect(
      await within(list).findByRole("button", {
        name: /Jane Doe\s*2 not checked/,
      })
    ).toBeInTheDocument()
    expect(within(list).getAllByText(/not checked/)).toHaveLength(1)
  })

  it("shows an entity's statements with provenance and runs a pivot in one click", async () => {
    mockGraph(() => ({ nodes: [jane, photo], edges: [], truncated: false }))
    let job: unknown
    server.use(
      http.get(api(`/entities/${photo.id}`), () => HttpResponse.json(detail)),
      http.get(api(`/entities/${photo.id}/pivots`), () =>
        HttpResponse.json(pivots)
      ),
      http.post(api(`/cases/${CASE}/jobs`), async ({ request }) => {
        job = await request.json()
        return HttpResponse.json({ job_id: "j1" }, { status: 202 })
      })
    )
    await renderApp(`/cases/${CASE}/graph`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: /^photo\.png/ }))
    const panel = await screen.findByRole("complementary", {
      name: "Selected entity",
    })
    expect(
      (await within(panel).findAllByText("Port at dusk")).length
    ).toBeGreaterThan(0)
    // M2.3 merge and split controls sit in the same panel.
    expect(within(panel).getByText("Merge with")).toBeInTheDocument()
    expect(within(panel).getByText("Not checked")).toBeInTheDocument()
    expect(
      within(panel).getByRole("link", { name: /evidence 9f2c41d0/ })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence?sha=${SHA}`)

    const lens = await within(panel).findByRole("button", {
      name: `Run Google Lens (reverse search) on ${SHA}`,
    })
    expect(lens).toBeDisabled()
    await user.click(
      within(panel).getByRole("button", {
        name: `Run Yandex Images (reverse search) on ${SHA}`,
      })
    )
    await waitFor(() =>
      expect(job).toEqual({
        adapters: ["revimg_yandex"],
        input: { image_sha256: SHA },
      })
    )
    expect(
      await screen.findByText("Started Yandex Images (reverse search)")
    ).toBeInTheDocument()
  })

  it("says how a pivot's last run ended, and follows one that runs (UI-011)", async () => {
    mockGraph(() => ({ nodes: [photo], edges: [], truncated: false }))
    let reads = 0
    server.use(
      http.get(api(`/entities/${photo.id}`), () => HttpResponse.json(detail)),
      http.get(api(`/entities/${photo.id}/pivots`), () => {
        reads += 1
        const last_run: LastRunOut = {
          run_id: "r1",
          job_id: "j1",
          status: reads === 1 ? "running" : "succeeded",
          error_class: null,
          error_message: null,
          created_at: "2026-10-03T08:39:00Z",
          finished_at: null,
          results: reads === 1 ? [] : [found("RevImgHit", 12)],
        }
        return HttpResponse.json([{ ...pivots[0], last_run }, pivots[1]])
      })
    )
    await renderApp(`/cases/${CASE}/graph`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: /^photo\.png/ }))
    const of = `last run of ${pivots[0].title} on ${SHA}`
    expect(
      await screen.findByRole("link", { name: `Running: ${of}` })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/j1`)
    expect(
      await screen.findByRole(
        "link",
        { name: `12 matches: ${of}` },
        { timeout: 4000 }
      )
    ).toBeInTheDocument()
    // The other one never ran.
    expect(screen.getAllByText(/^Last run/)).toHaveLength(1)
  })

  it("starts a recipe in one click, and says why one can't start (CORE-013)", async () => {
    mockGraph(() => ({ nodes: [photo], edges: [], truncated: false }))
    const offers: RecipePivotOut[] = [
      {
        recipe: "domain_pivot",
        title: "Domain pivot",
        summary: "Looks up a domain.",
        kind: "HdDomain",
        value: "example.com",
        input: { domain: "example.com" },
        enabled: true,
        off_reason: null,
        last_job: {
          job_id: "j0",
          status: "running",
          waiting: true,
          created_at: "2026-10-03T08:39:00Z",
          finished_at: null,
        },
      },
      {
        recipe: "new_video",
        title: "New video",
        summary: "Saves a video.",
        kind: "Url",
        value: "https://example.com/",
        input: { url: "https://example.com/" },
        enabled: false,
        off_reason: "Media ingest is off (turned off)",
        last_job: null,
      },
    ]
    let started: unknown
    server.use(
      http.get(api(`/entities/${photo.id}`), () => HttpResponse.json(detail)),
      http.get(api(`/entities/${photo.id}/pivots`), () =>
        HttpResponse.json([])
      ),
      http.get(api(`/entities/${photo.id}/recipes`), () =>
        HttpResponse.json(offers)
      ),
      http.post(api(`/cases/${CASE}/recipes`), async ({ request }) => {
        started = await request.json()
        return HttpResponse.json({ job_id: "j1" }, { status: 202 })
      })
    )
    await renderApp(`/cases/${CASE}/graph`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: /^photo\.png/ }))
    expect(
      await screen.findByRole("button", {
        name: "Start New video on https://example.com/",
      })
    ).toBeDisabled()
    expect(
      screen.getByText("Off: Media ingest is off (turned off)")
    ).toBeInTheDocument()
    // UI-011: what ran before.
    expect(
      screen.getByRole("link", {
        name: "Needs you: last run of Domain pivot on example.com",
      })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/j0`)
    await user.click(
      screen.getByRole("button", { name: "Start Domain pivot on example.com" })
    )
    expect(await screen.findByText("Started Domain pivot")).toBeInTheDocument()
    expect(started).toEqual({
      recipe: "domain_pivot",
      input: { domain: "example.com" },
    })
  })

  it("opens one entity's network from ?root=", async () => {
    const queries: URLSearchParams[] = []
    mockGraph((q) => {
      queries.push(q)
      return {
        nodes: [{ ...jane, depth: 0 }, account],
        edges: [],
        truncated: false,
      }
    })
    server.use(
      http.get(api(`/entities/${jane.id}`), () =>
        HttpResponse.json({ ...jane, properties: {}, statements: [] })
      ),
      http.get(api(`/entities/${jane.id}/pivots`), () => HttpResponse.json([]))
    )
    await renderApp(`/cases/${CASE}/graph?root=${jane.id}`)
    expect(
      await screen.findByRole("button", { name: /show whole case/ })
    ).toBeInTheDocument()
    expect(queries[0]?.get("root")).toBe(jane.id)
    expect(queries[0]?.get("depth")).toBe("2")
    const panel = await screen.findByRole("complementary", {
      name: "Selected entity",
    })
    expect(
      await within(panel).findByText("No tool takes this entity as input yet.")
    ).toBeInTheDocument()
  })

  it("links an entity to the same thing in other cases (GRAPH-006)", async () => {
    mockGraph(() => ({ nodes: [jane], edges: [], truncated: false }))
    const OTHER = "01K6CASE000000000000000002"
    server.use(
      http.get(api(`/entities/${jane.id}`), () =>
        HttpResponse.json({ ...jane, properties: {}, statements: [] })
      ),
      http.get(api(`/entities/${jane.id}/pivots`), () => HttpResponse.json([])),
      http.get(api(`/entities/${jane.id}/cross-case-matches`), () =>
        HttpResponse.json({
          items: [
            {
              entity: { id: "hd-other", schema: "Person", caption: "J. Doe" },
              case_id: OTHER,
              case_title: "Harbour fire",
              reason: "same email",
            },
          ],
          truncated: false,
        })
      )
    )
    await renderApp(`/cases/${CASE}/graph?root=${jane.id}`)
    const panel = await screen.findByRole("complementary", {
      name: "Selected entity",
    })
    const section = await within(panel).findByRole("region", {
      name: "In other cases",
    })
    expect(
      within(section).getByRole("link", { name: "Harbour fire" })
    ).toHaveAttribute("href", `/cases/${OTHER}/graph?root=hd-other`)
    expect(within(section).getByText("same email")).toBeInTheDocument()
  })

  it("doesn't offer pivots for an entity of another case", async () => {
    let asked = false
    mockGraph(() => ({ nodes: [], edges: [], truncated: false }))
    server.use(
      http.get(api(`/entities/${photo.id}`), () =>
        HttpResponse.json({ ...detail, case_id: "01K6CASE000000000000000002" })
      ),
      http.get(api(`/entities/${photo.id}/pivots`), () => {
        asked = true
        return HttpResponse.json(pivots)
      })
    )
    await renderApp(`/cases/${CASE}/graph?root=${photo.id}`)
    const panel = await screen.findByRole("complementary", {
      name: "Selected entity",
    })
    expect(
      await within(panel).findByText("This entity belongs to another case.")
    ).toBeInTheDocument()
    expect(within(panel).queryByRole("button", { name: /^Run/ })).toBeNull()
    expect(asked).toBe(false)
  })
})
