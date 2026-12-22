import { http, HttpResponse } from "msw"

import type {
  AircraftPosition,
  AoiOut,
  AreaAlertOut,
  CollectorOut,
  TrackOut,
  TrackPoint,
  Vessel,
  VesselPoint,
  VesselPosition,
  VesselTrackOut,
  WatchOut,
} from "@/api/gen/types.gen"
import { api, makeCase } from "@/test/msw"
import type { Fix, Track } from "./movers"

// Builders for the tests of the case map and of what moves on it.

export const makeFix = (t: number, over: Partial<Fix> = {}): Fix => ({
  t,
  lat: 53.4,
  lon: -6.2,
  heading: 90,
  still: false,
  status: null,
  altFt: 34000,
  speedKt: 451.6,
  callsign: "EIN12",
  method: "adsb_icao",
  source: "adsb.lol",
  ...over,
})

export const makeTrack = (fixes: Fix[], over: Partial<Track> = {}): Track => ({
  key: "aircraft:4ca87c",
  kind: "aircraft",
  id: "4ca87c",
  name: "EIN12",
  about: "",
  fixes,
  sampled: false,
  truncated: false,
  ...over,
})

export function makePoint(
  ts: string,
  over: Partial<TrackPoint> = {}
): TrackPoint {
  return {
    ts,
    lat: 53.4,
    lon: -6.2,
    alt_baro_ft: 34000,
    gs_kt: 451.6,
    track_deg: 90,
    on_ground: false,
    callsign: "EIN12",
    squawk: null,
    method: "adsb_icao",
    source: "adsb.lol",
    ...over,
  }
}

export const makePosition = (
  icao24: string,
  over: Partial<AircraftPosition> = {}
): AircraftPosition => ({
  icao24,
  registration: null,
  type_code: "B738",
  military: false,
  ...makePoint(new Date().toISOString()),
  callsign: null,
  ...over,
})

export function makeVesselPoint(
  ts: string,
  over: Partial<VesselPoint> = {}
): VesselPoint {
  return {
    ts,
    lat: 51.9,
    lon: 3.8,
    sog_kt: 11.44,
    cog_deg: 85,
    heading_deg: 88,
    nav_status: 0,
    method: "class_a",
    source: "aishub",
    ...over,
  }
}

export const makeVesselPosition = (
  mmsi: number,
  over: Partial<VesselPosition> = {}
): VesselPosition => ({
  mmsi,
  name: null,
  ship_type: null,
  length_m: null,
  ...makeVesselPoint(new Date().toISOString()),
  ...over,
})

const seen = "2026-12-22T08:00:00Z"

export const makeVessel = (over: Partial<Vessel> = {}): Vessel => ({
  mmsi: 244123456,
  name: "NOORDZEE",
  callsign: "PABC",
  imo: null,
  ship_type: 70,
  length_m: 180,
  beam_m: 28,
  draught_m: null,
  destination: null,
  eta: null,
  first_seen: seen,
  last_seen: seen,
  ...over,
})

/** A watched ship. */
export const makeShipWatch = (over: Partial<WatchOut> = {}): WatchOut =>
  makeWatch({
    id: "S1",
    kind: "vessel",
    id_type: "mmsi",
    identifier: "244123456",
    label: "",
    aircraft: null,
    vessel: makeVessel(),
    ...over,
  })

export function makeWatch(over: Partial<WatchOut> = {}): WatchOut {
  return {
    id: "W1",
    case_id: makeCase().id,
    kind: "aircraft",
    id_type: "registration",
    identifier: "EI-DVM",
    label: "The jet",
    active: true,
    created_at: seen,
    updated_at: seen,
    aircraft: {
      icao24: "4ca87c",
      registration: "EI-DVM",
      type_code: "A320",
      military: false,
      callsign: "EIN12",
      first_seen: seen,
      last_seen: seen,
    },
    vessel: null,
    ...over,
  }
}

