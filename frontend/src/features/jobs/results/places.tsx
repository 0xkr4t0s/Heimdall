import { formatDistance } from "@/features/geolocate/model"
import type { ConflictReport } from "@/features/map/case-map"
import {
  type OverheadLayer,
  type OverheadMatch,
  formatArea,
  overheadTitle,
} from "@/features/map/overhead"
import {
  type Comparison,
  type Scene,
  STYLE_LABEL,
} from "@/features/satellite/model"
import {
  type Column,
  EvidenceLink,
  Muted,
  Outside,
  Picture,
  Row,
  Rows,
  type View,
  When,
  card,
  count,
  join,
  percent,
  position,
  table,
  words,
} from "./parts"

export function ConflictView({ data }: { data: ConflictReport }) {
  return (
    <div className="flex flex-col gap-1">
      <div className="font-medium break-words">
        {data.event_type}, {data.place}
      </div>
      <div className="text-muted-foreground">
        {data.date} · {data.lat.toFixed(4)}, {data.lon.toFixed(4)}
        {data.precision === "place"
          ? ""
          : ` (the middle of the ${data.precision})`}
      </div>
      <dl className="flex flex-col gap-1">
        {data.actors.length > 0 && (
          <Row label="Named">{data.actors.join(", ")}</Row>
        )}
        <Row label="Mentions">{data.mentions}</Row>
        {data.url && (
          <Row label="Article">
            <a
              href={data.url}
              target="_blank"
              rel="noreferrer noopener"
              className="text-accent-foreground hover:underline"
            >
              {data.url}
            </a>
          </Row>
        )}
      </dl>
    </div>
  )
}

type NominatimPlace = {
  name: string | null
  display_name: string
  lat: number
  lon: number
  category: string | null
  type: string | null
  url: string | null
}

type OverpassHit = {
  osm_type: string
  osm_id: number
  lat: number
  lon: number
  tags: Record<string, string>
  radius_m: number
  url: string
}

type OvertureHit = {
  rank: number
  lat: number
  lon: number
  radius_m: number
  name: string | null
  feature: string
  length_m: number | null
  near: {
    asked: string
    name: string | null
    feature: string | null
    distance_m: number
    url: string | null
  }[]
  also: number
  url: string | null
}

const osm = (url: string | null) =>
  url && <Outside href={url}>OpenStreetMap</Outside>

const where: Column<{ lat: number; lon: number }> = {
  head: "Position",
  cell: (p) => position(p.lat, p.lon),
}

/** A feature's tags but its name, which has a column. */
const tags = (of: Record<string, string>) =>
  Object.entries(of)
    .filter(([key]) => key !== "name")
    .map(([key, value]) => `${key}=${value}`)

type FireDetection = {
  rank: number
  lat: number
  lon: number
  position_error_m: number
  distance_m: number | null
  seen_at: string
  satellite: string
  instrument: string
  confidence: "low" | "nominal" | "high" | null
  confidence_pct: number | null
  power_mw: number | null
  daytime: boolean | null
  kind: string | null
  evidence_sha256: string | null
}

type StreetLevelImage = {
  source: string
  lat: number
  lon: number
  distance_m: number
  compass_angle: number | null
  captured_at: string | null
  is_pano: boolean
  creator: string | null
  url: string
  evidence_sha256: string | null
  capture_error: string | null
}

type Camera = { lat: number; lon: number; heading: number; pitch: number }

type StreetView = {
  source: string
  found: boolean
  stop: number
  requested: Camera
  actual: Camera | null
  offset_m: number | null
  capture_date: string | null
  contributed: boolean
  url: string | null
  evidence_sha256: string | null
}

const degrees = (d: number) => `${Math.round(d)}°`

