import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type {
  EntitySetIn,
  EntitySetOut,
  ExploreChains,
  ExploreChainsIn,
} from "@/api/gen/types.gen"
import { makeItem, vocabulary } from "@/features/explore/testing"
import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { DOSSIER, makeDossier, serveDossier } from "@/features/dossier/testing"
import { chainOf, makeLink, thing } from "./testing"

// Cytoscape draws on a canvas jsdom doesn't have; what the page gives it to draw is what we test.
vi.mock("@/features/graph/cytoscape-view", () => ({
  CytoscapeView: ({
    nodes,
    lit,
    onSelect,
  }: {
    nodes: { id: string; caption: string }[]
    lit?: ReadonlySet<string> | null
    onSelect: (id: string) => void
  }) => (
    <div data-testid="canvas" data-lit={lit ? [...lit].join(" ") : ""}>
      {nodes.map((n) => (
        <button key={n.id} type="button" onClick={() => onSelect(n.id)}>
          node {n.caption}
        </button>
      ))}
    </div>
  ),
}))

const CASE = makeCase().id
const SHA = "9f2c41d0b8a7e3c155d09fa2c4e18b670a3d9e2f71c6b458e2d1a90c77b3e41a"
const jane = thing("e-jane", "Jane Doe")
const quay = thing("e-quay", "Quay Ltd", "Company")
const omar = thing("e-omar", "Omar Roe")
const bank = thing("e-bank", "Big Bank", "Company")

const found = (more: Partial<ExploreChains> = {}): ExploreChains => ({
  chains: [
    chainOf(
      [jane, quay, omar],
      [
        makeLink({ forward: true, evidence: [SHA] }),
        makeLink({ forward: false, label: "directs" }),
      ]
    ),
  ],
  total: 1,
  more: false,
  from: 1,
  to: 1,
  both: 0,
  in_both: [],
  searched: 2,
  stopped: null,
  hubs: [],
  hubs_total: 0,
  ...more,
})

function mockChains(answer: (body: ExploreChainsIn) => ExploreChains) {
  const asked: ExploreChainsIn[] = []
  const known = [jane, quay, omar, bank]
  server.use(
    http.get(api("/explore/vocabulary"), () => HttpResponse.json(vocabulary)),
    http.post(api("/explore"), async ({ request }) => {
      const { set } = (await request.json()) as { set: { ids?: string[] } }
      const items = known
        .filter((t) => !set.ids || set.ids.includes(t.id))
        .map((t) => makeItem(t.id, t.caption, t.schema))
      return HttpResponse.json({
        items,
        next_cursor: null,
        total: items.length,
      })
    }),
    http.post(api("/explore/counts"), () =>
      HttpResponse.json({ total: known.length, counts: [] })
    ),
    http.post(api("/explore/chains"), async ({ request }) => {
      const body = (await request.json()) as ExploreChainsIn
      asked.push(body)
      return HttpResponse.json(answer(body))
    }),
    http.get(api("/cases/:id/entities"), ({ request }) => {
      const q = new URL(request.url).searchParams.get("q") ?? ""
      return HttpResponse.json({
        items: [
          ...known,
          { id: "e-own", caption: "Doe ownership", schema: "Ownership" },
        ].filter((t) => t.caption.includes(q)),
        next_cursor: null,
      })
    }),
    http.get(api("/search"), () =>
      HttpResponse.json({ items: [], next_cursor: null })
    )
  )
  return asked
}

const address = (search: object) =>
  "?" +
  Object.entries(search)
    .map(([k, v]) => `${k}=${encodeURIComponent(JSON.stringify(v))}`)
    .join("&")
const page = `/cases/${CASE}/graph/connections`
const ends = { from: { ids: ["e-jane"] }, to: { ids: ["e-omar"] } }
const chains = () => screen.findByRole("region", { name: "Chains" })

beforeEach(() => localStorage.clear())

