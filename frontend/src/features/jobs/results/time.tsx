import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import {
  Between,
  EvidenceLink,
  Muted,
  Outside,
  Rows,
  type View,
  When,
  card,
  isEmpty,
  count,
  join,
  position,
  words,
} from "./parts"

// When a picture was taken: the sun (GEO-009), the weather and both with the claims about it (GEO-025).

type Span = { from: string | null; to: string | null }

function SmallTable({
  label,
  heads,
  rows,
}: {
  label: string
  heads: string[]
  rows: React.ReactNode[][]
}) {
  const used = heads
    .map((head, i) => ({ head, i }))
    .filter(({ i }) => rows.some((row) => !isEmpty(row[i])))
  return (
    <Table aria-label={label} className="text-sm">
      <TableHeader>
        <TableRow>
          {used.map(({ head }) => (
            <TableHead key={head} className="h-8 text-muted-foreground">
              {head}
            </TableHead>
          ))}
        </TableRow>
      </TableHeader>
      <TableBody>
        {rows.map((row, i) => (
          <TableRow key={i}>
            {used.map(({ i: n }) => (
              <TableCell key={n} className="align-top whitespace-normal">
                {row[n]}
              </TableCell>
            ))}
          </TableRow>
        ))}
      </TableBody>
    </Table>
  )
}

/** The times left, the first ones; `total` counts them all. */
function Windows({ windows, total }: { windows: Span[]; total: number }) {
  if (!windows.length) return null
  const shown = windows.slice(0, 10)
  return (
    <div>
      <ul>
        {shown.map((w, i) => (
          <li key={i}>
            <Between from={w.from} to={w.to} />
          </li>
        ))}
      </ul>
      {total > shown.length ? (
        <Muted>and {total - shown.length} more</Muted>
      ) : null}
    </div>
  )
}

type SunSample = {
  time: string
  azimuth_deg: number
  elevation_deg: number
  solar_time: string
  shadow_bearing_deg: number
  shadow_ratio: number | null
}

type SunResult = {
  mode: "position" | "times" | "latitudes"
  position: SunSample | null
  windows: {
    time_from: string
    time_to: string
    best: SunSample
    error_deg: number
  }[]
  windows_total: number
  latitude_bands: [number, number][]
  /** Longitude, latitude. */
  subsolar: [number, number] | null
}

const degrees = (d: number) => `${d.toFixed(1)}°`

const latitude = (lat: number) =>
  `${Math.abs(lat).toFixed(1)}° ${lat < 0 ? "south" : "north"}`

function SunView({ data }: { data: SunResult }) {
  const { position: sun } = data
  if (data.mode === "position")
    return (
      <div className="flex flex-col gap-1">
        <div className="font-medium">
          The sun {sun ? <When at={sun.time} /> : null}
        </div>
        {sun ? (
          <Rows
            rows={[
              ["Direction", `${degrees(sun.azimuth_deg)} from north`],
              [
                "Height",
                sun.elevation_deg > 0
                  ? `${degrees(sun.elevation_deg)} above the horizon`
                  : `${degrees(-sun.elevation_deg)} below the horizon`,
              ],
              [
                "Shadows",
                sun.shadow_ratio == null
                  ? "none"
                  : `point to ${degrees(sun.shadow_bearing_deg)}, ${sun.shadow_ratio.toFixed(2)} times as long as the object is high`,
              ],
              ["Solar time", sun.solar_time],
            ]}
          />
        ) : null}
      </div>
    )
  if (data.mode === "latitudes")
    return (
      <div className="flex flex-col gap-1">
        <div className="font-medium">Where the sun stood like this</div>
        <Rows
          rows={[
            [
              "Latitudes",
              data.latitude_bands
                .map(([a, b]) => `${latitude(a)} to ${latitude(b)}`)
                .join("; ") || "none",
            ],
            [
              "Overhead at",
              data.subsolar && position(data.subsolar[1], data.subsolar[0]),
            ],
          ]}
        />
      </div>
    )
  return (
    <div className="flex flex-col gap-1">
      <div className="font-medium">
        {data.windows_total
          ? `The sun stood like this ${count(data.windows_total, "time")}`
          : "The sun never stood like this in the time searched"}
      </div>
      {data.windows.length ? (
        <SmallTable
          label="Times that fit"
          heads={["From", "To", "Best at", "Off by", "Direction", "Height"]}
          rows={data.windows.map((w) => [
            <When at={w.time_from} />,
            <When at={w.time_to} />,
            <When at={w.best.time} />,
            degrees(w.error_deg),
            degrees(w.best.azimuth_deg),
            degrees(w.best.elevation_deg),
          ])}
        />
      ) : null}
      {data.windows_total > data.windows.length ? (
        <Muted>
          The first {data.windows.length} of {data.windows_total}.
        </Muted>
      ) : null}
    </div>
  )
}