export function makeArea(over: Partial<AoiOut> = {}): AoiOut {
  return {
    id: "A1",
    case_id: makeCase().id,
    name: "Dublin bay",
    geometry: {
      type: "Polygon",
      coordinates: [
        [
          [-7, 53],
          [-5, 53],
          [-5, 54],
          [-7, 53],
        ],
      ],
    },
    active: true,
    created_at: seen,
    updated_at: seen,
    ...over,
  }
}

export function makeCollector(over: Partial<CollectorOut> = {}): CollectorOut {
  return {
    running: true,
    heartbeat: seen,
    active_areas: 1,
    active_watches: 1,
    stale: false,
    last_answer: seen,
    sources: [
      {
        name: "adsb.lol",
        url: "https://adsb.lol",
        last_ok: seen,
        error_class: null,
        error: null,
        resting_until: null,
      },
    ],
    ships: {
      enabled: true,
      source: null,
      connected: false,
      stale: false,
      active_watches: 0,
      credits: [],
    },
    settings: {
      poll_s: 30,
      sources: ["adsb.lol"],
      retention_days: 90,
      sample_s: 300,
    },
    storage: {
      positions_bytes: 0,
      samples_bytes: 0,
      vessel_positions_bytes: 0,
      vessel_samples_bytes: 0,
    },
    ...over,
  }
}

/** What the collector's routes answer. */
export type Tracking = {
  areas?: AoiOut[]
  areaAlerts?: AreaAlertOut[]
  watches?: WatchOut[]
  collector?: CollectorOut
  positions?: AircraftPosition[]
  points?: TrackPoint[]
  vessels?: VesselPosition[]
  /** The track of the ship `makeVessel` makes. */
  vesselPoints?: VesselPoint[]
  /** Sees every question about positions and tracks. */
  onAsk?: (url: URL) => void
}

export function trackingHandlers({
  areas = [],
  areaAlerts = [],
  watches = [],
  collector = makeCollector({ active_areas: 0, active_watches: 0 }),
  positions = [],
  points = [],
  vessels = [],
  vesselPoints = [],
  onAsk,
}: Tracking = {}) {
  return [
    http.get(api("/aois"), () => HttpResponse.json({ items: areas })),
    http.get(api("/area-alerts"), () =>
      HttpResponse.json({ items: areaAlerts })
    ),
    http.get(api("/watches"), () => HttpResponse.json({ items: watches })),
    http.get(api("/geo/collector"), () => HttpResponse.json(collector)),
    http.get(api("/geo/positions"), ({ request }) => {
      const url = new URL(request.url)
      onAsk?.(url)
      return HttpResponse.json({
        at: url.searchParams.get("at") ?? new Date().toISOString(),
        items: positions,
        sampled: false,
        truncated: false,
      })
    }),
    http.get(api("/geo/tracks"), ({ request }) => {
      const url = new URL(request.url)
      onAsk?.(url)
      const id = url.searchParams.get("id")!
      return HttpResponse.json({
        kind: "aircraft",
        id,
        from: url.searchParams.get("from") ?? seen,
        to: url.searchParams.get("to") ?? seen,
        aircraft: watches.find((w) => w.aircraft?.icao24 === id)?.aircraft,
        points: id === "4ca87c" ? points : [],
        sampled: false,
        truncated: false,
      } satisfies Omit<TrackOut, "aircraft"> & { aircraft: unknown })
    }),
    http.get(api("/geo/vessel-positions"), ({ request }) => {
      const url = new URL(request.url)
      onAsk?.(url)
      return HttpResponse.json({
        at: url.searchParams.get("at") ?? new Date().toISOString(),
        items: vessels,
        sampled: false,
        truncated: false,
      })
    }),
    http.get(api("/geo/vessel-tracks"), ({ request }) => {
      const url = new URL(request.url)
      onAsk?.(url)
      const id = url.searchParams.get("mmsi")!
      return HttpResponse.json({
        mmsi: Number(id),
        from: url.searchParams.get("from") ?? seen,
        to: url.searchParams.get("to") ?? seen,
        vessel: watches.find((w) => w.identifier === id)?.vessel ?? null,
        points: id === "244123456" ? vesselPoints : [],
        sampled: false,
        truncated: false,
      } satisfies VesselTrackOut)
    }),
  ]
}