describe("How are these connected? (GRAPH-012)", () => {
  it("writes each link as a sentence with its evidence, and draws the chain", async () => {
    mockChains(() => found())
    await renderApp(page + address(ends))
    const list = within(await chains())
    expect(await list.findByText("1 chain, with 2 links")).toBeInTheDocument()
    const steps = list.getAllByRole("paragraph").map((p) => p.textContent)
    expect(steps).toContain("Jane Doe owns Quay Ltd.")
    expect(steps).toContain("Omar Roe directs Quay Ltd.")
    expect(list.getByRole("link", { name: /^evidence 9f2c/ })).toHaveAttribute(
      "href",
      `/cases/${CASE}/evidence?sha=${SHA}`
    )
    expect(screen.getByTestId("canvas")).toHaveTextContent("node Quay Ltd")

    await userEvent.click(
      list.getByRole("button", { name: /^Jane Doe to Omar Roe/ })
    )
    expect(screen.getByTestId("canvas").dataset.lit).toContain("e-quay")
  })

  it("looks again without a thing, and Back brings it back", async () => {
    const asked = mockChains((body) =>
      body.avoid ? found({ chains: [], total: 0, searched: 5 }) : found()
    )
    const { router } = await renderApp(page + address(ends))
    const without = await screen.findByText("Look again without")
    await userEvent.click(
      within(without).getByRole("button", { name: "Quay Ltd" })
    )
    expect(
      await screen.findByText("No chain of up to 5 links")
    ).toBeInTheDocument()
    expect(asked.at(-1)?.avoid).toEqual({ ids: ["e-quay"] })
    expect(await screen.findByText("Without Quay Ltd")).toBeInTheDocument()
    router.history.back()
    expect(await screen.findByText("1 chain, with 2 links")).toBeInTheDocument()
  })

  it("goes through a hub when told to", async () => {
    const asked = mockChains((body) =>
      body.through
        ? found()
        : found({
            chains: [],
            total: 0,
            searched: 5,
            hubs: [{ thing: bank, value: null, n: 4100 }],
            hubs_total: 1,
          })
    )
    await renderApp(page + address(ends))
    expect(
      await screen.findByText("Went round 1 that connects too much")
    ).toBeInTheDocument()
    await userEvent.click(
      screen.getByRole("button", { name: "Go through Big Bank" })
    )
    expect(await screen.findByText("1 chain, with 2 links")).toBeInTheDocument()
    expect(asked.at(-1)?.through).toEqual(["e-bank"])
  })

  it("says when it didn't look at everything", async () => {
    mockChains(() =>
      found({ chains: [], total: 0, searched: 2, stopped: "size" })
    )
    await renderApp(page + address(ends))
    expect(await screen.findByText("No chain found yet")).toBeInTheDocument()
    expect(
      screen.getByText(/Every chain of up to 2 links was looked at/)
    ).toBeInTheDocument()
  })

  it("asks for the other end, and offers no relationship as one", async () => {
    const asked = mockChains(() => found())
    await renderApp(page + address({ from: ends.from }))
    const user = userEvent.setup()
    expect(
      await screen.findByText("Choose what it should be connected to.")
    ).toBeInTheDocument()
    expect(asked).toHaveLength(0)
    await user.click(
      within(screen.getByRole("group", { name: "To" })).getByRole("button", {
        name: "Choose",
      })
    )
    const dialog = within(await screen.findByRole("dialog"))
    await user.type(dialog.getByLabelText("Name"), "Doe")
    // Neither the relationship nor the end that is taken.
    expect((await dialog.findAllByText("None found.")).length).toBe(2)
    await user.clear(dialog.getByLabelText("Name"))
    await user.type(dialog.getByLabelText("Name"), "Omar")
    await user.click(await dialog.findByRole("button", { name: /Omar Roe/ }))
    await waitFor(() => expect(asked.at(-1)?.to).toEqual({ ids: ["e-omar"] }))
  })

  it("opens from the rows chosen in the Explorer", async () => {
    const asked = mockChains(() => found())
    const { router } = await renderApp("/explore")
    const user = userEvent.setup()
    for (const name of ["Jane Doe", "Omar Roe"])
      await user.click(
        await screen.findByRole("checkbox", { name: `Choose ${name}` })
      )
    await user.click(screen.getByRole("button", { name: "How connected?" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe("/explore/connections")
    )
    await waitFor(() =>
      expect(asked.at(-1)?.from).toEqual({ ids: ["e-jane", "e-omar"] })
    )
    expect(asked.at(-1)?.to).toBeUndefined()
  })
})

describe("searches that ask what to start from (GRAPH-012)", () => {
  const owners: EntitySetOut = {
    id: "s1",
    name: "Co-owners",
    note: "",
    kind: "query",
    case_id: null,
    set: {
      find: { where: [{ linked: { to: { start: { is: ["Person"] } } } }] },
    },
    columns: [],
    sort: [],
    size: null,
    starts_from: ["Person"],
    created_at: "2026-12-22T10:00:00Z",
    updated_at: "2026-12-22T10:00:00Z",
  }

  it("is saved from a search that starts from something", async () => {
    mockChains(() => found())
    let saved: EntitySetIn | undefined
    server.use(
      http.post(api("/sets"), async ({ request }) => {
        saved = (await request.json()) as EntitySetIn
        return HttpResponse.json(owners, { status: 201 })
      })
    )
    const { router } = await renderApp(
      "/explore" + address({ where: [{ linked: { to: { ids: ["e-jane"] } } }] })
    )
    const user = userEvent.setup()
    await screen.findByRole("checkbox", { name: "Choose Jane Doe" })
    await user.click(screen.getByRole("button", { name: "Save set" }))
    await user.click(await screen.findByRole("menuitem", { name: /new set/ }))
    const dialog = within(await screen.findByRole("dialog"))
    await user.type(dialog.getByLabelText("Name"), "Co-owners")
    await dialog.findByRole("option", {
      name: "Asked each time, in place of Jane Doe (Person)",
    })
    await user.selectOptions(
      dialog.getByLabelText("Starts from"),
      "Asked each time, in place of Jane Doe (Person)"
    )
    await user.click(dialog.getByRole("button", { name: "Save set" }))
    await waitFor(() => expect(saved?.set).toEqual(owners.set))
    // What is on screen is still the search from Jane, not the set.
    expect(router.state.location.search).not.toHaveProperty("set")
  })

  it("asks what to start from when it is opened", async () => {
    mockChains(() => found())
    server.use(
      http.get(api("/sets"), () => HttpResponse.json({ items: [owners] }))
    )
    const { router } = await renderApp(`/cases/${CASE}/explore`)
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "Saved sets" }))
    await user.click(await screen.findByRole("button", { name: /^Co-owners/ }))
    const dialog = within(
      await screen.findByRole("dialog", { name: "Start “Co-owners”" })
    )
    // A company isn't what it takes.
    await user.type(dialog.getByLabelText("Start from"), "Quay")
    expect(await dialog.findByText("None found.")).toBeInTheDocument()
    await user.clear(dialog.getByLabelText("Start from"))
    await user.type(dialog.getByLabelText("Start from"), "Omar")
    await user.click(await dialog.findByRole("button", { name: /Omar Roe/ }))
    await waitFor(() =>
      expect(router.state.location.search).toEqual({
        where: [
          { in: { run: { set: { saved: "s1" }, from: { ids: ["e-omar"] } } } },
        ],
      })
    )
  })

  it("puts the question into a dossier, and says what won't come along (CORE-017)", async () => {
    const state = serveDossier(makeDossier())
    const abroad = thing("e-quay2", "Quay Ltd", "Company", {
      id: "other",
      title: "Other case",
    })
    mockChains(() =>
      found({
        chains: [chainOf([jane, abroad, omar], [makeLink(), makeLink()])],
      })
    )
    await renderApp(page + address({ ...ends, max: 3, avoid: ["e-bank"] }))
    await chains()
    const button = screen.getByRole("button", { name: "Add to dossier" })
    await waitFor(() => expect(button).toBeEnabled())
    await userEvent.click(button)
    const dialog = within(await screen.findByRole("dialog"))
    expect(dialog.getByText(/through another case won't/)).toBeInTheDocument()
    await waitFor(() =>
      expect(dialog.getByLabelText("Dossier")).toHaveValue(DOSSIER)
    )
    await userEvent.click(dialog.getByRole("button", { name: "Add" }))
    await waitFor(() =>
      expect(state.dossier.blocks).toMatchObject([
        {
          kind: "chain",
          chains: {
            ...ends,
            max_links: 3,
            avoid: { ids: ["e-bank"] },
            across: false,
          },
        },
      ])
    )
  })

  it("has no dossier to put it in outside a case", async () => {
    mockChains(() => found())
    await renderApp("/explore/connections" + address(ends))
    await within(await chains()).findByText("1 chain, with 2 links")
    expect(
      screen.queryByRole("button", { name: "Add to dossier" })
    ).not.toBeInTheDocument()
  })
})