function StreetViewView({
  data,
  caseId,
}: {
  data: StreetView
  caseId: string
}) {
  const at = data.actual ?? data.requested
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        {data.stop === 0 ? "Street view" : `Street view, step ${data.stop}`} at{" "}
        {position(at.lat, at.lon)}
      </div>
      {data.found ? null : (
        <Muted>There is no street view near this position.</Muted>
      )}
      {data.evidence_sha256 ? (
        <Picture
          sha256={data.evidence_sha256}
          caseId={caseId}
          alt={`Street view at ${position(at.lat, at.lon)}`}
          large
        />
      ) : null}
      {data.found ? (
        <Rows
          rows={[
            [
              "Looks",
              `${degrees(at.heading)} from north, ${degrees(at.pitch)} up`,
            ],
            ["Taken", data.capture_date],
            [
              "Off by",
              data.offset_m != null &&
                `${formatDistance(data.offset_m)} from the position asked for`,
            ],
            [
              "Taken by",
              data.contributed &&
                "a visitor, so the position and date are their word",
            ],
            [
              "Viewer",
              data.url && (
                <Outside href={data.url}>{words(data.source)}</Outside>
              ),
            ],
          ]}
        />
      ) : null}
    </div>
  )
}

type Skyline = {
  label: string | null
  latitude: number
  longitude: number
  az_left: number
  az_span: number
  ground_m: number
  eye_m: number
  source: string
  resolution_m: number
  missing: number
  sha256: string
  max_elevation_deg: number
  max_elevation_azimuth: number
  match: {
    rank: number
    rmse_deg: number
    score: number
    heading: number
    vertical_offset_deg: number
  } | null
}

function SkylineView({ data, caseId }: { data: Skyline; caseId: string }) {
  const { match } = data
  const name = data.label || position(data.latitude, data.longitude)
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">Skyline from {name}</div>
      <Picture
        sha256={data.sha256}
        caseId={caseId}
        alt={`Skyline from ${name}`}
        large
      />
      <Rows
        rows={[
          ["Position", data.label && position(data.latitude, data.longitude)],
          [
            "Fit",
            match &&
              `rank ${match.rank}, score ${match.score.toFixed(2)}, ${match.rmse_deg.toFixed(2)}° off on average, looking ${degrees(match.heading)} from north`,
          ],
          [
            "View",
            `${degrees(data.az_span)} wide from ${degrees(data.az_left % 360)}`,
          ],
          [
            "Highest",
            `${data.max_elevation_deg.toFixed(1)}° up at ${degrees(data.max_elevation_azimuth)}`,
          ],
          [
            "Eye height",
            `${Math.round(data.eye_m)} m above the sea, ${(data.eye_m - data.ground_m).toFixed(1)} m above the ground`,
          ],
          [
            "Elevation",
            `${data.source}, one value every ${Math.round(data.resolution_m)} m`,
          ],
          [
            "Missing",
            data.missing > 0 &&
              `${count(data.missing, "map tile")}, taken as sea level`,
          ],
        ]}
      />
    </div>
  )
}

type TileMosaic = {
  sha256: string
  source: string
  zoom: number
  width: number
  height: number
  bbox: [number, number, number, number]
  missing: number
}

/** West, south, east, north, in words. */
const box = ([west, south, east, north]: [number, number, number, number]) =>
  `${position(south, west)} to ${position(north, east)}`

function MosaicView({ data, caseId }: { data: TileMosaic; caseId: string }) {
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">Imagery from {data.source}</div>
      <Picture
        sha256={data.sha256}
        caseId={caseId}
        alt={`Imagery from ${data.source}`}
        large
      />
      <Rows
        rows={[
          ["Area", box(data.bbox)],
          ["Size", `${data.width}×${data.height} px, zoom ${data.zoom}`],
          ["Missing", data.missing > 0 && count(data.missing, "map tile")],
        ]}
      />
    </div>
  )
}

type SentinelRender = {
  sha256: string
  scene_sha256: string
  scene_id: string
  acquired_at: string | null
  cloud_cover: number | null
  style: string
  resolution_m: number
  bbox: [number, number, number, number]
  data_share: number
  credit: string
}

function RenderView({
  data,
  caseId,
}: {
  data: SentinelRender
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        Satellite picture
        {data.acquired_at ? (
          <>
            {" of "}
            <When at={data.acquired_at} />
          </>
        ) : null}
      </div>
      <Picture
        sha256={data.sha256}
        caseId={caseId}
        alt="The satellite picture"
        large
      />
      <Rows
        rows={[
          ["Drawn as", STYLE_LABEL[data.style] ?? data.style],
          ["Area", box(data.bbox)],
          ["Detail", `${data.resolution_m} m a pixel`],
          [
            "Clouds",
            data.cloud_cover != null &&
              `${Math.round(data.cloud_cover)}% of the whole scene`,
          ],
          ["Without data", data.data_share < 1 && percent(1 - data.data_share)],
          [
            "Scene",
            <EvidenceLink sha256={data.scene_sha256} caseId={caseId}>
              {data.scene_id}
            </EvidenceLink>,
          ],
          ["Credit", data.credit],
        ]}
      />
    </div>
  )
}