type Seen = {
  sky: "clear" | "partly_cloudy" | "overcast" | null
  precipitation: "none" | "rain" | "snow" | null
  ground: "dry" | "wet" | "snow" | null
  sun_out: boolean
}

const seenText = (seen: Seen) =>
  join([
    seen.sky && `${words(seen.sky)} sky`,
    seen.precipitation &&
      (seen.precipitation === "none"
        ? "nothing falling"
        : `${seen.precipitation} falling`),
    seen.ground &&
      (seen.ground === "snow" ? "snow on the ground" : `${seen.ground} ground`),
    seen.sun_out && "the sun casts shadows",
  ])

type Hours = { checked: number; ruled_out: number; without_data: number }

const hoursText = (h: Hours) =>
  join([
    `${count(h.checked, "hour")} checked`,
    `${h.ruled_out.toLocaleString("en")} ruled out`,
    h.without_data > 0 && `${h.without_data.toLocaleString("en")} without data`,
  ])

type WeatherHistory = {
  latitude: number
  longitude: number
  date_from: string
  date_to: string
  days: {
    date: string
    cloud_mean_pct: number | null
    precipitation_mm: number | null
    snowfall_cm: number | null
    snow_depth_cm: number | null
    temperature_min_c: number | null
    temperature_max_c: number | null
  }[]
  days_total: number
  seen: Seen | null
  windows: Span[]
  windows_total: number
  hours: Hours
  evidence_sha256: string
  attribution: string
}

const measured = (value: number | null, unit: string) =>
  value == null ? "" : `${value}${unit}`

function WeatherView({
  data,
  caseId,
}: {
  data: WeatherHistory
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        Weather at {position(data.latitude, data.longitude)}, {data.date_from}
        {data.date_to !== data.date_from ? ` to ${data.date_to}` : ""}
      </div>
      {data.days.length ? (
        <SmallTable
          label="Weather by day"
          heads={[
            "Day (UTC)",
            "Clouds",
            "Rain and snow",
            "Snow lying",
            "Temperature",
          ]}
          rows={data.days.map((d) => [
            d.date,
            measured(d.cloud_mean_pct, "%"),
            join([
              measured(d.precipitation_mm, " mm"),
              d.snowfall_cm ? `${d.snowfall_cm} cm of snow` : "",
            ]),
            measured(d.snow_depth_cm, " cm"),
            d.temperature_min_c != null && d.temperature_max_c != null
              ? `${d.temperature_min_c} to ${d.temperature_max_c} °C`
              : "",
          ])}
        />
      ) : null}
      {data.days_total > data.days.length ? (
        <Muted>
          The first {data.days.length} of {count(data.days_total, "day")}.
        </Muted>
      ) : null}
      <Rows
        rows={[
          ["Looked for", data.seen && seenText(data.seen)],
          [
            "Fits",
            data.seen &&
              (data.windows.length ? (
                <Windows windows={data.windows} total={data.windows_total} />
              ) : (
                "at no time"
              )),
          ],
          ["Hours", data.seen && hoursText(data.hours)],
          [
            "Evidence",
            <EvidenceLink sha256={data.evidence_sha256} caseId={caseId} />,
          ],
          ["Source", data.attribution],
        ]}
      />
    </div>
  )
}

