import { fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type { DossierBlock, ExportOut } from "@/api/gen/types.gen"
import { FakeEventSource } from "@/test/event-source"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { CASE, DOSSIER, makeDossier, refusal, serveDossier } from "./testing"

const URL = `/cases/${CASE}/dossiers/${DOSSIER}`

const BLOCKS: DossierBlock[] = [
  { id: "t1", kind: "text", text: "# Summary\nIt is **hers**." },
  { id: "e1", kind: "entity", entity: "ada" },
  { id: "s1", kind: "set", set: { ids: ["ada"] }, heading: "People" },
]

const blocks = () =>
  within(screen.getByRole("list", { name: "Blocks", hidden: true }))
    .getAllByRole("listitem", { hidden: true })
    .filter((li) => li.dataset.at !== undefined)
const names = () => blocks().map((li) => li.getAttribute("aria-label"))
const saved = () => screen.findByText("Saved")

const entity = (id: string, caption: string, schema: string) => ({
  id,
  caption,
  schema,
  case_id: CASE,
  created_at: "2026-10-03T08:31:00Z",
  updated_at: "2026-10-03T08:31:00Z",
  fingerprint: null,
  merged_into: null,
})

beforeEach(() => {
  FakeEventSource.instances = []
  vi.stubGlobal("EventSource", FakeEventSource)
  server.use(
    http.get(api(`/cases/${CASE}/entities`), () =>
      HttpResponse.json({
        items: [
          entity("ada", "Ada Byron", "Person"),
          entity("own", "Ownership", "Ownership"),
        ],
        next_cursor: null,
      })
    ),
    http.get(api("/explore/vocabulary"), () =>
      HttpResponse.json({
        properties: [],
        types: [
          {
            name: "Ownership",
            label: "Ownership",
            plural: "Ownerships",
            is_abstract: false,
            kind_of: [],
            featured: [],
            link: { from: "owner", to: "asset" },
          },
        ],
      })
    ),
    http.post(api("/explore"), () =>
      HttpResponse.json({ items: [], total: 0, next_cursor: null })
    )
  )
})

describe("CORE-017 the dossier editor", () => {
  it("shows the text as it will read and what each block shows now", async () => {
    const state = serveDossier(makeDossier({ blocks: BLOCKS }))
    await renderApp(URL)
    expect(
      await screen.findByRole("heading", { name: "Summary" })
    ).toBeVisible()
    expect(screen.getByText("hers").tagName).toBe("STRONG")
    expect(await screen.findByText("Entity ada")).toBeVisible()
    expect(screen.getByLabelText("Heading of this table")).toHaveValue("People")
    // Each live block is asked for by itself, and a text not at all.
    expect(state.read.sort()).toEqual(["e1", "s1"])
    expect(state.saves).toEqual([])
  })

  it('puts a block in with "/" from the keyboard, where the caret is', async () => {
    const state = serveDossier(makeDossier())
    const user = userEvent.setup()
    await renderApp(URL)
    await user.click(await screen.findByRole("button", { name: "Write" }))
    await user.type(
      screen.getByRole("combobox", { name: "Text" }),
      "Owner:{Enter}/ent"
    )
    const menu = screen.getByRole("listbox", { name: "Put in" })
    expect(within(menu).getAllByRole("option")[0]).toHaveTextContent("Entity")
    await user.keyboard("{Enter}")

    const dialog = await screen.findByRole("dialog")
    const ada = await within(dialog).findByRole("radio", { name: /Ada Byron/ })
    // A relationship has no name to choose it by.
    expect(
      within(dialog).queryByRole("radio", { name: /Ownership/ })
    ).toBeNull()
    await user.click(ada)
    await user.click(within(dialog).getByRole("button", { name: "Add" }))

    expect(await screen.findByText("Entity ada")).toBeVisible()
    await saved()
    expect(state.dossier.blocks).toMatchObject([
      { kind: "text", text: "Owner:" },
      { kind: "entity", entity: "ada" },
      { kind: "text", text: "" },
    ])
    // Writing goes on below it.
    expect(screen.getByRole("combobox", { name: "Text" })).toHaveFocus()
  })

  it("moves a block with the keyboard, keeps the focus and says where it is", async () => {
    const state = serveDossier(makeDossier({ blocks: BLOCKS }))
    const user = userEvent.setup()
    await renderApp(URL)
    await screen.findByText("Entity ada")
    const down = within(blocks()[1]).getByRole("button", { name: "Move down" })
    down.focus()
    await user.keyboard("{Enter}")
    expect(names()).toEqual(["Text: Summary", "Table: People", "Entity"])
    expect(screen.getByText("Entity is now 3 of 3")).toBeInTheDocument()
    // It can't go further, so the way back has the focus.
    expect(
      within(blocks()[2]).getByRole("button", { name: "Move up" })
    ).toHaveFocus()
    await waitFor(() =>
      expect(state.dossier.blocks.map((b) => b.id)).toEqual(["t1", "s1", "e1"])
    )
    // A block that moved shows what it did: nothing is read again.
    expect(state.read).toHaveLength(2)
  })

  it("takes a block out and puts it back where it was", async () => {
    const state = serveDossier(makeDossier({ blocks: BLOCKS }))
    const user = userEvent.setup()
    await renderApp(URL)
    await screen.findByText("Entity ada")
    await user.click(
      within(blocks()[1]).getByRole("button", { name: "Remove" })
    )
    expect(names()).toEqual(["Text: Summary", "Table: People"])
    // The toast takes the pointer in a way that jsdom doesn't have.
    fireEvent.click(await screen.findByRole("button", { name: "Undo" }))
    expect(names()).toEqual(["Text: Summary", "Entity", "Table: People"])
    await waitFor(() => expect(state.dossier.blocks).toEqual(BLOCKS))
  })

  it("says what changed in a block, until it is marked as seen", async () => {
    const state = serveDossier(makeDossier({ blocks: BLOCKS }))
    state.live.e1 = {
      changes: [
        {
          label: "Email",
          added: ["ada@example.org"],
          removed: [],
          more: false,
        },
        {
          label: "Entities in the set",
          added: ["3"],
          removed: ["2"],
          more: false,
        },
      ],
    }
    let seen = 0
    server.use(
      http.post(api(`/dossiers/${DOSSIER}/blocks/e1/seen`), () => {
        seen += 1
        return HttpResponse.json({
          id: "e1",
          kind: "entity",
          placed_at: "2026-12-22T11:00:00Z",
          changes: [],
          more_changes: 0,
          problem: null,
          now: null,
        })
      })
    )
    const user = userEvent.setup()
    await renderApp(URL)
    expect(await screen.findByText(/1 block has changed/)).toBeVisible()
    const changes = screen.getByRole("region", { name: "Changes" })
    expect(changes).toHaveTextContent("Now also: ada@example.org")
    expect(changes).toHaveTextContent("3, before: 2")
    await user.click(
      within(changes).getByRole("button", { name: "Mark as seen" })
    )
    await waitFor(() =>
      expect(screen.queryByText(/has changed/)).not.toBeInTheDocument()
    )
    expect(seen).toBe(1)
  })

  it("saves first, then exports, and marks the block an export is refused for", async () => {
    const state = serveDossier(makeDossier({ blocks: BLOCKS }))
    const sent: unknown[] = []
    let refuse = true
    let list: Partial<ExportOut>[] = []
    server.use(
      http.post(api(`/dossiers/${DOSSIER}/export`), async ({ request }) => {
        sent.push([await request.json(), state.dossier.title])
        if (refuse) return refusal(2, "there is no such saved set", "")
        const job = {
          job_id: "j1",
          status: "queued",
          title: state.dossier.title,
          created_at: "2026-12-22T10:00:00Z",
          finished_at: null,
          error: null,
          result: null,
          report_available: false,
          zip_available: false,
        }
        list = [
          { ...job, dossier_id: DOSSIER },
          { ...job, job_id: "j2", title: "Of the case", dossier_id: null },
        ]
        return HttpResponse.json({ job_id: "j1" }, { status: 202 })
      }),
      http.get(api(`/cases/${CASE}/exports`), () => HttpResponse.json(list))
    )
    const user = userEvent.setup()
    await renderApp(URL)
    const title = await screen.findByLabelText("Title of the dossier")
    await user.clear(title)
    await user.type(title, "Final")
    await user.click(screen.getByRole("button", { name: "Export" }))
    const dialog = await screen.findByRole("dialog")
    await user.click(within(dialog).getByRole("button", { name: "Export" }))
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "One block can't be exported"
    )
    expect(blocks()[2]).toHaveTextContent("there is no such saved set")

    refuse = false
    await user.click(within(dialog).getByLabelText(/Also the files its values/))
    await user.click(within(dialog).getByRole("button", { name: "Export" }))
    const made = await screen.findByRole("region", { name: "Exports" })
    expect(made).toHaveTextContent("Final")
    expect(made).not.toHaveTextContent("Of the case")
    expect(sent).toEqual([
      [{ evidence: "shown" }, "Final"],
      [{ evidence: "cited" }, "Final"],
    ])
  })

  it("only shows the dossier of an archived case", async () => {
    serveDossier(makeDossier({ blocks: BLOCKS }))
    server.use(
      http.get(api(`/cases/${CASE}`), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    await renderApp(URL)
    expect(await screen.findByText("Entity ada")).toBeVisible()
    expect(screen.getByRole("heading", { name: "People" })).toBeVisible()
    expect(screen.queryByRole("textbox")).toBeNull()
    for (const name of ["Export", "Write", "Move up", "Remove"])
      expect(screen.queryByRole("button", { name })).toBeNull()
  })
})

describe("CORE-017 the case's dossiers", () => {
  it("lists them and makes one", async () => {
    serveDossier(makeDossier())
    const sent: unknown[] = []
    server.use(
      http.post(api(`/cases/${CASE}/dossiers`), async ({ request }) => {
        sent.push(await request.json())
        return HttpResponse.json(makeDossier(), { status: 201 })
      })
    )
    const user = userEvent.setup()
    const { router } = await renderApp(`/cases/${CASE}/dossiers`)
    expect(
      await screen.findByRole("link", { name: "Who owns the ship" })
    ).toHaveAttribute("href", URL)
    await user.click(screen.getByRole("button", { name: "New dossier" }))
    await user.type(await screen.findByLabelText("Title"), "The ship{Enter}")
    await waitFor(() => expect(router.state.location.pathname).toBe(URL))
    expect(sent).toEqual([{ title: "The ship" }])
  })

  it("opens the question of a chain in Connections, in this case alone", async () => {
    serveDossier(
      makeDossier({
        blocks: [
          {
            id: "c1",
            kind: "chain",
            chains: {
              from: { ids: ["a"] },
              to: { ids: ["b"] },
              max_links: 3,
              avoid: { ids: ["x"] },
            },
          },
        ],
      })
    )
    await renderApp(URL)
    const link = await screen.findByRole("link", {
      name: "Open in Connections",
    })
    const url = new window.URL(link.getAttribute("href") ?? "", "http://x")
    expect(url.pathname).toBe(`/cases/${CASE}/graph/connections`)
    expect(
      Object.fromEntries(
        [...url.searchParams].map(([k, v]) => [k, JSON.parse(v)])
      )
    ).toEqual({
      from: { ids: ["a"] },
      to: { ids: ["b"] },
      max: 3,
      avoid: ["x"],
      within: true,
    })
  })

  it("takes a block from another screen, after a save that came in between", async () => {
    const state = serveDossier(makeDossier({ blocks: BLOCKS.slice(0, 1) }))
    state.refuse = HttpResponse.json({ status: 409 }, { status: 409 })
    const item = makeEvidence()
    server.use(
      http.get(api(`/cases/${CASE}/evidence`), () =>
        HttpResponse.json({ items: [item], next_cursor: null })
      )
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/evidence?view=list`)
    await user.click(
      await screen.findByRole("button", { name: "Add to dossier" })
    )
    const dialog = await screen.findByRole("dialog")
    await waitFor(() =>
      expect(within(dialog).getByLabelText("Dossier")).toHaveValue(DOSSIER)
    )
    await user.click(within(dialog).getByRole("button", { name: "Add" }))
    expect(
      await screen.findByText("Added to “Who owns the ship”")
    ).toBeVisible()
    expect(state.dossier.blocks).toMatchObject([
      { id: "t1" },
      { kind: "evidence", sha256: item.sha256 },
    ])
  })
})
