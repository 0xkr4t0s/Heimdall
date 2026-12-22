import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type { FeatureCollection } from "geojson"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type {
  Across,
  ExploreIn,
  ExploreItem,
  JobIn,
  NoteIn,
  SameAsIn,
} from "@/api/gen/types.gen"
import { makeItem, makePivot, vocabulary } from "@/features/explore/testing"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  CRANE,
  jane,
  janet,
  makeAcross,
  makeEntity,
  makeProperty,
  said,
  SHA,
} from "./testing"

// MapLibre needs WebGL, which jsdom doesn't have; what the page gives it to draw is what we test.
vi.mock("@/features/map/map-view", () => ({
  MapView: ({ overlay }: { overlay: FeatureCollection }) => (
    <div data-testid="map">{overlay.features.length} points</div>
  ),
}))

/** An API that knows one thing, by date asked for. */
function mockAcross(
  answer: (at: string | null) => Across = () => makeAcross(),
  around: (body: ExploreIn) => ExploreItem[] = () => []
) {
  const dates: (string | null)[] = []
  const asked: ExploreIn[] = []
  server.use(
    http.get(api("/entities/:id/across"), ({ request }) => {
      const at = new URL(request.url).searchParams.get("at")
      dates.push(at)
      return HttpResponse.json(answer(at))
    }),
    http.get(api("/explore/vocabulary"), () => HttpResponse.json(vocabulary)),
    http.post(api("/explore"), async ({ request }) => {
      const body = (await request.json()) as ExploreIn
      asked.push(body)
      const items = around(body)
      return HttpResponse.json({
        items,
        next_cursor: null,
        total: items.length,
      })
    }),
    http.get(api("/entities/:id/pivots"), ({ params }) =>
      HttpResponse.json([makePivot(`${String(params.id)}.example`)])
    ),
    http.get(api("/evidence/:sha"), ({ params, request }) =>
      HttpResponse.json(
        makeEvidence({
          sha256: String(params.sha),
          case_id: new URL(request.url).searchParams.get("case_id") ?? "",
          original_name: params.sha === SHA ? "answer.json" : "quay.jpg",
          mime: params.sha === SHA ? "application/json" : "image/jpeg",
        })
      )
    ),
    http.get(api("/map/config"), () =>
      HttpResponse.json({ basemap: null, imagery: [], attribution: "" })
    )
  )
  return { dates, asked }
}

const section = (name: string | RegExp) => screen.findByRole("region", { name })