type Effect = "narrowed" | "fits" | "set_aside" | "compared"

const EFFECT: Record<Effect, string> = {
  narrowed: "Narrowed it down",
  fits: "Fits",
  set_aside: "Not used: it contradicts the rest",
  compared: "Only compared",
}

type Chronolocation = {
  latitude: number
  longitude: number
  time_range: Span
  windows: Span[]
  windows_total: number
  days_total: number
  trust: "high" | "medium" | "low"
  claims: {
    id: string
    source: string
    reason: string
    stated: string | null
    url: string | null
    trust: string
    evidence_sha256: string | null
    effect: Effect
    agrees: boolean | null
  }[]
  shadows: {
    clue_id: string
    source: string
    evidence_sha256: string | null
    effect: Effect
    windows_total: number
  }[]
  weather: {
    seen: Seen
    effect: Effect
    hours: Hours
    archive_sha256: string
    attribution: string
  } | null
  evidence_sha256: string
}

function ChronolocationView({
  data,
  caseId,
}: {
  data: Chronolocation
  caseId: string
}) {
  const { weather } = data
  const proof = (sha256: string | null) => (
    <EvidenceLink sha256={sha256} caseId={caseId} />
  )
  const rows = [
    ...data.claims.map((c) => [
      <>
        {c.url ? <Outside href={c.url}>{c.source}</Outside> : c.source}
        <Muted>{join([c.stated, c.reason])}</Muted>
      </>,
      join([
        EFFECT[c.effect] ?? c.effect,
        c.agrees != null && (c.agrees ? "agrees" : "does not agree"),
      ]),
      words(c.trust),
      proof(c.evidence_sha256),
    ]),
    ...data.shadows.map((s) => [
      <>
        Shadows
        <Muted>
          {join([s.source, `${count(s.windows_total, "time")} fit`])}
        </Muted>
      </>,
      EFFECT[s.effect] ?? s.effect,
      "",
      proof(s.evidence_sha256),
    ]),
    ...(weather
      ? [
          [
            <>
              Weather
              <Muted>
                {join([seenText(weather.seen), hoursText(weather.hours)])}
              </Muted>
            </>,
            EFFECT[weather.effect] ?? weather.effect,
            "",
            proof(weather.archive_sha256),
          ],
        ]
      : []),
  ]
  return (
    <div className="flex flex-col gap-2">
      <div className="font-medium">
        Taken <Between from={data.time_range.from} to={data.time_range.to} />
      </div>
      {rows.length ? (
        <SmallTable
          label="What says so"
          heads={["Says", "Effect", "Trust", "Evidence"]}
          rows={rows}
        />
      ) : null}
      <Rows
        rows={[
          [
            "Times left",
            data.windows.length > 0 && (
              <Windows windows={data.windows} total={data.windows_total} />
            ),
          ],
          ["On", data.days_total > 0 && count(data.days_total, "day")],
          ["Trust", words(data.trust)],
          ["At", position(data.latitude, data.longitude)],
          ["Report", proof(data.evidence_sha256)],
          ["Weather from", weather?.attribution],
        ]}
      />
    </div>
  )
}

export const timeViews: Record<string, View> = {
  SunResult: card<SunResult>((data) => <SunView data={data} />),
  WeatherHistory: card<WeatherHistory>((data, caseId) => (
    <WeatherView data={data} caseId={caseId} />
  )),
  Chronolocation: card<Chronolocation>((data, caseId) => (
    <ChronolocationView data={data} caseId={caseId} />
  )),
}
