import { formatDistance } from "@/features/geolocate/model"
import {
  Between,
  EvidenceLink,
  Muted,
  type View,
  When,
  count,
  join,
  position,
  table,
  words,
} from "./parts"

// Ships and aircraft of past dates (GEO-029, GEO-004). Every one of these answers is as good as what
// receivers heard, so a table says how exact a time or position is where the source does.

type AircraftSeen = {
  rank: number
  icao24: string
  callsigns: string[]
  squawks: string[]
  first_seen: string
  last_seen: string
  within_s: number
  nearest: {
    distance_m: number
    ts: string
    alt_baro_ft: number | null
    gs_kt: number | null
    on_ground: boolean
    by: string
  } | null
  positions: number
  evidence_sha256: string
}

const HOW: Record<string, string> = {
  adsb: "sent by the aircraft",
  adsr: "sent by the aircraft, repeated from the ground",
  adsc: "sent over a satellite link",
  mlat: "worked out by several receivers",
  tisb: "from radar",
  other: "source unknown",
}

type Ship = {
  mmsi: string | null
  imo: string | null
  name: string | null
  callsign: string | null
  flag: string | null
  vessel_type: string | null
}

type ShipActivity = Ship & {
  activity: string
  other_ship?: Ship
  start: string
  end: string | null
  time_within_minutes: number | null
  lat: number
  lon: number
  position_basis: "area" | "mean" | "port"
  position_within_km: number | null
  hours: number | null
  port?: { name: string | null; flag: string | null }
  distance_apart_km?: number
  speed_kt?: number
  evidence_sha256: string
}

const DID: Record<string, string> = {
  present: "In the area",
  meeting: "Met another ship",
  loitering: "Drifted or went very slowly",
  port_visit: "In port",
  ais_gap: "Signal stopped",
}

const BASIS: Record<ShipActivity["position_basis"], string> = {
  area: "the middle of the area searched",
  mean: "the mean of its positions",
  port: "the port's anchorage",
}

function ShipName({ ship }: { ship: Ship }) {
  return (
    <>
      <div className="font-medium">{ship.name || "No name sent"}</div>
      <Muted>
        {join([
          ship.flag,
          ship.vessel_type && words(ship.vessel_type),
          ship.mmsi && `MMSI ${ship.mmsi}`,
          ship.imo && `IMO ${ship.imo}`,
        ])}
      </Muted>
    </>
  )
}

type FlightTrack = {
  icao24: string
  callsign: string | null
  departure: string | null
  arrival: string | null
  first_seen: string
  last_seen: string
  points: unknown[]
  track_sha256: string | null
  flights_sha256: string | null
}

export const movementViews: Record<string, View> = {
  AircraftSeen: table<AircraftSeen>("aircraft", "aircraft", [
    {
      head: "Aircraft",
      cell: (a) => (
        <>
          <div className="font-medium">
            {a.callsigns.join(", ") || "No callsign sent"}
          </div>
          <Muted>
            {join([
              a.icao24,
              a.squawks.length > 0 && `squawk ${a.squawks.join(", ")}`,
            ])}
          </Muted>
        </>
      ),
    },
    {
      head: "Seen here",
      cell: (a) => (
        <>
          <Between from={a.first_seen} to={a.last_seen} />
          <Muted>times within {count(a.within_s, "second")}</Muted>
        </>
      ),
    },
    {
      head: "Nearest",
      cell: (a) =>
        a.nearest && (
          <>
            {formatDistance(a.nearest.distance_m)} at <When at={a.nearest.ts} />
            <Muted>
              {join([
                a.nearest.on_ground
                  ? "on the ground"
                  : a.nearest.alt_baro_ft != null &&
                    `${a.nearest.alt_baro_ft.toLocaleString("en")} ft`,
                a.nearest.gs_kt != null && `${Math.round(a.nearest.gs_kt)} kt`,
                HOW[a.nearest.by] ?? a.nearest.by,
              ])}
            </Muted>
          </>
        ),
    },
    { head: "Positions", cell: (a) => a.positions.toLocaleString("en") },
    {
      head: "Evidence",
      cell: (a, caseId) => (
        <EvidenceLink sha256={a.evidence_sha256} caseId={caseId} />
      ),
    },
  ]),
  ShipActivity: table<ShipActivity>("thing a ship did", "things ships did", [
    { head: "Ship", cell: (s) => <ShipName ship={s} /> },
    {
      head: "What",
      cell: (s) => (
        <>
          {DID[s.activity] ?? words(s.activity)}
          <Muted>
            {join([
              s.port && join([s.port.name, s.port.flag]),
              s.distance_apart_km != null &&
                `${formatDistance(s.distance_apart_km * 1000)} apart`,
              s.speed_kt != null && `${s.speed_kt.toFixed(1)} kt`,
            ])}
          </Muted>
        </>
      ),
    },
    {
      head: "With",
      cell: (s) => s.other_ship && <ShipName ship={s.other_ship} />,
    },
    {
      head: "When",
      cell: (s) => (
        <>
          <Between from={s.start} to={s.end} />
          {s.time_within_minutes != null ? (
            <Muted>within {count(s.time_within_minutes, "minute")}</Muted>
          ) : null}
        </>
      ),
    },
    { head: "Hours", cell: (s) => s.hours != null && s.hours.toFixed(1) },
    {
      head: "Position",
      cell: (s) => (
        <>
          {position(s.lat, s.lon)}
          <Muted>
            {join([
              BASIS[s.position_basis] ?? s.position_basis,
              s.position_within_km != null &&
                `within ${formatDistance(s.position_within_km * 1000)}`,
            ])}
          </Muted>
        </>
      ),
    },
    {
      head: "Evidence",
      cell: (s, caseId) => (
        <EvidenceLink sha256={s.evidence_sha256} caseId={caseId} />
      ),
    },
  ]),
  FlightTrack: table<FlightTrack>("flight", "flights", [
    {
      head: "Flight",
      cell: (f) => (
        <>
          <div className="font-medium">{f.callsign ?? "No callsign sent"}</div>
          <Muted>{f.icao24}</Muted>
        </>
      ),
    },
    { head: "From", cell: (f) => f.departure ?? "not known" },
    { head: "To", cell: (f) => f.arrival ?? "not known" },
    { head: "First seen", cell: (f) => <When at={f.first_seen} /> },
    { head: "Last seen", cell: (f) => <When at={f.last_seen} /> },
    {
      head: "Track",
      cell: (f, caseId) =>
        f.points.length ? (
          <EvidenceLink sha256={f.track_sha256} caseId={caseId}>
            {count(f.points.length, "position")}
          </EvidenceLink>
        ) : (
          "none"
        ),
    },
    {
      head: "Evidence",
      cell: (f, caseId) =>
        f.flights_sha256 && (
          <EvidenceLink sha256={f.flights_sha256} caseId={caseId} />
        ),
    },
  ]),
}