describe("One thing across cases (GRAPH-013)", () => {
  it("shows each value with its cases and sources, and what disagrees side by side", async () => {
    mockAcross()
    await renderApp("/entities/e-jane")
    expect(
      await screen.findByRole("heading", { level: 1, name: "Jane Doe" })
    ).toBeInTheDocument()
    expect(screen.getByText("Person in 2 cases")).toBeInTheDocument()
    const known = await section("What is known")
    const terms = within(known).getAllByRole("term")
    expect(terms[0]).toHaveTextContent(
      "Birth dateThe cases or sources disagree"
    )
    expect(terms[1]).toHaveTextContent(/^Name$/)
    const email = within(known).getByText("jane@example.org").closest("li")!
    const lines = within(email).getAllByRole("listitem")
    expect(lines[0]).toHaveTextContent(/Grain terminal fire.*You/)
    expect(lines[1]).toHaveTextContent(
      /Harbour crane.*Demo echo.*confidence 60%.*evidence 9f2c/
    )
    expect(
      within(lines[1]).getByRole("link", { name: /evidence/ })
    ).toHaveAttribute("href", `/cases/${CRANE.id}/evidence?sha=${SHA}`)
    expect(await section("Where it is known")).toHaveTextContent(
      /Harbour crane.*same email, known since/
    )
  })

  it("looks for files and places among all it is linked to", async () => {
    const quay = makeEntity("e-quay", "Quay 7", "Address")
    const { asked } = mockAcross(
      () =>
        makeAcross({
          linked: [
            {
              source: jane,
              target: quay,
              relation: null,
              schema: "Person",
              prop: "addressEntity",
              directed: true,
              sources: ["operator"],
              evidence: [],
            },
          ],
        }),
      (body) =>
        body.columns?.includes("latitude")
          ? [
              makeItem("e-quay", "Quay 7", "Address", {
                values: { latitude: ["51.9"], longitude: ["4.1"] },
              }),
            ]
          : [
              makeItem("e-photo", "Quay photo", "Image", {
                values: { contentHash: ["b".repeat(64)] },
              }),
            ]
    )
    await renderApp("/entities/e-jane")
    const files = await section("Media and files")
    const media = await within(files).findByRole("list", { name: "Media" })
    expect(media).toHaveTextContent("quay.jpgLinked: Quay photo")
    expect(
      within(files).getByRole("list", { name: "Other files" })
    ).toHaveTextContent(/answer\.json.*Source of e-mail.*Harbour crane/)
    expect(await screen.findByTestId("map")).toHaveTextContent("1 points")
    for (const body of asked)
      expect(JSON.stringify(body.set)).toContain(
        '{"in":{"ids":["e-jane","e-janet","e-quay"]}}'
      )
    const links = await section("Linked to")
    expect(within(links).getByRole("link", { name: "Quay 7" })).toHaveAttribute(
      "href",
      "/entities/e-quay"
    )
  })

  it("looks back to a date, says what changed since, and changes nothing there", async () => {
    const { dates } = mockAcross((at) =>
      at
        ? makeAcross({
            at: "2026-12-05T23:59:59Z",
            entities: [jane],
            links: [],
            properties: [
              makeProperty("name", "Name", [["Jane Doe", [said(jane)]]]),
            ],
            changes: {
              joined: [{ id: "e-janet", entity: janet }],
              left: [],
              values: [
                {
                  property: "email",
                  label: "E-Mail",
                  value: "jane@example.org",
                  cut: false,
                  entity: null,
                  was: false,
                  is: true,
                  came: [said(janet)],
                  went: [],
                },
                {
                  property: "alias",
                  label: "Alias",
                  value: "JD",
                  cut: false,
                  entity: null,
                  was: true,
                  is: false,
                  came: [],
                  went: [said(jane, { retracted_at: "2026-12-20T10:00:00Z" })],
                },
              ],
              linked: [],
              unlinked: [],
              notes: [],
            },
          })
        : makeAcross()
    )
    const { router } = await renderApp("/entities/e-jane")
    const user = userEvent.setup()
    expect(await section("Tools")).toBeInTheDocument()
    const date = screen.getByLabelText("Look back to")
    await user.type(date, "2026-12-05")
    await user.click(screen.getByRole("button", { name: "Show" }))
    const changed = await section("What changed since 5 Dec 2026")
    expect(router.state.location.href).toBe("/entities/e-jane?at=2026-12-05")
    expect(dates).toEqual([null, "2026-12-05"])
    expect(changed).toHaveTextContent(
      /Became part of it 1Janet Doe in Harbour crane/
    )
    expect(changed).toHaveTextContent(/New values 1E-Mailjane@example.org/)
    expect(changed).toHaveTextContent(/No longer said 1AliasJD.*taken back/)
    expect(screen.getByText("Person in one case")).toBeInTheDocument()
    expect(screen.queryByRole("region", { name: "Tools" })).toBeNull()
    expect(screen.queryByRole("button", { name: "Same as…" })).toBeNull()
    expect(screen.queryByLabelText("New note")).toBeNull()

    await user.click(screen.getByRole("button", { name: "Back to now" }))
    expect(await section("Tools")).toBeInTheDocument()
    expect(router.state.location.href).toBe("/entities/e-jane")
    expect(screen.getByLabelText("Look back to")).toHaveValue("")
  })

  it("says when nothing was known by then", async () => {
    mockAcross(() =>
      makeAcross({
        known: false,
        entity: null,
        entities: [],
        links: [],
        properties: [],
        changes: {
          joined: [{ id: "e-jane", entity: jane }],
          left: [],
          values: [],
          linked: [],
          unlinked: [],
          notes: [],
        },
      })
    )
    await renderApp("/entities/e-jane?at=2026-01-01")
    expect(
      await screen.findByText("Nothing was known about it by then.")
    ).toBeInTheDocument()
    expect(
      screen.getByRole("heading", { level: 1, name: "Jane Doe" })
    ).toBeInTheDocument()
  })

  it("says that the linked files couldn't be looked for, not that there are none", async () => {
    mockAcross()
    server.use(
      http.post(api("/explore"), () =>
        HttpResponse.json(
          { title: "Unprocessable", status: 422, detail: "It took too long" },
          { status: 422 }
        )
      )
    )
    await renderApp("/entities/e-jane")
    const files = await section("Media and files")
    expect(await within(files).findByRole("alert")).toHaveTextContent(
      /^Couldn't look for the files of what it is linked to: It took too long/
    )
    // What the values cite is there all the same.
    expect(await within(files).findByText("answer.json")).toBeInTheDocument()
    expect(within(files).queryByText(/No picture/)).not.toBeInTheDocument()
  })

  it("explains an error and an entity that isn't there", async () => {
    server.use(
      http.get(api("/entities/:id/across"), () =>
        HttpResponse.json(
          { title: "Not Found", status: 404, detail: "entity not found" },
          { status: 404 }
        )
      )
    )
    await renderApp("/entities/e-none")
    expect(await screen.findByText(/entity not found/)).toBeInTheDocument()
  })

  it("says that an entity of another case is the same", async () => {
    mockAcross(() => makeAcross({ entities: [jane], links: [] }))
    const words: SameAsIn[] = []
    const hit = (
      id: string,
      title: string,
      kase: { id: string; title: string }
    ) => ({
      kind: "entity",
      id,
      case_id: kase.id,
      case_title: kase.title,
      title,
      entity_schema: "Person",
      snippet: [],
      rank: 1,
      ts: "2026-12-20T10:00:00Z",
    })
    server.use(
      http.get(api("/search"), () =>
        HttpResponse.json({
          items: [
            hit("e-jane2", "Jane Here", jane.case),
            hit("e-janet", "Janet Doe", CRANE),
          ],
          next_cursor: null,
        })
      ),
      http.post(api("/same-as"), async ({ request }) => {
        words.push((await request.json()) as SameAsIn)
        return HttpResponse.json(
          { id: "w1", ...words[0], decided_at: "2026-12-22T10:00:00Z" },
          { status: 201 }
        )
      })
    )
    await renderApp("/entities/e-jane")
    const user = userEvent.setup()
    await user.click(await screen.findByRole("button", { name: "Same as…" }))
    const dialog = await screen.findByRole("dialog")
    const confirm = within(dialog).getByRole("button", {
      name: "They are the same",
    })
    expect(confirm).toBeDisabled()
    await user.type(
      within(dialog).getByLabelText("Find it by name"),
      "doe{Enter}"
    )
    const found = await within(dialog).findByRole("list", {
      name: "Entities found",
    })
    // Two of one case are merged, not stated to be the same.
    expect(within(found).getAllByRole("button")).toHaveLength(1)
    await user.click(within(found).getByRole("button", { name: /Janet Doe/ }))
    await user.type(
      within(dialog).getByLabelText("Why (optional)"),
      "same face"
    )
    await user.click(confirm)
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    expect(words).toEqual([
      { a: "e-jane", b: "e-janet", same: true, note: "same face" },
    ])
  })

  it("says that two aren't the same, and takes a word back", async () => {
    const words: SameAsIn[] = []
    const withdrawn: string[] = []
    const { dates } = mockAcross(() =>
      makeAcross({
        words: [
          {
            id: "w1",
            a: jane,
            b: makeEntity("e-jx", "Jane X", "Person", CRANE),
            same: false,
            note: "other birthday",
            decided_at: "2026-12-20T10:00:00Z",
            contradicted: false,
          },
        ],
      })
    )
    server.use(
      http.post(api("/same-as"), async ({ request }) => {
        words.push((await request.json()) as SameAsIn)
        return words.length === 1
          ? HttpResponse.json(
              { title: "Invalid", status: 422, detail: "schemata don't fit" },
              { status: 422 }
            )
          : HttpResponse.json(
              { id: "w2", ...words[1], decided_at: "2026-12-22T10:00:00Z" },
              { status: 201 }
            )
      }),
      http.delete(api("/same-as/:id"), ({ params }) => {
        withdrawn.push(String(params.id))
        return new HttpResponse(null, { status: 204 })
      })
    )
    await renderApp("/entities/e-jane")
    const user = userEvent.setup()
    const known = await section("Where it is known")
    // Only the other one: a thing is itself.
    await user.click(
      within(known).getByRole("button", { name: /^Not the same/ })
    )
    const dialog = await screen.findByRole("dialog")
    const say = within(dialog).getByRole("button", {
      name: "They are not the same",
    })
    await user.click(say)
    expect(
      await within(dialog).findByText(/schemata don't fit/)
    ).toBeInTheDocument()
    await user.click(say)
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull())
    expect(words[1]).toEqual({
      a: "e-jane",
      b: "e-janet",
      same: false,
      note: "",
    })
    const before = dates.length
    await user.click(screen.getByRole("button", { name: /^Take back/ }))
    await waitFor(() => expect(withdrawn).toEqual(["w1"]))
    await waitFor(() => expect(dates.length).toBeGreaterThan(before))
  })

  it("runs a tool and adds a note in the case chosen", async () => {
    mockAcross()
    const jobs: { caseId: string; body: JobIn }[] = []
    const written: { caseId: string; body: NoteIn }[] = []
    server.use(
      http.post(api("/cases/:id/jobs"), async ({ params, request }) => {
        jobs.push({
          caseId: String(params.id),
          body: (await request.json()) as JobIn,
        })
        return HttpResponse.json({ job_id: "j1" }, { status: 202 })
      }),
      http.get(api("/jobs/:id"), () => HttpResponse.json({ status: "queued" })),
      http.post(api("/cases/:id/notes"), async ({ params, request }) => {
        const body = (await request.json()) as NoteIn
        written.push({ caseId: String(params.id), body })
        return HttpResponse.json(
          {
            id: "n1",
            case_id: params.id,
            entity_id: body.entity_id,
            body_md: body.body_md,
            created_at: "2026-12-22T10:00:00Z",
            updated_at: "2026-12-22T10:00:00Z",
          },
          { status: 201 }
        )
      })
    )
    await renderApp("/entities/e-jane")
    const user = userEvent.setup()
    const tools = await section("Tools")
    await user.selectOptions(
      within(tools).getByLabelText("Run in"),
      CRANE.title
    )
    await user.click(
      await within(tools).findByRole("button", {
        name: "Run Domain registration on e-janet.example",
      })
    )
    await waitFor(() =>
      expect(jobs).toEqual([
        {
          caseId: CRANE.id,
          body: { adapters: ["ti_rdap"], input: { domain: "e-janet.example" } },
        },
      ])
    )
    const notes = await section("Notes")
    await user.type(within(notes).getByLabelText("New note"), "Seen at berth 7")
    await user.click(within(notes).getByRole("button", { name: "Add note" }))
    await waitFor(() =>
      expect(written).toEqual([
        {
          caseId: jane.case.id,
          body: { body_md: "Seen at berth 7", entity_id: "e-jane" },
        },
      ])
    )
  })

  it("runs no tool in an archived case", async () => {
    mockAcross()
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    await renderApp("/entities/e-jane")
    expect(
      await screen.findByText("This case is archived. Reopen it to run tools.")
    ).toBeInTheDocument()
  })

  it("offers the palette its tools, and opens another entity's page from it", async () => {
    mockAcross()
    server.use(
      http.get(api("/search"), () =>
        HttpResponse.json({
          items: [
            {
              kind: "entity",
              id: "e-omar",
              case_id: CRANE.id,
              case_title: CRANE.title,
              title: "Omar Roe",
              entity_schema: "Person",
              snippet: [],
              rank: 1,
              ts: "2026-12-20T10:00:00Z",
            },
          ],
          next_cursor: null,
        })
      )
    )
    const { router } = await renderApp("/entities/e-jane")
    const user = userEvent.setup()
    await section("Tools")
    await user.keyboard("{Control>}k{/Control}")
    const dialog = await screen.findByRole("dialog")
    const run = await within(dialog).findByRole("group", {
      name: "Run on Jane Doe",
    })
    await waitFor(() =>
      expect(within(run).getByRole("option")).not.toHaveAttribute(
        "aria-disabled",
        "true"
      )
    )
    // It is open already.
    expect(within(dialog).queryByText(/across cases$/)).toBeNull()
    await user.keyboard("omar")
    await within(dialog).findByRole("option", { name: /Omar Roe/ })
    await user.keyboard("{Enter}")
    await waitFor(() =>
      expect(router.state.location.pathname).toBe("/entities/e-omar")
    )
  })
})