function ComparisonView({
  data,
  caseId,
}: {
  data: Comparison
  caseId: string
}) {
  const side = (p: Comparison["before"]) => (
    <>
      <When at={p.acquired_at} />
      {" · "}
      <EvidenceLink sha256={p.sha256} caseId={caseId} />
    </>
  )
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        Before and after, {count(data.days_apart, "day")} apart
      </div>
      <Picture
        sha256={data.sha256}
        caseId={caseId}
        alt="The two satellite pictures side by side"
        large
      />
      <dl className="flex flex-col gap-1">
        <Row label="Before">{side(data.before)}</Row>
        <Row label="After">{side(data.after)}</Row>
      </dl>
    </div>
  )
}

function OverheadLayerView({
  data,
  caseId,
}: {
  data: OverheadLayer
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">{overheadTitle(data)}</div>
      <Picture
        sha256={data.heat_sha256}
        caseId={caseId}
        alt="The heat layer"
        large
      />
      <Rows
        rows={[
          ["Places", data.places],
          ["Best score", data.best.toFixed(2)],
          ["Ordinary here", `${data.median.toFixed(2)} (half scores below)`],
          ["Covered", `${Math.round(data.covered_pct)}% of the area`],
          ["Credit", data.attribution],
        ]}
      />
    </div>
  )
}

const evidenceColumn: Column<{ evidence_sha256: string | null }> = {
  head: "Evidence",
  cell: (d, caseId) =>
    d.evidence_sha256 && (
      <EvidenceLink sha256={d.evidence_sha256} caseId={caseId} />
    ),
}

const distance = (m: number | null) => m != null && formatDistance(m)

