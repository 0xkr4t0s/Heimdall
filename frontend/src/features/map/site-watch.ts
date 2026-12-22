import type { Feature } from "geojson"

import type { MonitorOut, RuleIn } from "@/api/gen/types.gen"
import type { Bbox } from "@/features/satellite/model"

// Watched places (GEO-031): a monitor on new Sentinel-2 pictures of a square around a point, and the
// rule that compares each with the last clear one. Pure helpers, unit-tested.

export const SITE_ADAPTER = "geo_cdse"
export const SITE_RECIPE = "site_watch"

/** Lengths of a side, km. A pixel is 10 m on the ground, and the model sees about 1000 across. */
export const SIDES_KM = [1, 2, 5, 10, 20] as const

/** Scenes with more cloud than this aren't looked at. It counts the whole scene, 110 km across, so a
 * place can be clear in one that is half covered. */
const MAX_CLOUD = 60
/** Sentinel-2 passes at most about once a day, in the far north. */
const STARTS_A_DAY = 4

const DEGREE_KM = 111.32
/** The pictures end near 85°. */
const MAX_LAT = 84

/** The square around a point as west, south, east, north; null where no picture can be drawn. */
export function squareAround(
  [lon, lat]: [number, number],
  km: number
): Bbox | null {
  if (Math.abs(lat) > MAX_LAT) return null
  const north = km / 2 / DEGREE_KM
  const east = north / Math.cos((lat * Math.PI) / 180)
  if (lon - east < -180 || lon + east > 180) return null
  const round = (v: number) => +v.toFixed(5)
  return [
    round(lon - east),
    round(lat - north),
    round(lon + east),
    round(lat + north),
  ]
}

export type Site = { monitor: MonitorOut; bbox: Bbox }

/** The case's monitors on satellite pictures of a box. */
export function sitesOf(monitors: MonitorOut[], caseId: string): Site[] {
  return monitors.flatMap((monitor) => {
    const { bbox } = monitor.input
    return monitor.case_id === caseId &&
      monitor.adapter === SITE_ADAPTER &&
      Array.isArray(bbox) &&
      bbox.length === 4
      ? [{ monitor, bbox: bbox as Bbox }]
      : []
  })
}

export const siteKey = (site: Site) => `site:${site.monitor.id}`

export function boxFeature(
  [w, s, e, n]: Bbox,
  properties: Record<string, unknown>
): Feature {
  return {
    type: "Feature",
    geometry: {
      type: "Polygon",
      coordinates: [
        [
          [w, s],
          [e, s],
          [e, n],
          [w, n],
          [w, s],
        ],
      ],
    },
    properties,
  }
}

export function siteFeatures(
  sites: Site[],
  selected: string | null,
  colors: { area: string; selected: string }
): Feature[] {
  return sites.map((site) => {
    const key = siteKey(site)
    const active = site.monitor.active
    return boxFeature(site.bbox, {
      key,
      color: key === selected ? colors.selected : colors.area,
      fillOpacity: active ? 0.05 : 0,
      lineWidth: key === selected ? 2.5 : 1.5,
      lineOpacity: active ? 0.9 : 0.45,
    })
  })
}

export const siteMonitor = (
  caseId: string,
  name: string,
  bbox: Bbox,
  every_s: number
) => ({
  case_id: caseId,
  name,
  adapter: SITE_ADAPTER,
  input: { bbox, satellite: "sentinel-2", max_cloud: MAX_CLOUD },
  every_s,
})

/** The rule that has each new picture compared. `usd` is what one comparison may cost. */
export const siteRule = (
  caseId: string,
  name: string,
  bbox: Bbox,
  monitorId: string,
  usd: number
): RuleIn => ({
  case_id: caseId,
  name,
  monitor_id: monitorId,
  changes: ["new"],
  action: "recipe",
  recipe: SITE_RECIPE,
  input: { bbox, style: "true_color" },
  take: { taken_at: "values.acquired_at" },
  run_usd: usd,
  day_starts: STARTS_A_DAY,
  day_usd: STARTS_A_DAY * usd,
})
