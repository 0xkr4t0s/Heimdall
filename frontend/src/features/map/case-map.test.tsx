import { screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type { EntityDetail, MapConfig, ResultOut } from "@/api/gen/types.gen"
import { api, makeCase, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  boundsOfPoints,
  caseOverlay,
  confirmedLocation,
  conflictPlaces,
  evidenceGps,
  metadataJobIds,
} from "./case-map"
import type { MapViewProps } from "./map-view"

// MapLibre needs WebGL, which jsdom doesn't have; the stand-in lists what the tab puts on the map.
vi.mock("./map-view", () => ({
  MapView: ({ overlay, onMapClick }: MapViewProps) => (
    <div data-testid="map">
      <output data-testid="overlay">
        {JSON.stringify(overlay?.features.map((f) => f.properties))}
      </output>
      <button
        type="button"
        onClick={() =>
          onMapClick?.({ lng: 0, lat: 0, features: [{ key: `gps:${SHA}` }] })
        }
      >
        click gps point
      </button>
    </div>
  ),
}))

const CASE = makeCase().id
const SHA = "ab".repeat(32)
const mapConfig: MapConfig = { basemap: null, imagery: [], attribution: "" }

function geolocation(over: Partial<EntityDetail> = {}): EntityDetail {
  return {
    id: "geo-1",
    case_id: CASE,
    schema: "HdGeolocation",
    caption: "Harbour gate",
    fingerprint: null,
    merged_into: null,
    created_at: "2026-12-18T10:00:00Z",
    updated_at: "2026-12-18T10:00:00Z",
    properties: {
      name: ["Harbour gate"],
      latitude: ["48.8584"],
      longitude: ["2.2945"],
      accuracyM: ["250"],
      method: ["manual"],
      investigation: ["01K6NV00000000000000000001"],
      subject: ["media-1"],
    },
    statements: [],
    ...over,
  }
}

function metadata(over: Record<string, unknown> = {}): ResultOut {
  return {
    id: "R1",
    run_id: "RUN1",
    kind: "MediaMetadata",
    created_at: "2026-12-18T10:00:00Z",
    payload: {
      media_sha256: SHA,
      gps: {
        latitude: 51.5007,
        longitude: -0.1246,
        altitude_m: null,
        source: "Composite:GPSLatitude",
      },
      ...over,
    },
  }
}

function report(id: string, over: Record<string, unknown> = {}): ResultOut {
  return {
    id: `R${id}`,
    run_id: "RUN2",
    kind: "ConflictEvent",
    created_at: "2026-12-22T10:00:00Z",
    payload: {
      event_id: id,
      date: "2026-12-20",
      event_type: "Military force",
      actors: ["RUSSIA", "UKRAINE"],
      lat: 48.723,
      lon: 37.5563,
      place: "Kramatorsk, Ukraine",
      precision: "place",
      url: `https://www.news.test/${id}`,
      mentions: 4,
      ...over,
    },
  }
}
const nikopol = { lat: 47.5712, lon: 34.3964, place: "Nikopol, Ukraine" }

const conflictJob = makeJob({
  id: "JOBGDELT",
  status: "succeeded",
  runs: [{ ...makeJob().runs[0], adapter: "geo_gdelt", status: "succeeded" }],
})

const metadataJob = makeJob({
  id: "JOBMETA",
  status: "succeeded",
  runs: [
    { ...makeJob().runs[0], adapter: "media_metadata", status: "succeeded" },
  ],
})

describe("case map helpers (GEO-003)", () => {
  it("reads a confirmed location from its HdGeolocation entity", () => {
    expect(confirmedLocation(geolocation())).toEqual({
      entityId: "geo-1",
      name: "Harbour gate",
      latitude: 48.8584,
      longitude: 2.2945,
      accuracyM: 250,
      method: "manual",
      investigationId: "01K6NV00000000000000000001",
    })
  })

  it("leaves out entities that aren't a usable geolocation", () => {
    expect(confirmedLocation(geolocation({ schema: "Person" }))).toBeNull()
    expect(confirmedLocation(geolocation({ merged_into: "geo-2" }))).toBeNull()
    expect(
      confirmedLocation(
        geolocation({ properties: { latitude: ["95"], longitude: ["2"] } })
      )
    ).toBeNull()
    expect(
      confirmedLocation(geolocation({ properties: { latitude: ["48.8"] } }))
    ).toBeNull()
  })

  it("takes GPS from metadata results, once per file, skipping files without it", () => {
    const gps = evidenceGps([
      metadata(),
      metadata({ gps: { latitude: 1, longitude: 1, source: "older" } }),
      metadata({ media_sha256: "cd".repeat(32), gps: null }),
      { ...metadata(), kind: "Crop" },
    ])
    expect(gps).toEqual([
      {
        sha256: SHA,
        latitude: 51.5007,
        longitude: -0.1246,
        source: "Composite:GPSLatitude",
      },
    ])
  })

  it("asks only finished metadata jobs for results", () => {
    expect(
      metadataJobIds([
        metadataJob,
        makeJob({ id: "ECHO" }),
        makeJob({
          id: "FAILED",
          runs: [
            {
              ...makeJob().runs[0],
              adapter: "media_metadata",
              status: "failed",
            },
          ],
        }),
      ])
    ).toEqual(["JOBMETA"])
  })

  it("gathers conflict reports by place, each once, most reports first (GEO-006)", () => {
    const places = conflictPlaces([
      report("1", nikopol),
      report("2", { date: "2026-12-18" }),
      report("3"),
      report("3"),
      report("4", { mentions: 9 }),
      report("5", { lat: 95 }),
      metadata(),
    ])
    expect(
      places.map((p) => [p.name, p.reports.map((r) => r.event_id)])
    ).toEqual([
      ["Kramatorsk, Ukraine", ["4", "3", "2"]],
      ["Nikopol, Ukraine", ["1"]],
    ])
    const overlay = caseOverlay([], [], places, "conflict:47.5712,34.3964", {
      confirmed: "green",
      gps: "blue",
      conflict: "teal",
      ring: "white",
    })
    expect(overlay.features.map((f) => f.properties)).toEqual([
      {
        key: "conflict:48.723,37.5563",
        color: "teal",
        radius: 7,
        strokeColor: "white",
        strokeWidth: 1,
      },
      {
        key: "conflict:47.5712,34.3964",
        color: "teal",
        radius: 4,
        strokeColor: "white",
        strokeWidth: 3,
      },
    ])
  })

  it("draws confirmed locations above GPS points, enlarging the selected one", () => {
    const [location] = [confirmedLocation(geolocation())!]
    const [gps] = evidenceGps([metadata()])
    const overlay = caseOverlay([location], [gps], [], "loc:geo-1", {
      confirmed: "green",
      gps: "blue",
      conflict: "teal",
      ring: "white",
    })
    expect(overlay.features.map((f) => f.properties)).toEqual([
      { key: `gps:${SHA}`, color: "blue", radius: 5 },
      {
        key: "loc:geo-1",
        color: "green",
        mark: "checked",
        selected: true,
      },
    ])
    expect(boundsOfPoints([location, gps])).toEqual([
      -0.1246, 48.8584, 2.2945, 51.5007,
    ])
    expect(boundsOfPoints([])).toBeNull()
  })
})

describe("Case Map tab (GEO-003 part)", () => {
  function serve({
    entities = [] as EntityDetail[],
    results = [] as ResultOut[],
    conflicts = [] as ResultOut[],
    investigations = [] as unknown[],
  }) {
    server.use(
      http.get(api("/map/config"), () => HttpResponse.json(mapConfig)),
      http.get(api("/cases/:id/entities"), ({ request }) => {
        expect(new URL(request.url).searchParams.getAll("schema")).toEqual([
          "HdGeolocation",
        ])
        return HttpResponse.json({ items: entities, next_cursor: null })
      }),
      http.get(api("/entities/:id"), ({ params }) =>
        HttpResponse.json(entities.find((e) => e.id === params.id))
      ),
      http.get(api("/cases/:id/jobs"), () =>
        HttpResponse.json({
          items: [
            ...(results.length ? [metadataJob] : []),
            ...(conflicts.length ? [conflictJob] : []),
          ],
          next_cursor: null,
        })
      ),
      http.get(api("/jobs/:id/results"), ({ params }) =>
        HttpResponse.json(params.id === conflictJob.id ? conflicts : results)
      ),
      http.get(api("/cases/:id/geoint/investigations"), () =>
        HttpResponse.json({ items: investigations })
      )
    )
  }

  it("invites the first geolocation when there is nothing to map", async () => {
    serve({})
    await renderApp(`/cases/${CASE}/map`)
    expect(await screen.findByText("Nothing to map yet")).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Go to Evidence" })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence`)
    expect(screen.queryByTestId("map")).not.toBeInTheDocument()
  })

  it("shows confirmed geolocations and evidence GPS, on the map and in words", async () => {
    serve({
      entities: [geolocation()],
      results: [metadata()],
      investigations: [
        {
          id: "01K6NV00000000000000000001",
          title: "street.png",
          status: "confirmed",
          subject_sha256: SHA,
        },
        {
          id: "01K6NV00000000000000000002",
          title: "quay.png",
          status: "waiting",
          subject_sha256: SHA,
          agent: { wait: { reason: "done", since: "2026-12-18T10:00:00Z" } },
        },
      ],
    })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    const panel = await screen.findByRole("complementary", {
      name: "On this map",
    })
    const confirmed = within(panel).getByRole("region", {
      name: "Confirmed locations",
    })
    expect(
      await within(confirmed).findByText("Harbour gate")
    ).toBeInTheDocument()
    expect(
      within(confirmed).getByText("48.85840, 2.29450, good to 250 m")
    ).toBeInTheDocument()
    expect(
      within(confirmed).getByRole("link", { name: "Investigation" })
    ).toHaveAttribute(
      "href",
      `/cases/${CASE}/geolocate/01K6NV00000000000000000001`
    )
    expect(
      within(confirmed).getByRole("link", { name: "Graph" })
    ).toHaveAttribute("href", `/cases/${CASE}/graph?root=geo-1`)

    const gps = within(panel).getByRole("region", {
      name: "GPS in file metadata",
    })
    expect(within(gps).getByText("51.50070, -0.12460")).toBeInTheDocument()
    expect(
      within(gps).getByText(/not a confirmed location/)
    ).toBeInTheDocument()
    expect(within(gps).getByRole("link", { name: "Evidence" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/evidence?sha=${SHA}`
    )
    expect(
      within(panel).getByRole("link", { name: "street.png" })
    ).toBeInTheDocument()
    expect(within(panel).getByText("Ready to check")).toBeInTheDocument()

    const keys = () =>
      (
        JSON.parse(screen.getByTestId("overlay").textContent ?? "[]") as {
          key: string
          strokeWidth?: number
          selected?: boolean
        }[]
      ).map((p) => [p.key, p.selected ?? Boolean(p.strokeWidth)])
    expect(keys()).toEqual([
      [`gps:${SHA}`, false],
      ["loc:geo-1", false],
    ])
    // A click on a point selects its entry in the list, and the other way round.
    await user.click(screen.getByRole("button", { name: "click gps point" }))
    expect(
      within(gps).getByRole("button", { pressed: true })
    ).toHaveTextContent("51.50070, -0.12460")
    await user.click(
      within(confirmed).getByRole("button", { name: /Harbour gate/ })
    )
    expect(keys()).toEqual([
      [`gps:${SHA}`, false],
      ["loc:geo-1", true],
    ])
  })

  it("shows conflict reports by place with their articles, and hides them on request (GEO-006)", async () => {
    serve({ conflicts: [report("1", nikopol), report("2"), report("3")] })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    const section = await screen.findByRole("region", {
      name: "Conflict events in the news",
    })
    expect(within(section).getByText(/nobody checked/)).toBeInTheDocument()
    expect(within(section).queryByRole("link")).not.toBeInTheDocument()
    await user.click(
      within(section).getByRole("button", { name: /Kramatorsk.*2 reports/ })
    )
    const links = within(section).getAllByRole("link", { name: "news.test" })
    expect(links.map((l) => l.getAttribute("href"))).toEqual([
      "https://www.news.test/2",
      "https://www.news.test/3",
    ])

    const dots = () =>
      (
        JSON.parse(
          screen.getByTestId("overlay").textContent ?? "[]"
        ) as unknown[]
      ).length
    expect(dots()).toBe(2)
    await user.click(
      within(section).getByRole("switch", {
        name: "Show conflict events on the map",
      })
    )
    expect(dots()).toBe(0)
    expect(within(section).getByText("Nikopol, Ukraine")).toBeInTheDocument()
  })
})
