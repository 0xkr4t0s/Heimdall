import { screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { beforeEach, describe, expect, it, vi } from "vitest"

import type { MapViewProps } from "@/features/map/map-view"
import { FakeEventSource } from "@/test/event-source"
import { api, makeCase, makeEvidence, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  makeAnswer,
  makeHit,
  makeNews,
  makeSource,
  NEWS_SHA,
  QUESTION,
} from "./testing"

vi.mock("@/features/map/map-view", () => ({
  MapView: ({ overlay, onMapClick }: MapViewProps) => (
    <div data-testid="map">
      {JSON.stringify(
        overlay?.features.flatMap((f) => f.properties?.key ?? [])
      )}
      <button
        type="button"
        onClick={() =>
          onMapClick?.({
            lng: 30.75,
            lat: 46.5,
            features: [{ key: "aircraft:508035" }],
          })
        }
      >
        click the aircraft
      </button>
    </div>
  ),
}))

const CASE = makeCase().id
const JOB = "01K6JOB0000000000000000001"
const at = `/cases/${CASE}/map/nearby?at=${encodeURIComponent("46.49, 30.76")}&km=8`
const URL_ASKED = `${at}&from=2026-12-21T06:00:00.000Z&to=2026-12-21T12:00:00.000Z`

type Created = { schema: string; properties: Record<string, string[]> }

/** A small graph that finds again what was created in it. */
function graph(created: Created[] = []) {
  const find = (of: string, prop: string, is: string[]) =>
    created.flatMap((e, i) => {
      const value = e.properties[prop]?.[0]
      if (!value || !is.includes(value)) return []
      if ((e.schema === "HdAppearsIn") !== (of === "links")) return []
      const cell = (v: string, id?: string) => ({
        total: 1,
        values: [
          {
            value: v,
            cut: false,
            entity: id ? { id, caption: "", schema: "HdAirplane" } : null,
            evidence: [],
            sources: ["operator"],
          },
        ],
      })
      const subject = e.properties.subject?.[0]
      return [
        {
          id: `E${i + 1}`,
          values: {
            [prop]: cell(value),
            ...(subject ? { subject: cell(subject, subject) } : {}),
          },
        },
      ]
    })
  server.use(
    http.post(api("/explore"), async ({ request }) => {
      const body = (await request.json()) as {
        set: {
          find: {
            of: string
            where: [unknown, { value: { props: string[]; is: string[] } }]
          }
        }
      }
      const { of, where } = body.set.find
      const items = find(of, where[1].value.props[0], where[1].value.is)
      return HttpResponse.json({
        items,
        total: items.length,
        next_cursor: null,
      })
    }),
    http.post(api("/cases/:id/entities"), async ({ request }) => {
      created.push((await request.json()) as Created)
      return HttpResponse.json({ id: `E${created.length}` }, { status: 201 })
    })
  )
  return created
}

const holds = (answer: Parameters<typeof makeAnswer>[0]) =>
  server.use(
    http.post(api("/nearby"), () => HttpResponse.json(makeAnswer(answer)))
  )

const list = () => screen.findByRole("list", { name: "Results by time" })
const open = async (name: RegExp) => {
  await userEvent.click(
    within(await list()).getByRole("button", { name, expanded: false })
  )
  return within(await list())
    .getAllByRole("listitem")
    .find((li) => within(li).queryByRole("button", { expanded: true }))!
}

beforeEach(() => {
  server.use(
    http.get(api("/map/config"), () =>
      HttpResponse.json({ basemap: null, imagery: [] })
    )
  )
})

describe("What else was here (GEO-030)", () => {
  it("asks what the address says and lists the answer by time, on the map too", async () => {
    graph()
    const asked: unknown[] = []
    server.use(
      http.post(api("/nearby"), async ({ request }) => {
        asked.push(await request.json())
        return HttpResponse.json(
          makeAnswer({
            hits: [makeHit(), makeNews()],
            sources: [
              makeSource("aircraft", "found", { title: "Aircraft", hits: 1 }),
              makeSource("ships", "failed", {
                title: "Ships",
                message: "it could not be read",
              }),
              makeSource("media", "empty", { title: "Images" }),
            ],
          })
        )
      })
    )
    await renderApp(URL_ASKED)
    const rows = within(await list()).getAllByRole("listitem")
    expect(rows.map((r) => r.textContent)).toEqual([
      expect.stringContaining("Reported on 21 Dec 2026Military force"),
      expect.stringContaining("UR-UZC"),
    ])
    expect(rows[0]).toHaveTextContent("Perhaps elsewhere")
    expect(asked).toEqual([
      {
        point: { lat: 46.49, lon: 30.76 },
        radius_m: 8000,
        from: "2026-12-21T06:00:00.000Z",
        to: "2026-12-21T12:00:00.000Z",
      },
    ])
    expect(screen.getByTestId("map")).toHaveTextContent("aircraft:508035")
    const sources = screen.getByRole("list", { name: "Already in Heimdall" })
    expect(sources).toHaveTextContent("ShipsFailed. It could not be read.")
    expect(sources).toHaveTextContent("ImagesNothing found.")

    // Clicked on the map, it opens in the list.
    await userEvent.click(screen.getByText("click the aircraft"))
    expect(
      within(await list()).getByRole("button", { name: /UR-UZC/ })
    ).toHaveAttribute("aria-expanded", "true")

    // A kind switched off leaves both, and the page says so.
    await userEvent.click(screen.getByRole("button", { name: /Aircraft 1/ }))
    expect(screen.getByTestId("map")).not.toHaveTextContent("aircraft:508035")
    expect(
      screen.getByText("1 of 2 results are switched off.")
    ).toBeInTheDocument()
  })

  it("asks nothing before it knows when, and says so", async () => {
    await renderApp(at)
    expect(
      await screen.findByText(/The time of this place isn't known/)
    ).toBeInTheDocument()
    await userEvent.click(screen.getByRole("button", { name: "Search" }))
    expect(screen.getByRole("alert")).toHaveTextContent("Fill in both times.")
  })

  it("doesn't call a failed answer empty", async () => {
    server.use(
      http.post(api("/nearby"), () =>
        HttpResponse.json({ detail: "the database is away" }, { status: 503 })
      )
    )
    await renderApp(URL_ASKED)
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Couldn't read what Heimdall holds: the database is away."
    )
    expect(screen.queryByText(/Nothing/)).not.toBeInTheDocument()
  })

  it("asks the outside sources as a job and follows it to its end", async () => {
    graph()
    let held = 0
    let status = "running"
    const answer = () =>
      makeAnswer({
        job: { id: JOB, case_id: CASE, status: status as "running" },
        hits: status === "running" ? [] : [makeNews()],
        sources: [
          status === "running"
            ? makeSource("geo_gdelt", "running", { title: "News" })
            : makeSource("geo_gdelt", "found", { title: "News", hits: 1 }),
          makeSource("geo_firms", "not_asked", {
            title: "Fires",
            message: "missing key",
          }),
        ],
      })
    server.use(
      http.post(api("/nearby"), () => {
        held += 1
        return HttpResponse.json(
          makeAnswer({ sources: [makeSource("aircraft", "empty")] })
        )
      }),
      http.post(api("/cases/:id/nearby"), () =>
        HttpResponse.json(answer(), { status: 202 })
      ),
      http.get(api("/nearby/:job"), () => HttpResponse.json(answer()))
    )
    const { router } = await renderApp(URL_ASKED)
    expect(await screen.findByText(/^Nothing was found/)).toBeInTheDocument()
    await userEvent.click(
      screen.getByRole("button", { name: "Ask outside sources" })
    )
    const outside = await screen.findByRole("list", { name: "Outside sources" })
    expect(outside).toHaveTextContent("NewsBeing asked.")
    expect(outside).toHaveTextContent("FiresNot asked. Missing key.")
    expect(screen.getByText(/^Nothing so far/)).toBeInTheDocument()
    expect(router.state.location.search).toMatchObject({ job: JOB })

    status = "succeeded"
    const before = held
    await waitFor(() => expect(FakeEventSource.instances).not.toHaveLength(0))
    FakeEventSource.latest().emit({
      id: 1,
      job_id: JOB,
      run_id: null,
      adapter: null,
      type: "job_status",
      ts: "2026-12-22T09:00:00Z",
      payload: { status: "succeeded" },
    })
    expect(await list()).toHaveTextContent("Military force, Odesa")
    await waitFor(() => expect(held).toBe(before + 1))
  })

  it("leaves out a job that asked about something else", async () => {
    holds({ sources: [makeSource("aircraft", "empty")] })
    server.use(
      http.get(api("/nearby/:job"), () =>
        HttpResponse.json(
          makeAnswer({
            question: { ...QUESTION, radius_m: 100 },
            hits: [makeNews()],
          })
        )
      )
    )
    await renderApp(`${URL_ASKED}&job=${JOB}`)
    expect(
      await screen.findByText(/asked about another place or time/)
    ).toBeInTheDocument()
    expect(screen.queryByText("Military force, Odesa")).not.toBeInTheDocument()
  })
})

describe("adding a hit to the case (GEO-030)", () => {
  it("saves stored positions as evidence and says where the aircraft appears", async () => {
    const created = graph()
    const uploads: string[] = []
    holds({
      hits: [makeHit()],
      sources: [
        makeSource("aircraft", "found", { title: "Aircraft", hits: 1 }),
      ],
    })
    server.use(
      http.get(api("/geo/tracks"), ({ request }) => {
        const url = new URL(request.url)
        return HttpResponse.json({
          id: url.searchParams.get("id"),
          points: [1],
        })
      }),
      http.post(api("/cases/:id/evidence"), async ({ request }) => {
        // jsdom multipart bodies do not round-trip through formData(); keep the raw part.
        uploads.push(await request.text())
        return HttpResponse.json(
          makeEvidence({
            sha256: "cd".repeat(32),
            original_name: "track.json",
          }),
          { status: 201 }
        )
      })
    )
    await renderApp(URL_ASKED)
    const row = await open(/UR-UZC/)
    await userEvent.click(
      within(row).getByRole("button", { name: "Add to the case" })
    )
    expect(await within(row).findByText("In this case")).toBeInTheDocument()
    expect(uploads).toHaveLength(1)
    expect(created.map((e) => e.schema)).toEqual([
      "Document",
      "HdAirplane",
      "HdAppearsIn",
    ])
    expect(created[0].properties.contentHash).toEqual(["cd".repeat(32)])
    expect(created[2].properties).toMatchObject({
      subject: ["E2"],
      document: ["E1"],
      startDate: ["2026-12-21T10:03:00"],
      endDate: ["2026-12-21T10:09:00"],
    })
    expect(within(row).getByRole("link", { name: "Graph" })).toHaveAttribute(
      "href",
      expect.stringContaining("root=E2")
    )
  })

  it("cites the evidence a job saved, and does a failed add again without doubles", async () => {
    const created = graph()
    holds({
      hits: [makeNews()],
      sources: [makeSource("geo_gdelt", "found", { title: "News", hits: 1 })],
    })
    let broken = true
    server.use(
      http.get(api("/evidence/:sha"), () =>
        HttpResponse.json(
          makeEvidence({ sha256: NEWS_SHA, original_name: "events.csv" })
        )
      ),
      http.post(api("/cases/:id/entities"), async ({ request }) => {
        const body = (await request.clone().json()) as Created
        if (broken && body.schema === "HdConflictEvent")
          return HttpResponse.json({ detail: "too busy" }, { status: 503 })
        created.push(body)
        return HttpResponse.json({ id: `E${created.length}` }, { status: 201 })
      })
    )
    await renderApp(URL_ASKED)
    const row = await open(/Military force/)
    expect(within(row).getByRole("link", { name: "Evidence" })).toHaveAttribute(
      "href",
      expect.stringContaining(NEWS_SHA)
    )
    const add = within(row).getByRole("button", { name: "Add to the case" })
    await userEvent.click(add)
    expect(await within(row).findByRole("alert")).toHaveTextContent("too busy.")
    broken = false
    await userEvent.click(add)
    expect(await within(row).findByText("In this case")).toBeInTheDocument()
    expect(created.map((e) => e.schema)).toEqual([
      "Document",
      "HdConflictEvent",
    ])
    expect(created[1].properties).toMatchObject({
      source: ["gdelt"],
      sourceEventId: ["77"],
      startDate: ["2026-12-21"],
      proof: ["E1"],
    })
  })

  it("adds a satellite picture as a file, not as an event, whatever was asked", async () => {
    const created = graph()
    const url = "https://stac.example/items/S2A"
    holds({
      hits: [
        makeHit({
          id: "scene:S2A",
          kind: "satellite_scene",
          source: "geo_cdse",
          title: "Sentinel-2 image",
          position_basis: "covers",
          position_error_m: null,
          details: { id: "S2A", url },
        }),
      ],
    })
    server.use(
      http.post(api("/cases/:id/evidence"), () =>
        HttpResponse.json(makeEvidence(), { status: 201 })
      )
    )
    await renderApp(URL_ASKED)
    const row = await open(/Sentinel-2/)
    await userEvent.click(
      within(row).getByRole("button", { name: "Add to the case" })
    )
    expect(await within(row).findByText("In this case")).toBeInTheDocument()
    expect(created).toEqual([
      {
        schema: "Document",
        properties: expect.objectContaining({
          title: ["Sentinel-2 image"],
          sourceUrl: [url],
        }),
      },
    ])
  })

  it("copies another case's evidence, and stops when the copy isn't the same file", async () => {
    const created = graph()
    const sha = "ef".repeat(32)
    holds({
      hits: [
        makeHit({
          id: "media:9",
          kind: "media",
          source: "media",
          title: "pier.jpg",
          position_basis: "confirmed",
          case: { id: "OTHER", title: "Port strikes" },
          evidence_sha256: sha,
          details: { media_kind: "image", mime: "image/jpeg" },
        }),
      ],
    })
    let copied = "00".repeat(32)
    server.use(
      http.get(api("/evidence/:sha"), ({ request }) => {
        expect(new URL(request.url).searchParams.get("case_id")).toBe("OTHER")
        return HttpResponse.json(
          makeEvidence({ sha256: sha, original_name: "pier.jpg" })
        )
      }),
      http.get(api("/evidence/:sha/content"), () => HttpResponse.text("jpeg")),
      http.post(api("/cases/:id/evidence"), () =>
        HttpResponse.json(makeEvidence({ sha256: copied }), { status: 201 })
      )
    )
    await renderApp(URL_ASKED)
    const row = await open(/pier\.jpg/)
    const add = within(row).getByRole("button", { name: "Add to the case" })
    await userEvent.click(add)
    expect(await within(row).findByRole("alert")).toHaveTextContent(
      "isn't the same file"
    )
    expect(created).toEqual([])
    copied = sha
    await userEvent.click(add)
    expect(await within(row).findByText("In this case")).toBeInTheDocument()
    expect(created).toEqual([
      {
        schema: "Image",
        properties: expect.objectContaining({
          contentHash: [sha],
          summary: [expect.stringContaining("Port strikes")],
        }),
      },
    ])
  })

  it("knows what the case has, and offers nothing in an archived one", async () => {
    graph([
      {
        schema: "HdAppearsIn",
        properties: {
          recordId: ["nearby:aircraft:508035@2026-12-21T10:03:00Z"],
          subject: ["PLANE"],
        },
      },
    ])
    server.use(
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ status: "archived" }))
      )
    )
    holds({ hits: [makeHit(), makeNews({ evidence_sha256: null })] })
    await renderApp(URL_ASKED)
    const known = await open(/UR-UZC/)
    expect(
      await within(known).findByRole("link", { name: "Graph" })
    ).toHaveAttribute("href", expect.stringContaining("root=PLANE"))
    const row = await open(/Military force/)
    expect(
      within(row).queryByRole("button", { name: "Add to the case" })
    ).not.toBeInTheDocument()
    expect(screen.getByText(/The case is archived/)).toBeInTheDocument()
    expect(
      screen.queryByRole("button", { name: /Ask outside/ })
    ).not.toBeInTheDocument()
  })
})
