import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import type { FeatureCollection } from "geojson"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type {
  EntitySetIn,
  EntitySetOut,
  ExploreBucket,
  ExploreCountsIn,
  ExploreIn,
  ExploreItem,
  JobIn,
  PivotOut,
} from "@/api/gen/types.gen"
import { api, makeCase, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import { makeItem, makePivot, vocabulary } from "./testing"

// MapLibre needs WebGL, which jsdom doesn't have; what the page gives it to draw is what we test.
vi.mock("@/features/map/map-view", () => ({
  MapView: ({ overlay }: { overlay: FeatureCollection }) => (
    <div data-testid="map">{overlay.features.length} points</div>
  ),
}))

const CASE = makeCase().id
const jane = makeItem("e-jane", "Jane Doe", "Person", {
  values: { country: ["de"] },
  marks: ["checked"],
})
const omar = makeItem("e-omar", "Omar Roe", "Person", {
  values: { country: ["fr"], birthDate: ["1980"] },
})
const quay = makeItem("e-quay", "Quay Ltd", "Company")

const bucket = (
  value: string,
  n: number,
  test: ExploreBucket["test"],
  label: string | null = null
): ExploreBucket => ({ value, n, test, label })

/** An API that answers every search from `answer`, and keeps what it was asked. */
function mockExplore(
  answer: (body: ExploreIn) => ExploreItem[] = () => [jane, omar, quay],
  total?: number
) {
  const asked: ExploreIn[] = []
  const counted: ExploreCountsIn[] = []
  server.use(
    http.get(api("/explore/vocabulary"), () => HttpResponse.json(vocabulary)),
    http.get(api("/sets"), () => HttpResponse.json({ items: [] })),
    http.post(api("/explore"), async ({ request }) => {
      const body = (await request.json()) as ExploreIn
      asked.push(body)
      const items = answer(body)
      return HttpResponse.json({
        items,
        next_cursor: null,
        total: total ?? items.length,
      })
    }),
    http.post(api("/explore/counts"), async ({ request }) => {
      const body = (await request.json()) as ExploreCountsIn
      counted.push(body)
      const items = answer({ set: body.set })
      const of = [...new Set(items.map((i) => i.schema))]
      return HttpResponse.json({
        total: items.length,
        counts: body.by.map((by) => {
          const field = "field" in by.by ? by.by.field : null
          const buckets =
            field === "type"
              ? of.map((t) =>
                  bucket(t, items.filter((i) => i.schema === t).length, {
                    type: { is: [t], exact: true },
                  })
                )
              : field === "case"
                ? [
                    bucket(
                      CASE,
                      items.length,
                      { case: [CASE] },
                      makeCase().title
                    ),
                  ]
                : []
          return { by, buckets, values: buckets.length, with: items.length }
        }),
      })
    })
  )
  return { asked, counted }
}

const find = (body: ExploreIn) =>
  "find" in body.set ? (body.set.find.where ?? []) : []
const results = () => screen.findByRole("region", { name: "Results" })
const count = async (text: string) =>
  waitFor(async () =>
    expect(within(await results()).getAllByRole("status")[0]).toHaveTextContent(
      text
    )
  )

beforeEach(() => localStorage.clear())

describe("Explorer (GRAPH-011)", () => {
  it("narrows by a count and by a value, and Back undoes it", async () => {
    const { asked } = mockExplore((body) =>
      find(body).length > 1
        ? [jane]
        : find(body).length
          ? [jane, omar]
          : [jane, omar, quay]
    )
    const { router } = await renderApp("/explore")
    await count("3 entities")
    const user = userEvent.setup()
    await user.click(
      within(
        await screen.findByRole("complementary", { name: "Counts" })
      ).getByRole("button", { name: /^Person/ })
    )
    await count("2 entities")
    // The columns that matter for the type came with the filter.
    expect(asked.at(-1)?.columns).toEqual(["country", "birthDate"])
    await user.click(screen.getByRole("button", { name: "Germany" }))
    await count("1 entity")
    expect(find(asked.at(-1)!)).toHaveLength(2)
    expect(screen.queryByText("Omar Roe")).not.toBeInTheDocument()

    router.history.back()
    await count("2 entities")
    expect(await screen.findByText("Omar Roe")).toBeInTheDocument()
  })

  it("stays inside a case", async () => {
    const { asked, counted } = mockExplore()
    await renderApp(`/cases/${CASE}/explore`)
    await count("3 entities")
    for (const body of [...asked, ...counted])
      expect(JSON.stringify(body.set)).toContain(CASE)
    // The case is a column and a count only where there are several.
    expect(
      screen.queryByRole("columnheader", { name: "Case" })
    ).not.toBeInTheDocument()
  })

  it("sorts by a column", async () => {
    const { asked } = mockExplore()
    await renderApp("/explore")
    await count("3 entities")
    await userEvent.click(screen.getByRole("button", { name: "Name" }))
    await waitFor(() =>
      expect(asked.at(-1)?.sort?.[0].by).toEqual({ field: "caption" })
    )
    expect(
      await screen.findByRole("columnheader", { name: "Name" })
    ).toHaveAttribute("aria-sort", "ascending")
  })

  it("names a relationship by what it joins", async () => {
    const owns = makeItem("e-own", "", "Ownership")
    const end = (item: ExploreItem) => ({
      total: 1,
      values: [
        {
          value: item.id,
          cut: false,
          entity: { id: item.id, caption: item.caption, schema: item.schema },
          sources: ["operator"],
          evidence: [],
        },
      ],
    })
    owns.values = { owner: end(jane), asset: end(quay) }
    const { asked } = mockExplore(() => [owns])
    await renderApp("/explore?of=links")
    expect(
      await screen.findByRole("button", { name: "Jane Doe → Quay Ltd" })
    ).toBeInTheDocument()
    expect(asked.at(-1)?.columns).toEqual(
      expect.arrayContaining(["owner", "asset"])
    )
    await count("1 relationship")
  })

  it("follows links from the rows chosen", async () => {
    const { asked } = mockExplore()
    await renderApp("/explore")
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("checkbox", { name: "Choose Jane Doe" })
    )
    await count("1 of 3 chosen")
    await user.click(screen.getByRole("button", { name: "Follow links" }))
    await user.click(
      await screen.findByRole("button", { name: "Show what is linked" })
    )
    await waitFor(() =>
      expect(asked.map(find)).toContainEqual([
        { linked: { to: { ids: ["e-jane"] } } },
      ])
    )
    // The choice belonged to the search before.
    await count("3 entities")
  })

  it("saves what it shows as a set", async () => {
    mockExplore()
    let saved: EntitySetIn | undefined
    server.use(
      http.post(api("/sets"), async ({ request }) => {
        saved = (await request.json()) as EntitySetIn
        return HttpResponse.json(
          {
            id: "s1",
            name: saved.name,
            note: "",
            kind: "query",
            case_id: null,
            set: saved.set ?? null,
            columns: [],
            sort: [],
            size: null,
            starts_from: null,
            created_at: "2026-12-22T10:00:00Z",
            updated_at: "2026-12-22T10:00:00Z",
          } satisfies EntitySetOut,
          { status: 201 }
        )
      })
    )
    const where = [{ type: { is: ["Person"] } }]
    await renderApp(
      `/explore?where=${encodeURIComponent(JSON.stringify(where))}`
    )
    await count("3 entities")
    const user = userEvent.setup()
    await user.click(screen.getByRole("button", { name: "Save set" }))
    await user.click(await screen.findByRole("menuitem", { name: /new set/ }))
    const dialog = await screen.findByRole("dialog")
    await user.type(within(dialog).getByLabelText("Name"), "People")
    await user.click(within(dialog).getByRole("button", { name: "Save set" }))
    await waitFor(() => expect(saved?.name).toBe("People"))
    expect(saved?.set).toEqual({ find: { where } })
  })

  it("opens the rows chosen in the graph", async () => {
    mockExplore()
    const { router } = await renderApp(`/cases/${CASE}/explore`)
    const user = userEvent.setup()
    await user.click(
      await screen.findByRole("checkbox", { name: "Choose Jane Doe" })
    )
    await user.click(screen.getByRole("button", { name: "Open in graph" }))
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/cases/${CASE}/graph`)
    )
    expect(router.state.location.search).toEqual({ ids: ["e-jane"] })
  })

  it("draws what has coordinates and says how many haven't", async () => {
    const dock = makeItem("e-dock", "Dock", "Address", {
      values: { latitude: ["59.4"], longitude: ["24.7"] },
    })
    mockExplore((body) =>
      JSON.stringify(body.set).includes("latitude")
        ? [dock]
        : [jane, quay, dock]
    )
    server.use(
      http.get(api("/map/config"), () =>
        HttpResponse.json({ basemap: null, imagery: [], attribution: "" })
      )
    )
    await renderApp("/explore?view=map")
    expect(await screen.findByTestId("map")).toHaveTextContent("1 points")
    expect(
      screen.getByText("1 on the map. 2 entities of 3 without coordinates.")
    ).toBeInTheDocument()
  })

  it("says why a search can't run", async () => {
    mockExplore()
    server.use(
      http.post(api("/explore"), () =>
        HttpResponse.json(
          {
            title: "Unprocessable Entity",
            status: 422,
            detail: "request does not match the schema",
            errors: [
              { loc: ["body"], msg: "no property agee; did you mean age" },
            ],
          },
          {
            status: 422,
            headers: { "content-type": "application/problem+json" },
          }
        )
      )
    )
    await renderApp("/explore")
    expect(
      await screen.findByText(
        "This search can't run: no property agee; did you mean age."
      )
    ).toBeInTheDocument()
  })
})

describe("a tool on a whole set (GRAPH-011, GRAPH-007)", () => {
  function mockRuns(pivotsOf: (id: string) => PivotOut[], failAt?: number) {
    const jobs: JobIn[] = []
    let calls = 0
    server.use(
      http.get(api("/entities/:id/pivots"), ({ params }) =>
        HttpResponse.json(pivotsOf(String(params.id)))
      ),
      http.post(api("/cases/:id/jobs"), async ({ request }) => {
        calls += 1
        if (calls === failAt)
          return HttpResponse.json(
            { title: "Conflict", status: 409, detail: "adapter is off" },
            {
              status: 409,
              headers: { "content-type": "application/problem+json" },
            }
          )
        jobs.push((await request.json()) as JobIn)
        return HttpResponse.json({ job_id: `j${calls}` }, { status: 202 })
      })
    )
    return jobs
  }
  const domains = Array.from({ length: 60 }, (_, n) =>
    makeItem(`d${n}`, `${n}.example`, "Domain")
  )

  it("shows the number of runs before any starts, and carries on after a failure", async () => {
    mockExplore(() => domains)
    const jobs = mockRuns((id) => [makePivot(id)], 2)
    await renderApp("/explore")
    await count("60 entities")
    const user = userEvent.setup()
    await user.click(screen.getByRole("button", { name: "Run a tool" }))
    const dialog = await screen.findByRole("dialog")
    await user.click(
      await within(dialog).findByRole("radio", { name: /Domain registration/ })
    )
    expect(
      within(dialog).getByText("Starts 60 runs in 2 jobs, for 60 entities.")
    ).toBeInTheDocument()
    expect(jobs).toHaveLength(0)

    await user.click(
      within(dialog).getByRole("button", { name: "Start 60 runs" })
    )
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "adapter is off. 1 job with 10 runs did not start."
    )
    await user.click(
      within(dialog).getByRole("button", { name: "Start the other 10 runs" })
    )
    await within(dialog).findByRole("button", { name: "Done" })
    // What had started did not start again.
    expect(jobs.map((j) => j.each?.length)).toEqual([50, 10])
  })

  it("refuses a set that is too large", async () => {
    mockExplore(() => domains, 1001)
    await renderApp("/explore")
    await count("1,001 entities")
    await userEvent.click(screen.getByRole("button", { name: "Run a tool" }))
    expect(
      await screen.findByText(/at most 1,000 entities at once/)
    ).toBeInTheDocument()
  })
})