export const placeViews: Record<string, View> = {
  ConflictEvent: card<ConflictReport>((data) => <ConflictView data={data} />),
  NominatimPlace: table<NominatimPlace>("place", "places", [
    {
      head: "Place",
      cell: (p) => (
        <>
          <div className="font-medium">{p.name || p.display_name}</div>
          {p.name ? <Muted>{p.display_name}</Muted> : null}
        </>
      ),
    },
    {
      head: "Kind",
      cell: (p) =>
        p.type && words(p.type === "yes" ? (p.category ?? "") : p.type),
    },
    where as Column<NominatimPlace>,
    { head: "Map", cell: (p) => osm(p.url) },
  ]),
  OverpassHit: table<OverpassHit>("map feature", "map features", [
    {
      head: "Feature",
      cell: (h) => (
        <>
          <div className="font-medium">
            {h.tags.name ?? `${words(h.osm_type)} ${h.osm_id}`}
          </div>
          <Muted>
            {tags(h.tags).slice(0, 6).join(", ")}
            {tags(h.tags).length > 6
              ? ` and ${tags(h.tags).length - 6} more`
              : ""}
          </Muted>
        </>
      ),
    },
    where as Column<OverpassHit>,
    { head: "Picture within", cell: (h) => formatDistance(h.radius_m) },
    { head: "Map", cell: (h) => osm(h.url) },
  ]),
  OvertureHit: table<OvertureHit>("place that fits", "places that fit", [
    { head: "Rank", cell: (h) => h.rank },
    {
      head: "Feature",
      cell: (h) => (
        <>
          <div className="font-medium">{h.name ?? words(h.feature)}</div>
          <Muted>
            {join([
              h.name && words(h.feature),
              h.length_m != null && `${formatDistance(h.length_m)} long`,
              h.also > 0 && `${h.also} more at the same place`,
            ])}
          </Muted>
        </>
      ),
    },
    {
      head: "Near it",
      cell: (h) =>
        h.near.length > 0 && (
          <ul>
            {h.near.map((n, i) => (
              <li key={i}>
                {n.name ?? n.asked}, {formatDistance(n.distance_m)} away
              </li>
            ))}
          </ul>
        ),
    },
    where as Column<OvertureHit>,
    { head: "Picture within", cell: (h) => formatDistance(h.radius_m) },
    { head: "Map", cell: (h) => osm(h.url) },
  ]),
  StreetLevelImage: table<StreetLevelImage>(
    "street-level photo",
    "street-level photos",
    [
      {
        head: "Photo",
        cell: (p, caseId) =>
          p.evidence_sha256 ? (
            <Picture
              sha256={p.evidence_sha256}
              caseId={caseId}
              alt={`Photo at ${position(p.lat, p.lon)}`}
            />
          ) : (
            <Muted>
              Not saved{p.capture_error ? `: ${p.capture_error}` : ""}
            </Muted>
          ),
      },
      {
        head: "Taken",
        cell: (p) => p.captured_at && <When at={p.captured_at} />,
      },
      { head: "Distance", cell: (p) => distance(p.distance_m) },
      {
        head: "Looks",
        cell: (p) =>
          p.is_pano
            ? "All around"
            : p.compass_angle != null &&
              `${degrees(p.compass_angle)} from north`,
      },
      where as Column<StreetLevelImage>,
      { head: "By", cell: (p) => p.creator },
      {
        head: "Page",
        cell: (p) => <Outside href={p.url}>{words(p.source)}</Outside>,
      },
      evidenceColumn as Column<StreetLevelImage>,
    ]
  ),
  StreetView: card<StreetView>((data, caseId) => (
    <StreetViewView data={data} caseId={caseId} />
  )),
  Skyline: card<Skyline>((data, caseId) => (
    <SkylineView data={data} caseId={caseId} />
  )),
  TileMosaic: card<TileMosaic>((data, caseId) => (
    <MosaicView data={data} caseId={caseId} />
  )),
  FireDetection: table<FireDetection>("hot spot", "hot spots", [
    { head: "Seen", cell: (f) => <When at={f.seen_at} /> },
    {
      head: "Position",
      cell: (f) => (
        <>
          {position(f.lat, f.lon)}
          <Muted>within {formatDistance(f.position_error_m)}</Muted>
        </>
      ),
    },
    { head: "Distance", cell: (f) => distance(f.distance_m) },
    {
      head: "Sure",
      cell: (f) =>
        join([
          f.confidence && words(f.confidence),
          f.confidence_pct != null && `${f.confidence_pct}%`,
        ]),
    },
    { head: "Power", cell: (f) => f.power_mw != null && `${f.power_mw} MW` },
    { head: "Taken for", cell: (f) => f.kind && words(f.kind) },
    {
      head: "Pass",
      cell: (f) => f.daytime != null && (f.daytime ? "Day" : "Night"),
    },
    { head: "Satellite", cell: (f) => join([f.satellite, f.instrument]) },
    evidenceColumn as Column<FireDetection>,
  ]),
  SentinelScene: table<Scene>("satellite scene", "satellite scenes", [
    {
      head: "Taken",
      cell: (s) => s.acquired_at && <When at={s.acquired_at} />,
    },
    { head: "Satellite", cell: (s) => s.platform && words(s.platform) },
    {
      head: "Clouds",
      cell: (s) => s.cloud_cover != null && `${Math.round(s.cloud_cover)}%`,
    },
    {
      head: "Area covered",
      cell: (s) => s.coverage != null && percent(s.coverage),
    },
    { head: "Scene", cell: (s) => s.id },
  ]),
  SentinelRender: card<SentinelRender>((data, caseId) => (
    <RenderView data={data} caseId={caseId} />
  )),
  SatelliteComparison: card<Comparison>((data, caseId) => (
    <ComparisonView data={data} caseId={caseId} />
  )),
  OverheadLayer: card<OverheadLayer>((data, caseId) => (
    <OverheadLayerView data={data} caseId={caseId} />
  )),
  OverheadMatch: table<OverheadMatch>("place found", "places found", [
    { head: "Rank", cell: (m) => m.rank },
    { head: "Position", cell: (m) => position(m.latitude, m.longitude) },
    { head: "Score", cell: (m) => m.score.toFixed(2) },
    { head: "Higher than", cell: (m) => `${m.percentile}% of the area` },
    { head: "Size", cell: (m) => formatArea(m.area_km2) },
  ]),
}
