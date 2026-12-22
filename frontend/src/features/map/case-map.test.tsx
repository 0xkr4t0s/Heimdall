import { fireEvent, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { http, HttpResponse } from "msw"
import { describe, expect, it, vi } from "vitest"

import type {
  AreaAlertOut,
  EntityDetail,
  MapConfig,
  MediaTimeline,
  MonitorOut,
  ResultOut,
  TimelineOut,
} from "@/api/gen/types.gen"
import { makeEstimate, makeMedia } from "@/features/timeline/testing"
import { api, demoAdapter, makeCase, makeJob, server } from "@/test/msw"
import { renderApp } from "@/test/render-app"
import {
  boundsOfPoints,
  caseOverlay,
  confirmedLocation,
  conflictPlaces,
  evidenceGps,
  graphPlace,
  metadataJobIds,
} from "./case-map"
import type { MapViewProps } from "./map-view"
import { squareAround } from "./site-watch"
import {
  makeArea,
  makeCollector,
  makePoint,
  makePosition,
  makeShipWatch,
  makeVesselPoint,
  makeVesselPosition,
  makeWatch,
  trackingHandlers,
  type Tracking,
} from "./testing"

// MapLibre needs WebGL, which jsdom doesn't have; the stand-in lists what the tab puts on the map.
vi.mock("./map-view", () => ({
  MapView: ({ overlay, onMapClick, onViewChange }: MapViewProps) => (
    <div data-testid="map">
      <button type="button" onClick={() => onViewChange?.([-10, 50, 0, 60])}>
        move the map
      </button>
      {[54, 52, 50].map((lat) => (
        <button
          key={lat}
          type="button"
          onClick={() => onMapClick?.({ lng: -lat / 10, lat, features: [] })}
        >
          click at {lat}
        </button>
      ))}
      <button
        type="button"
        onClick={() =>
          onMapClick?.({
            lng: 0,
            lat: 0,
            features: [{ key: "aircraft:abc123" }],
          })
        }
      >
        click other aircraft
      </button>
      <button
        type="button"
        onClick={() =>
          onMapClick?.({
            lng: 0,
            lat: 0,
            features: [{ key: "vessel:211000001" }],
          })
        }
      >
        click other ship
      </button>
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

const address = (over: Partial<EntityDetail> = {}) =>
  geolocation({
    id: "addr-1",
    schema: "Address",
    caption: "1 Quay Street",
    properties: { latitude: ["52.1"], longitude: ["4.3"] },
    ...over,
  })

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
    const overlay = caseOverlay(
      [],
      [],
      places,
      [],
      "conflict:47.5712,34.3964",
      {
        confirmed: "green",
        place: "grey",
        gps: "blue",
        conflict: "teal",
        ring: "white",
      }
    )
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
    const office = graphPlace(address())!
    const overlay = caseOverlay([location], [gps], [], [office], "loc:geo-1", {
      confirmed: "green",
      place: "grey",
      gps: "blue",
      conflict: "teal",
      ring: "white",
    })
    expect(overlay.features.map((f) => f.properties)).toEqual([
      {
        key: "place:addr-1",
        color: "grey",
        radius: 5,
        strokeColor: "white",
        strokeWidth: 1,
      },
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

describe("watched places (GEO-031)", () => {
  it("draws a square on the ground, wider in degrees further north", () => {
    expect(squareAround([10, 0], 10)).toEqual([
      9.95508, -0.04492, 10.04492, 0.04492,
    ])
    const [w, s, e, n] = squareAround([10, 60], 10)!
    expect((e - w) / (n - s)).toBeCloseTo(2, 3)
    expect(squareAround([10, 84.5], 10)).toBeNull()
    expect(squareAround([179.99, 0], 10)).toBeNull()
  })
})

describe("Case Map tab (GEO-003 part)", () => {
  function serve({
    entities = [] as EntityDetail[],
    results = [] as ResultOut[],
    conflicts = [] as ResultOut[],
    investigations = [] as unknown[],
    timeline = [] as MediaTimeline[],
    tracking = {} as Tracking,
  }) {
    server.use(
      ...trackingHandlers(tracking),
      http.get(api("/cases/:id/timeline"), () =>
        HttpResponse.json({
          case_id: CASE,
          computed_at: "2026-12-22T10:00:00Z",
          items: timeline,
        } satisfies TimelineOut)
      ),
      http.get(api("/map/config"), () => HttpResponse.json(mapConfig)),
      http.get(api("/cases/:id/entities"), ({ request }) => {
        const schemata = new URL(request.url).searchParams.getAll("schema")
        return HttpResponse.json({
          items: entities.filter((e) => schemata.includes(e.schema)),
          next_cursor: null,
        })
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
    expect(
      await screen.findByText("Nothing of the case is on the map yet")
    ).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Go to Evidence" })
    ).toHaveAttribute("href", `/cases/${CASE}/evidence`)
    // The map is there to draw an area on.
    expect(screen.getByTestId("map")).toBeInTheDocument()
    expect(
      screen.getByRole("button", { name: "Watch an aircraft" })
    ).toBeInTheDocument()
  })

  it("asks what else was at a location, a file's position and any point (GEO-030)", async () => {
    serve({ entities: [geolocation()], results: [metadata()] })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    const search = (link: HTMLElement) =>
      Object.fromEntries(
        new URL(link.getAttribute("href")!, "http://localhost").searchParams
      )
    const confirmed = await screen.findByRole("region", {
      name: "Confirmed locations",
    })
    const name = "What else was here?"
    expect(
      search(await within(confirmed).findByRole("link", { name }))
    ).toMatchObject({ at: "48.85840, 2.29450", name: "Harbour gate" })
    const gps = screen.getByRole("region", { name: "GPS in file metadata" })
    expect(
      search(await within(gps).findByRole("link", { name }))
    ).toMatchObject({ at: "51.50070, -0.12460" })

    // An empty point of the map, in the last day while the map shows now.
    await user.click(screen.getByText("click at 52"))
    const bar = screen.getByText("52.00000, -5.20000").parentElement!
    const asked = search(within(bar).getByRole("link", { name }))
    expect(asked.at).toBe("52.00000, -5.20000")
    expect(Date.parse(asked.to) - Date.parse(asked.from)).toBe(86_400_000)
    await user.click(within(bar).getByRole("button", { name: "Close" }))
    expect(screen.queryByText("52.00000, -5.20000")).not.toBeInTheDocument()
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

  const HOUR = 3_600_000
  const ago = (hours: number) =>
    new Date(Date.now() - hours * HOUR).toISOString()
  type Drawn = { type: string; properties: Record<string, unknown> }
  const drawn = () =>
    JSON.parse(
      screen.getByTestId("overlay").textContent ?? "[]"
    ) as Drawn["properties"][]
  const slide = (hoursAgo: number) =>
    fireEvent.change(screen.getByRole("slider"), {
      target: { value: String(Date.now() - hoursAgo * HOUR) },
    })

  it("shows watched aircraft now, with the last day's track, and those around them (GEO-001)", async () => {
    const asked: URL[] = []
    serve({
      tracking: {
        watches: [makeWatch()],
        areas: [makeArea()],
        points: [0.4, 0.38, 0.02, 0.01].map((h) => makePoint(ago(h))),
        positions: [makePosition("abc123"), makePosition("4ca87c")],
        collector: makeCollector(),
        onAsk: (url) => asked.push(url),
      },
    })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByText("move the map"))
    const section = await screen.findByRole("region", { name: "Aircraft" })
    expect(
      await within(section).findByText("2 aircraft now.")
    ).toBeInTheDocument()
    expect(
      await within(section).findByText(/EIN12, 34,000 ft, 452 kt at/)
    ).toBeInTheDocument()
    expect(
      within(section).getByRole("link", { name: "adsb.lol" })
    ).toHaveAttribute("href", "https://adsb.lol")
    const box = asked.find((u) => u.pathname.endsWith("/positions"))!
    expect(box.searchParams.get("bbox")).toBe("-10,50,0,60")
    expect(box.searchParams.get("at")).toBeNull()

    // The silence in the middle splits the track in two.
    const key = "aircraft:4ca87c"
    expect(drawn().filter((p) => p.key === key && p.lineWidth)).toHaveLength(2)
    expect(drawn().filter((p) => p.mover)).toEqual([
      expect.objectContaining({ key: "aircraft:abc123", mover: "aircraft" }),
      expect.objectContaining({ key, label: "The jet" }),
    ])

    // One picked on the map that isn't watched can be.
    const watched = vi.fn()
    server.use(
      http.post(api("/watches"), async ({ request }) => {
        watched(await request.json())
        return HttpResponse.json(makeWatch({ id: "W2" }), { status: 201 })
      })
    )
    await user.click(screen.getByText("click other aircraft"))
    await user.click(
      await within(section).findByRole("button", {
        name: "Watch this aircraft",
      })
    )
    expect(watched).toHaveBeenCalledWith({
      id_type: "icao24",
      identifier: "abc123",
      case_id: CASE,
    })

    await user.click(
      within(section).getByRole("switch", { name: "Show aircraft on the map" })
    )
    expect(drawn().filter((p) => p.mover || p.key === key)).toEqual([])
  })

  it("shows ships with their tracks, and watches one picked on the map (GEO-002)", async () => {
    const asked: URL[] = []
    const collector = makeCollector()
    serve({
      tracking: {
        watches: [
          makeWatch(),
          makeShipWatch(),
          makeShipWatch({ id: "S2", identifier: "250000001", vessel: null }),
        ],
        areas: [makeArea()],
        // Ten minutes apart, as a ship in port is stored.
        vesselPoints: [0.4, 0.24, 0.08].map((h) => makeVesselPoint(ago(h))),
        vessels: [
          makeVesselPosition(211000001, { name: "ELBE", ship_type: 80 }),
          makeVesselPosition(244123456),
        ],
        collector: {
          ...collector,
          ships: {
            ...collector.ships,
            connected: true,
            active_watches: 2,
            credits: ["AISHub contributors"],
            source: {
              name: "Open Waters",
              url: "https://openwaters.io",
              connected: true,
              last_message: ago(0),
              error: null,
              error_class: null,
              resting_until: null,
              areas_left_out: ["A1"],
              vessels_left_out: ["250000001"],
            },
          },
        },
        onAsk: (url) => asked.push(url),
      },
    })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByText("move the map"))
    const section = await screen.findByRole("region", { name: "Ships" })
    expect(await within(section).findByText("2 ships now.")).toBeInTheDocument()
    expect(
      await within(section).findByText(/Under way, 11.4 kt at/)
    ).toBeInTheDocument()
    expect(within(section).getByText(/AISHub contributors/)).toBeInTheDocument()
    expect(within(section).getAllByText(/Not followed: more/)).toHaveLength(1)
    expect(screen.getByText(/Aircraft only: the areas/)).toBeInTheDocument()
    expect(
      asked
        .find((u) => u.pathname.endsWith("/vessel-positions"))!
        .searchParams.get("bbox")
    ).toBe("-10,50,0,60")

    const key = "vessel:244123456"
    expect(drawn().filter((p) => p.key === key && p.lineWidth)).toHaveLength(1)
    const ships = () => drawn().filter((p) => p.mover === "vessel")
    expect(ships()).toEqual([
      expect.objectContaining({ key: "vessel:211000001" }),
      expect.objectContaining({ key, label: "NOORDZEE" }),
    ])

    const watched = vi.fn()
    server.use(
      http.post(api("/watches"), async ({ request }) => {
        watched(await request.json())
        return HttpResponse.json(makeShipWatch({ id: "S3" }), { status: 201 })
      })
    )
    await user.click(screen.getByText("click other ship"))
    await user.click(
      await within(section).findByRole("button", { name: "Watch this ship" })
    )
    expect(watched).toHaveBeenCalledWith({
      id_type: "mmsi",
      identifier: "211000001",
      case_id: CASE,
    })
    // Its track is asked for, though nobody watches it yet.
    expect(asked.some((u) => u.searchParams.get("mmsi") === "211000001")).toBe(
      true
    )

    // Each kind has a switch of its own.
    await user.click(
      within(section).getByRole("switch", { name: "Show ships on the map" })
    )
    expect(ships()).toEqual([])
    expect(drawn().some((p) => p.key === key)).toBe(false)
    expect(
      screen.getByRole("switch", { name: "Show aircraft on the map" })
    ).toBeChecked()
  })

  it("moves ships with the slider (GEO-003)", async () => {
    serve({
      tracking: {
        watches: [makeShipWatch()],
        vesselPoints: [30, 29.9, 29.8].map((h) => makeVesselPoint(ago(h))),
      },
    })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByRole("button", { name: "7 days" }))
    slide(29.7)
    await waitFor(() =>
      expect(drawn().find((p) => p.mover)).toMatchObject({
        mover: "vessel",
        label: "NOORDZEE",
      })
    )
    slide(10)
    expect(
      await screen.findByText(/Not heard at this moment. Last heard/)
    ).toBeInTheDocument()
    expect(drawn().filter((p) => p.mover)).toEqual([])
  })

  it("watches a ship by its MMSI, and says when ships can't come in", async () => {
    const collector = makeCollector()
    serve({
      tracking: {
        collector: {
          ...collector,
          ships: { ...collector.ships, stale: true, active_watches: 1 },
        },
      },
    })
    const sent = vi.fn()
    server.use(
      http.post(api("/watches"), async ({ request }) => {
        sent(await request.json())
        return HttpResponse.json(makeShipWatch(), { status: 201 })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    expect(
      await screen.findByText(/no connection to the AIS network/)
    ).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Watch a ship" }))
    const form = screen.getByRole("form", { name: "Watch a ship" })
    await user.type(within(form).getByLabelText("MMSI"), "244123456")
    await user.click(within(form).getByRole("button", { name: "Watch" }))
    await waitFor(() => expect(form).not.toBeInTheDocument())
    expect(sent).toHaveBeenCalledWith({
      id_type: "mmsi",
      identifier: "244123456",
      label: "",
      case_id: CASE,
    })
  })

  it("goes back in time: aircraft, reports and pictures follow the slider (GEO-003)", async () => {
    const day = (hours: number) => ago(hours).slice(0, 10)
    const asked: URL[] = []
    serve({
      results: [metadata()],
      conflicts: [
        report("1", { ...nikopol, date: day(24 * 20) }),
        report("2", { date: day(24 * 5) }),
      ],
      timeline: [
        makeMedia({ sha256: SHA, best: makeEstimate(ago(50), ago(49)) }),
      ],
      tracking: {
        watches: [makeWatch()],
        points: [30, 29.98, 29.96].map((h) => makePoint(ago(h))),
        collector: makeCollector(),
        onAsk: (url) => asked.push(url),
      },
    })
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByText("move the map"))
    const keys = () => drawn().map((p) => p.key)
    await waitFor(() => expect(keys()).toContain(`gps:${SHA}`))
    expect(screen.queryByRole("slider")).not.toBeInTheDocument()
    // Now: the whole case, whatever its date.
    expect(
      keys().filter((k) => String(k).startsWith("conflict:"))
    ).toHaveLength(2)

    await user.click(screen.getByRole("button", { name: "7 days" }))
    const conflicts = () =>
      keys().filter((k) => String(k).startsWith("conflict:"))
    await waitFor(() =>
      expect(conflicts()).toEqual(["conflict:48.723,37.5563"])
    )
    expect(keys()).toContain(`gps:${SHA}`)
    const track = asked.findLast((u) => u.pathname.endsWith("/tracks"))!
    const span =
      Date.parse(track.searchParams.get("to")!) -
      Date.parse(track.searchParams.get("from")!)
    expect(span).toBe(7 * 24 * HOUR)

    // Before the picture was made and the aircraft was heard.
    slide(60)
    await waitFor(() => expect(keys()).not.toContain(`gps:${SHA}`))
    expect(screen.getByText(/can't be from the time shown/)).toBeInTheDocument()
    expect(await screen.findByText(/Not heard yet at this/)).toBeInTheDocument()
    expect(drawn().filter((p) => p.mover)).toEqual([])
    expect(drawn().find((p) => p.lineOpacity === 0.3)).toBeTruthy()

    // While it flew: at its last received position.
    slide(29.95)
    await waitFor(() =>
      expect(drawn().find((p) => p.mover)).toMatchObject({ label: "The jet" })
    )
    expect(keys()).toContain(`gps:${SHA}`)
    // Long after: gone from the map, and the list says when it was heard.
    slide(10)
    expect(
      await screen.findByText(/Not heard at this moment. Last heard/)
    ).toBeInTheDocument()
    expect(drawn().filter((p) => p.mover)).toEqual([])
  })

  it("plays from the start and stops at a move of the slider", async () => {
    serve({})
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByRole("button", { name: "24 hours" }))
    const slider = screen.getByRole<HTMLInputElement>("slider")
    expect(slider.value).toBe(slider.max)
    await user.click(screen.getByRole("button", { name: "Play" }))
    await waitFor(() =>
      expect(Number(slider.value)).toBeLessThan(Number(slider.max) - 20 * HOUR)
    )
    const early = Number(slider.value)
    await waitFor(() => expect(Number(slider.value)).toBeGreaterThan(early))
    slide(3)
    expect(screen.getByRole("button", { name: "Play" })).toBeInTheDocument()
  })

  it("takes dates, and says what is wrong with them", async () => {
    serve({})
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByRole("button", { name: "Dates" }))
    const type = (label: string, value: string) =>
      fireEvent.change(screen.getByLabelText(label), { target: { value } })
    type("From", "2026-11-03T10:00")
    type("to", "2026-11-02T10:00")
    await user.click(screen.getByRole("button", { name: "Show" }))
    expect(screen.getByRole("alert")).toHaveTextContent(/before the last/)
    type("to", "2026-11-03T12:00")
    await user.click(screen.getByRole("button", { name: "Show" }))
    const slider = screen.getByRole<HTMLInputElement>("slider")
    expect(Number(slider.max) - Number(slider.min)).toBe(2 * HOUR)
    expect(screen.queryByRole("alert")).not.toBeInTheDocument()
  })

  it("draws an area from clicks on the map and shows why the server refuses one", async () => {
    serve({})
    const sent = vi.fn()
    let refuse = true
    server.use(
      http.post(api("/aois"), async ({ request }) => {
        sent(await request.json())
        return refuse
          ? HttpResponse.json(
              {
                status: 422,
                detail: "Validation failed",
                errors: [{ loc: ["body", "geometry"], msg: "sides cross" }],
              },
              { status: 422 }
            )
          : HttpResponse.json(makeArea(), { status: 201 })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(await screen.findByRole("button", { name: "Draw area" }))
    const form = screen.getByRole("form", { name: "New area" })
    await user.type(within(form).getByLabelText("Name"), "Channel")
    const save = within(form).getByRole("button", { name: "Save area" })
    await user.click(screen.getByText("click at 54"))
    await user.click(screen.getByText("click at 52"))
    expect(save).toBeDisabled()
    await user.click(screen.getByText("click at 50"))
    expect(within(form).getByLabelText(/Corners/)).toHaveValue(
      "54.00000, -5.40000\n52.00000, -5.20000\n50.00000, -5.00000"
    )
    await user.click(save)
    expect(await within(form).findByRole("alert")).toHaveTextContent(
      "sides cross"
    )
    expect(sent).toHaveBeenCalledWith({
      name: "Channel",
      case_id: CASE,
      geometry: {
        type: "Polygon",
        coordinates: [
          [
            [-5.4, 54],
            [-5.2, 52],
            [-5, 50],
            [-5.4, 54],
          ],
        ],
      },
    })
    refuse = false
    await user.click(save)
    await waitFor(() => expect(form).not.toBeInTheDocument())
  })

  /** A watched place with what its last picture came to. */
  const site: MonitorOut = {
    id: "mon1",
    case_id: CASE,
    case_title: "Case",
    name: "The quay",
    adapter: "geo_cdse",
    input: { bbox: [4.1, 51.9, 4.2, 52] },
    every_s: 86_400,
    severity: "info",
    media: "keep",
    media_waiting: 0,
    active: true,
    paused_by: null,
    created_at: "2026-12-01T08:00:00Z",
    last_run_at: "2026-12-22T08:00:00Z",
    last_ok_at: "2026-12-22T08:00:00Z",
    next_run_at: "2026-12-23T08:00:00Z",
    last_job_id: "job1",
    job_id: null,
    failures: 0,
    error_class: null,
    last_error: null,
    items: 3,
    unseen_alerts: 0,
  }

  /** Serves what watching a place asks for, and notes what it changes. */
  function serveSites(refuseRule = false) {
    const calls: [string, unknown][] = []
    let monitors: MonitorOut[] = []
    const note = async (request: Request) => {
      const path = new URL(request.url).pathname.replace("/api", "")
      const body = request.method === "DELETE" ? null : await request.json()
      calls.push([`${request.method} ${path}`, body])
    }
    server.use(
      http.get(api("/monitors"), () => HttpResponse.json({ items: monitors })),
      http.get(api("/alerts"), () =>
        HttpResponse.json({ items: [], next_cursor: null, unseen_total: 0 })
      ),
      http.post(api("/monitors"), async ({ request }) => {
        await note(request)
        monitors = [site]
        return HttpResponse.json(site, { status: 201 })
      }),
      http.delete(api("/monitors/:id"), async ({ request }) => {
        await note(request)
        monitors = []
        return new HttpResponse(null, { status: 204 })
      }),
      http.post(api("/rules"), async ({ request }) => {
        await note(request)
        return refuseRule
          ? HttpResponse.json(
              { status: 409, detail: "a case holds at most 50 rules" },
              { status: 409 }
            )
          : HttpResponse.json({ id: "rule1" }, { status: 201 })
      }),
      http.patch(api("/rules/:id"), async ({ request }) => {
        await note(request)
        return HttpResponse.json({ id: "rule1" })
      })
    )
    return calls
  }

  it("watches a place: a monitor on its pictures and a rule that compares them (GEO-031)", async () => {
    serve({ entities: [geolocation()] })
    const calls = serveSites()
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    // Opened on the place that is selected.
    await user.click(
      await screen.findByRole("button", { name: /Harbour gate/ })
    )
    await user.click(screen.getByRole("button", { name: "Watch this place" }))
    const form = screen.getByRole("form", { name: "Watch this place" })
    expect(within(form).getByLabelText("Name")).toHaveValue("Harbour gate")
    const middle = within(form).getByLabelText(/Middle/)
    expect(middle).toHaveValue("48.85840, 2.29450")
    await user.click(screen.getByText("click at 52"))
    expect(middle).toHaveValue("52.00000, -5.20000")
    await user.selectOptions(within(form).getByLabelText("Size"), "2")
    await user.click(within(form).getByRole("button", { name: "Watch" }))
    expect(
      await screen.findByRole("button", { name: "The quay" })
    ).toBeInTheDocument()
    expect(form).not.toBeInTheDocument()

    const bbox = [-5.21459, 51.99102, -5.18541, 52.00898]
    expect(calls).toEqual([
      [
        "POST /monitors",
        {
          case_id: CASE,
          name: "Harbour gate",
          adapter: "geo_cdse",
          input: { bbox, satellite: "sentinel-2", max_cloud: 60 },
          every_s: 86_400,
        },
      ],
      [
        "POST /rules",
        {
          case_id: CASE,
          name: "Harbour gate",
          monitor_id: "mon1",
          changes: ["new"],
          action: "recipe",
          recipe: "site_watch",
          input: { bbox, style: "true_color" },
          take: { taken_at: "values.acquired_at" },
          run_usd: 0.5,
          day_starts: 4,
          day_usd: 2,
        },
      ],
      ["PATCH /rules/rule1", { active: true }],
    ])
  })

  it("leaves no monitor behind when its rule can't be made (GEO-031)", async () => {
    serve({})
    const calls = serveSites(true)
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(
      await screen.findByRole("button", { name: "Watch this place" })
    )
    const form = screen.getByRole("form", { name: "Watch this place" })
    await user.type(within(form).getByLabelText("Name"), "Quay")
    await user.type(within(form).getByLabelText(/Middle/), "89, 10")
    expect(within(form).getByRole("alert")).toHaveTextContent("close to a pole")
    expect(within(form).getByRole("button", { name: "Watch" })).toBeDisabled()
    await user.click(screen.getByText("click at 50"))
    await user.click(within(form).getByRole("button", { name: "Watch" }))
    expect(await within(form).findByRole("alert")).toHaveTextContent(
      "at most 50 rules"
    )
    expect(calls.map(([call]) => call)).toEqual([
      "POST /monitors",
      "POST /rules",
      "DELETE /monitors/mon1",
    ])
  })

  it("says what is missing before a place can be watched (GEO-031)", async () => {
    serve({})
    server.use(
      http.get(api("/adapters"), () =>
        HttpResponse.json([
          {
            ...demoAdapter,
            name: "geo_satellite_history",
            title: "Satellite pictures over time",
            enabled: false,
            off_reason: "needs an account",
          },
        ])
      ),
      http.get(api("/cases/:id"), () =>
        HttpResponse.json(makeCase({ llm_policy: "disabled" }))
      )
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(
      await screen.findByRole("button", { name: "Watch this place" })
    )
    const form = screen.getByRole("form", { name: "Watch this place" })
    await user.type(within(form).getByLabelText("Name"), "Quay")
    await user.click(screen.getByText("click at 50"))
    expect(form).toHaveTextContent(
      "Satellite pictures over time is off (needs an account)"
    )
    expect(form).toHaveTextContent("this case uses no AI")
    expect(within(form).getByRole("button", { name: "Watch" })).toBeDisabled()
  })

  it("lists the watched places with what was last seen (GEO-031)", async () => {
    serve({})
    server.use(
      http.get(api("/monitors"), () =>
        HttpResponse.json({
          items: [site, { ...site, id: "mon2", case_id: "another" }],
        })
      ),
      http.get(api("/alerts"), ({ request }) => {
        expect(new URL(request.url).searchParams.get("monitor_id")).toBe("mon1")
        return HttpResponse.json({
          items: [
            {
              id: "al1",
              ts: "2026-12-20T08:00:00Z",
              title: "The quay: no visible change since 2026-12-14",
              payload: { look: { job_id: "JOB9" } },
            },
          ],
          next_cursor: null,
          unseen_total: 0,
        })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    const row = await screen.findByRole("button", { name: "The quay" })
    expect(
      await screen.findByText(/^no visible change since 2026-12-14/)
    ).toBeInTheDocument()
    expect(
      screen.getByRole("link", { name: "Before and after" })
    ).toHaveAttribute("href", `/cases/${CASE}/jobs/JOB9`)
    expect(screen.getByTestId("overlay")).toHaveTextContent('"key":"site:mon1"')
    await user.click(row)
    expect(row).toHaveAttribute("aria-pressed", "true")
  })

  it("switches an area off, and deletes one only after a question", async () => {
    serve({ tracking: { areas: [makeArea()] } })
    const calls: string[] = []
    server.use(
      http.patch(api("/aois/A1"), async ({ request }) => {
        calls.push(JSON.stringify(await request.json()))
        return HttpResponse.json(makeArea({ active: false }))
      }),
      http.delete(api("/aois/A1"), () => {
        calls.push("delete")
        return new HttpResponse(null, { status: 204 })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(
      await screen.findByRole("switch", { name: "Collect in Dublin bay" })
    )
    await waitFor(() => expect(calls).toEqual(['{"active":false}']))
    await user.click(screen.getByRole("button", { name: "Delete Dublin bay" }))
    expect(calls).toHaveLength(1)
    await user.click(await screen.findByRole("button", { name: "Delete area" }))
    await waitFor(() => expect(calls).toHaveLength(2))
  })

  it("sets what is told about an area, and turns it off again (GEO-007)", async () => {
    let areaAlerts: AreaAlertOut[] = []
    let sent: unknown
    serve({ tracking: { areas: [makeArea()] } })
    server.use(
      http.get(api("/area-alerts"), () =>
        HttpResponse.json({ items: areaAlerts })
      ),
      http.put(api("/aois/A1/alerts"), async ({ request }) => {
        sent = await request.json()
        const [set] = (areaAlerts = [
          {
            ...(sent as Omit<AreaAlertOut, "aoi_id">),
            aoi_id: "A1",
            checked_at: null,
            updated_at: "2026-12-22T10:00:00Z",
          },
        ])
        return HttpResponse.json(set)
      }),
      http.delete(api("/aois/A1/alerts"), () => {
        areaAlerts = []
        return new HttpResponse(null, { status: 204 })
      })
    )
    const user = userEvent.setup()
    await renderApp(`/cases/${CASE}/map`)
    await user.click(
      await screen.findByRole("button", { name: "Alerts for Dublin bay: off" })
    )
    const form = await screen.findByRole("dialog", {
      name: "Alerts for Dublin bay",
    })
    const box = (name: string) => within(form).getByRole("checkbox", { name })
    const save = within(form).getByRole("button", { name: "Turn on" })
    await user.click(box("Aircraft"))
    await user.click(box("Ships"))
    expect(save).toBeDisabled()
    await user.click(box("Ships"))
    await user.click(box("leaves"))
    await user.click(box("loiters"))
    expect(form).toHaveTextContent("also those you don't watch")
    await user.selectOptions(
      within(form).getByRole("combobox", { name: /^goes dark/ }),
      "2 hours"
    )
    await user.click(save)
    await user.click(
      await screen.findByRole("button", { name: "Alerts for Dublin bay: on" })
    )
    expect(sent).toEqual({
      aircraft: false,
      vessels: true,
      who: "watched",
      enter: true,
      leave: false,
      dark_min: 120,
      loiter_min: 60,
      severity: "info",
    })
    const again = await screen.findByRole("dialog")
    expect(
      within(again).getByRole("checkbox", { name: "leaves" })
    ).not.toBeChecked()
    await user.click(within(again).getByRole("button", { name: "Turn off" }))
    expect(
      await screen.findByRole("button", { name: "Alerts for Dublin bay: off" })
    ).toBeInTheDocument()
  })

  it("says when no new positions come in", async () => {
    serve({
      tracking: {
        areas: [makeArea()],
        collector: makeCollector({ running: false }),
      },
    })
    await renderApp(`/cases/${CASE}/map`)
    expect(
      await screen.findByText(/the collector isn't running/)
    ).toBeInTheDocument()
  })

  it("lists other entities with coordinates", async () => {
    serve({
      entities: [address(), address({ id: "addr-2", properties: {} })],
    })
    await renderApp(`/cases/${CASE}/map`)
    const places = await screen.findByRole("region", {
      name: "Places in the graph",
    })
    expect(within(places).getAllByRole("listitem")).toHaveLength(1)
    expect(within(places).getByText("52.10000, 4.30000")).toBeInTheDocument()
    expect(within(places).getByRole("link", { name: "Graph" })).toHaveAttribute(
      "href",
      `/cases/${CASE}/graph?root=addr-1`
    )
  })
})
