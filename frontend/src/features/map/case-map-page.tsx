import * as React from "react"
import { useQueries, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type { Feature, FeatureCollection } from "geojson"
import type * as maplibregl from "maplibre-gl"

import {
  getEntityOptions,
  getTimelineOptions,
  jobResultsOptions,
  listEntitiesOptions,
  listInvestigationsOptions,
  listJobsOptions,
  listMonitorsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { MarkShape } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import {
  boundsOf,
  formatLatLon,
  parsePoint,
  polygonOf,
  type LngLat,
} from "@/features/geolocate/model"
import { InvestigationMark } from "@/features/geolocate/parts"
import { NearbyLink } from "@/features/nearby/nearby-link"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import { setOf } from "@/features/explore/model"
import { shortHash } from "@/lib/format"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import {
  boundsOfPoints,
  caseOverlay,
  confirmedLocation,
  conflictJobIds,
  conflictKey,
  conflictPlaces,
  conflictsDuring,
  evidenceGps,
  GEOLOCATION_SCHEMA,
  gpsKey,
  graphPlace,
  locationKey,
  locationTimes,
  mediaTimes,
  metadataJobIds,
  PLACE_SCHEMATA,
  placeKey,
  type CaseMapColors,
} from "./case-map"
import { ConflictSection } from "./conflict-section"
import { MapView, type MapClick, type ViewBounds } from "./map-view"
import {
  areaFeatures,
  lastFix,
  legs,
  moverFeatures,
  trackFeatures,
  watchedKey,
  watchName,
  type Keeping,
  type MoverColors,
  type MoverKind,
  type Track,
} from "./movers"
import { draftBox, SiteSection, type SiteDraft } from "./site-section"
import { boxFeature, siteFeatures, siteKey, sitesOf } from "./site-watch"
import { TimeBar, type Lane } from "./time-bar"
import {
  canBeFrom,
  daySpan,
  LAST,
  type Span,
  type TimeWindow,
} from "./time-window"
import { TrackingSection } from "./tracking-section"
import { useMovers } from "./use-movers"
import { fallbackImagery, hasStreets } from "./style"
import { useMapConfig } from "./use-map-config"

// The case Map tab (GEO-003): the locations the operator confirmed in the geolocation workbench,
// read from the graph, other entities with coordinates, the GPS positions files carry in their own
// metadata (MV-007), the news reports of conflict events the case searched for (GEO-006), and what
// the collector heard of aircraft and ships (GEO-001, GEO-002). The time slider under it shows one stretch of time, up
// to a moment in it. Everything the case holds on the map is also in the list.

/** Entities asked for their coordinates, each with a request of its own. */
const MAX_PLACES = 50

function readColors(): CaseMapColors & MoverColors & { draft: string } {
  return {
    confirmed: token("--success", "#1f6b45"),
    place: token("--chart-5", "#56616d"),
    gps: token("--primary", "#3d66d6"),
    conflict: token("--chart-3", "#1f8f86"),
    ring: token("--canvas", "#fcfcfc"),
    aircraft: token("--foreground", "#1f2933"),
    vessel: token("--chart-2", "#b9772a"),
    selected: token("--primary", "#3d66d6"),
    area: token("--muted-foreground", "#5f6b7a"),
    draft: token("--foreground", "#1f2933"),
  }
}

const coords = (lat: number, lon: number) =>
  `${lat.toFixed(5)}, ${lon.toFixed(5)}`

export function CaseMapPage({ caseId }: { caseId: string }) {
  const path = { case_id: caseId }
  const config = useMapConfig()
  const entities = useQuery(
    listEntitiesOptions({ path, query: { schema: [GEOLOCATION_SCHEMA] } })
  )
  const details = useQueries({
    queries: (entities.data?.items ?? []).map((e) =>
      getEntityOptions({ path: { entity_id: e.id } })
    ),
  })
  const placeEntities = useQuery(
    listEntitiesOptions({
      path,
      query: { schema: PLACE_SCHEMATA, limit: MAX_PLACES },
    })
  )
  const placeDetails = useQueries({
    queries: (placeEntities.data?.items ?? []).map((e) =>
      getEntityOptions({ path: { entity_id: e.id } })
    ),
  })
  const timeline = useQuery(getTimelineOptions({ path }))
  const jobs = useQuery(listJobsOptions({ path, query: { limit: 200 } }))
  const metadata = useQueries({
    queries: metadataJobIds(jobs.data?.items ?? []).map((job_id) =>
      jobResultsOptions({ path: { job_id } })
    ),
  })
  const conflictSearches = useQueries({
    queries: conflictJobIds(jobs.data?.items ?? []).map((job_id) =>
      jobResultsOptions({ path: { job_id } })
    ),
  })
  const investigations = useQuery(listInvestigationsOptions({ path }))
  const monitors = useQuery(listMonitorsOptions())

  const locations = details.flatMap((d) => {
    const l = d.data ? confirmedLocation(d.data) : null
    return l ? [l] : []
  })
  const places = placeDetails.flatMap((d) => {
    const p = d.data ? graphPlace(d.data) : null
    return p ? [p] : []
  })
  const gps = evidenceGps(metadata.flatMap((m) => m.data ?? []))
  const conflicts = conflictPlaces(
    conflictSearches.flatMap((c) => c.data ?? [])
  )
  const loading =
    entities.isPending ||
    placeEntities.isPending ||
    placeDetails.some((d) => d.isPending) ||
    jobs.isPending ||
    details.some((d) => d.isPending) ||
    metadata.some((m) => m.isPending) ||
    conflictSearches.some((c) => c.isPending)

  const [selected, setSelected] = React.useState<string | null>(null)
  const [showConflicts, setShowConflicts] = React.useState(true)
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  const map = React.useRef<maplibregl.Map | null>(null)

  const [time, setTime] = React.useState<TimeWindow | null>(null)
  const [view, setView] = React.useState<ViewBounds | null>(null)
  const [shown, setShown] = React.useState({ aircraft: true, vessel: true })
  const [corners, setCorners] = React.useState<string | null>(null)
  const [site, setSite] = React.useState<SiteDraft | null>(null)
  // A point of the map with nothing on it, to ask what else was there (GEO-030).
  const [spot, setSpot] = React.useState<LngLat | null>(null)
  const movers = useMovers({
    caseId,
    view,
    time,
    selected,
    shown,
  })

  // What can't be from the time shown leaves the map; the list says so and keeps it.
  const times = mediaTimes(timeline.data?.items ?? [])
  const cases = investigations.data?.items ?? []
  const timesOf = (l: (typeof locations)[number]) =>
    locationTimes(l, cases, times)
  const locationNow = (l: (typeof locations)[number]) =>
    canBeFrom(timesOf(l), time)
  const gpsNow = (g: (typeof gps)[number]) =>
    canBeFrom(times.get(g.sha256) ?? [], time)
  const conflictsNow = conflictsDuring(conflicts, time)
  const onMap = [
    locations.filter(locationNow),
    gps.filter(gpsNow),
    showConflicts ? conflictsNow : [],
    places,
  ] as const
  const overlayKey = JSON.stringify([onMap, selected, colors])
  const held = React.useMemo(
    () => caseOverlay(...onMap, selected, colors),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the lists are rebuilt each render; the key says when they change
    [overlayKey]
  )
  const { aircraft, vessel, keeping } = movers
  const areas = movers.areas.data?.items
  const watched = movers.watches.data?.items
  const monitorList = monitors.data?.items
  const sites = React.useMemo(
    () => (monitorList ? sitesOf(monitorList, caseId) : undefined),
    [monitorList, caseId]
  )
  const overlay = React.useMemo<FeatureCollection>(() => {
    const named = new Map(
      (watched ?? []).flatMap((w) => {
        const key = watchedKey(w)
        return key ? [[key, watchName(w)] as const] : []
      })
    )
    const tracks = [
      ...(shown.vessel ? vessel.tracks : []),
      ...(shown.aircraft ? aircraft.tracks : []),
    ]
    const now = [
      ...(shown.vessel ? vessel.movers : []),
      ...(shown.aircraft ? aircraft.movers : []),
    ]
    return {
      type: "FeatureCollection",
      features: [
        ...areaFeatures(areas ?? [], colors),
        ...siteFeatures(sites ?? [], selected, colors),
        ...(site ? siteDraftFeatures(site, colors.draft) : []),
        ...(corners === null ? [] : draftFeatures(corners, colors.draft)),
        ...trackFeatures(tracks, time, selected, colors, keeping),
        ...moverFeatures(now, named, selected, colors),
        ...held.features,
        ...(spot ? [spotFeature(spot, colors.draft)] : []),
      ],
    }
  }, [
    areas,
    sites,
    site,
    watched,
    colors,
    corners,
    shown,
    aircraft.tracks,
    aircraft.movers,
    vessel.tracks,
    vessel.movers,
    time,
    selected,
    keeping,
    held,
    spot,
  ])

  const laneKey = JSON.stringify([
    conflicts.flatMap((p) => p.reports.map((r) => r.date)),
    [...locations.map(timesOf), ...gps.map((g) => times.get(g.sha256) ?? [])],
  ])
  const lanes = useLanes(laneKey, aircraft.tracks, vessel.tracks, keeping)

  const latest = React.useRef({ points: [] as Spot[] })
  React.useEffect(() => {
    const points: Spot[] = [
      ...locations,
      ...gps,
      ...conflicts,
      ...places,
      ...(areas ?? []).flatMap((a) => cornersOf(boundsOf(a.geometry))),
      ...(sites ?? []).flatMap((s) => cornersOf(s.bbox)),
    ]
    // A case that only follows aircraft or ships opens where they were heard last.
    latest.current = {
      points: points.length
        ? points
        : lastSpots([...aircraft.tracks, ...vessel.tracks]),
    }
  })
  const fitAll = React.useCallback((m: maplibregl.Map) => {
    const b = boundsOfPoints(latest.current.points)
    if (!b) return
    m.fitBounds(
      [
        [b[0], b[1]],
        [b[2], b[3]],
      ],
      { padding: 80, maxZoom: 12, animate: false }
    )
  }, [])
  // Fit once everything is in, whichever of the map and the data arrives first, and again when the
  // case gets another point. A new area, aircraft or ship leaves the map where the operator put it.
  const pointCount =
    locations.length + gps.length + conflicts.length + places.length
  const ready =
    !loading &&
    !movers.areas.isPending &&
    !monitors.isPending &&
    !movers.watches.isPending &&
    !aircraft.tracksPending &&
    !vessel.tracksPending
  const fittedAt = React.useRef(-1)
  React.useEffect(() => {
    if (!ready || !map.current || fittedAt.current === pointCount) return
    fittedAt.current = pointCount
    fitAll(map.current)
  }, [ready, pointCount, fitAll])

  const show = (key: string, lat: number, lon: number, zoom = 10) => {
    setSelected(key)
    setSpot(null)
    map.current?.easeTo({
      center: [lon, lat],
      zoom: Math.max(map.current.getZoom(), zoom),
    })
  }
  const showArea = ([w, s, e, n]: ViewBounds) =>
    map.current?.fitBounds(
      [
        [w, s],
        [e, n],
      ],
      { padding: 60 }
    )
  /** The form for a watched place, on what is selected when that is a place. */
  const startSite = () => {
    const spots = [
      ...locations.map((l) => ({ ...l, key: locationKey(l) })),
      ...places.map((p) => ({ ...p, key: placeKey(p) })),
      ...gps.map((g) => ({ ...g, key: gpsKey(g), name: "" })),
    ]
    const spot = spots.find((s) => s.key === selected)
    setCorners(null)
    setSite({
      name: spot?.name ?? "",
      at: spot ? formatLatLon([spot.longitude, spot.latitude]) : "",
      km: 5,
    })
  }
  const onMapClick = (click: MapClick) => {
    if (site) {
      const at = formatLatLon([click.lng, click.lat])
      setSite((draft) => draft && { ...draft, at })
      return
    }
    if (corners !== null) {
      const corner = formatLatLon([click.lng, click.lat])
      // From the newest text: a second click can come before the screen is drawn again.
      setCorners((text) => [text?.trim(), corner].filter(Boolean).join("\n"))
      return
    }
    const key = click.features.find((f) => typeof f.key === "string")?.key
    setSelected(typeof key === "string" ? key : null)
    setSpot(click.features.length ? null : [click.lng, click.lat])
  }

  const cfg = config.data
  const hasMap = Boolean(cfg && (hasStreets(cfg) || cfg.imagery.length))
  const nothing =
    ready &&
    pointCount === 0 &&
    !cases.length &&
    !areas?.length &&
    !sites?.length &&
    !watched?.length

  return (
    // As high as the window leaves: the case header (3rem) and the padding (3.5rem) are taken off.
    <div className="flex flex-wrap items-stretch gap-5">
      <div className="flex h-[calc(100svh-16rem)] min-h-[30rem] min-w-0 flex-[2_1_560px] flex-col overflow-hidden rounded-xl border bg-card md:h-[calc(100svh-6.5rem)]">
        <div className="relative min-h-0 flex-1">
          {cfg ? (
            <MapView
              config={cfg}
              imagery={fallbackImagery(cfg)}
              overlay={overlay}
              cursor={corners === null && !site ? undefined : "crosshair"}
              onMapClick={onMapClick}
              onViewChange={setView}
              onReady={(m) => {
                map.current = m
                fitAll(m)
              }}
            />
          ) : config.isError ? (
            <p className="p-4 text-base text-destructive">
              Couldn't load the map settings.
            </p>
          ) : (
            <Skeleton className="size-full" />
          )}
          {cfg && !hasMap ? (
            <p className="pointer-events-none absolute top-3 right-14 left-3 rounded-md border bg-card/95 px-3 py-2 text-sm text-muted-foreground">
              No basemap yet, so the points sit on a blank map. Fetch it once on
              the server with{" "}
              <code className="font-mono text-foreground">
                heimdall map fetch-basemap
              </code>
              .
            </p>
          ) : null}
          {spot ? (
            <SpotBar
              // The last 24 hours are those before this click.
              key={spot.join(" ")}
              caseId={caseId}
              point={spot}
              time={time}
              onClose={() => setSpot(null)}
            />
          ) : null}
        </div>
        <TimeBar
          time={time}
          onTimeChange={setTime}
          lanes={lanes}
          waiting={
            (shown.aircraft && aircraft.fetching) ||
            (shown.vessel && vessel.fetching)
          }
        />
      </div>
      <aside
        aria-label="On this map"
        className="flex max-h-[calc(100svh-16rem)] min-h-[30rem] min-w-0 flex-[1_1_320px] flex-col gap-5 overflow-y-auto rounded-xl border bg-card px-5 py-4 md:max-h-[calc(100svh-6.5rem)]"
      >
        {nothing ? (
          <section
            aria-labelledby="map-nothing"
            className="flex flex-col gap-2"
          >
            <h2 id="map-nothing" className="font-semibold">
              Nothing of the case is on the map yet
            </h2>
            <p className="text-text-secondary">
              Open an image or a video frame in Evidence and choose Geolocate. A
              location you confirm shows here, and so does the GPS position a
              file carries in its metadata. News reports of conflict events show
              after a job with Conflict events in the news (GDELT). Aircraft and
              ships show once you watch one or draw an area. Any place can be
              watched for changes on satellite pictures.
            </p>
            <Link
              to="/cases/$caseId/evidence"
              params={{ caseId }}
              className="w-fit text-accent-foreground hover:underline"
            >
              Go to Evidence
            </Link>
          </section>
        ) : null}
        {locations.length + places.length > 0 ? (
          <div>
            <AddToDossier
              caseId={caseId}
              block={{ kind: "map", set: setOf({}, caseId) }}
            />
          </div>
        ) : null}
        {nothing ? null : (
          <>
            <section
              aria-labelledby="map-confirmed"
              className="flex flex-col gap-2"
            >
              <h2
                id="map-confirmed"
                className="flex items-center gap-2 font-semibold"
              >
                <MarkShape state="checked" />
                Confirmed locations
              </h2>
              {loading ? (
                <Skeleton className="h-10 w-full" />
              ) : locations.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  None yet. Confirm a candidate in a geolocation investigation.
                </p>
              ) : (
                <ul className="flex flex-col gap-1.5">
                  {locations.map((l) => {
                    const key = locationKey(l)
                    return (
                      <li
                        key={key}
                        className={cn(
                          "flex flex-col gap-1 rounded-lg border p-2.5",
                          selected === key && "border-primary bg-selection"
                        )}
                      >
                        <button
                          type="button"
                          aria-pressed={selected === key}
                          onClick={() => show(key, l.latitude, l.longitude)}
                          className="flex flex-col items-start rounded-sm text-left"
                        >
                          <span className="font-medium break-words">
                            {l.name}
                          </span>
                          <span className="font-mono text-xs text-text-secondary tabular-nums">
                            {coords(l.latitude, l.longitude)}
                            {l.accuracyM
                              ? `, good to ${Math.round(l.accuracyM).toLocaleString("en")} m`
                              : ""}
                          </span>
                        </button>
                        <OtherTime off={!locationNow(l)} />
                        <span className="flex flex-wrap gap-x-3 text-sm">
                          {l.investigationId ? (
                            <Link
                              to="/cases/$caseId/geolocate/$investigationId"
                              params={{
                                caseId,
                                investigationId: l.investigationId,
                              }}
                              className="text-accent-foreground hover:underline"
                            >
                              Investigation
                            </Link>
                          ) : null}
                          <Link
                            to="/cases/$caseId/graph"
                            params={{ caseId }}
                            search={{ root: l.entityId }}
                            className="text-accent-foreground hover:underline"
                          >
                            Graph
                          </Link>
                          <NearbyLink
                            caseId={caseId}
                            point={[l.longitude, l.latitude]}
                            spans={timesOf(l)}
                            name={l.name}
                          />
                          {l.method ? (
                            <span className="text-muted-foreground">
                              {l.method}
                            </span>
                          ) : null}
                        </span>
                      </li>
                    )
                  })}
                </ul>
              )}
            </section>
            <section aria-labelledby="map-gps" className="flex flex-col gap-2">
              <h2
                id="map-gps"
                className="flex items-center gap-2 font-semibold"
              >
                <Swatch className="bg-primary" />
                GPS in file metadata
              </h2>
              <p className="text-sm text-muted-foreground">
                What the files say about themselves. Metadata can be wrong or
                edited; it is not a confirmed location.
              </p>
              {loading ? (
                <Skeleton className="h-10 w-full" />
              ) : gps.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No file checked for metadata so far has a GPS position.
                </p>
              ) : (
                <ul className="flex flex-col gap-1.5">
                  {gps.map((g) => {
                    const key = gpsKey(g)
                    return (
                      <li
                        key={key}
                        className={cn(
                          "flex flex-col gap-1 rounded-lg border p-2.5",
                          selected === key && "border-primary bg-selection"
                        )}
                      >
                        <button
                          type="button"
                          aria-pressed={selected === key}
                          onClick={() => show(key, g.latitude, g.longitude)}
                          className="flex flex-col items-start rounded-sm text-left"
                        >
                          <span className="font-mono text-xs">
                            {shortHash(g.sha256)}
                          </span>
                          <span className="font-mono text-xs text-text-secondary tabular-nums">
                            {coords(g.latitude, g.longitude)}
                          </span>
                        </button>
                        <OtherTime off={!gpsNow(g)} />
                        <span className="flex flex-wrap gap-x-3 text-sm">
                          <EvidenceLink
                            caseId={caseId}
                            sha256={g.sha256}
                            className="text-accent-foreground hover:underline"
                          >
                            Evidence
                          </EvidenceLink>
                          <NearbyLink
                            caseId={caseId}
                            point={[g.longitude, g.latitude]}
                            spans={times.get(g.sha256)}
                          />
                        </span>
                      </li>
                    )
                  })}
                </ul>
              )}
            </section>
          </>
        )}
        {places.length > 0 ? (
          <section aria-labelledby="map-places" className="flex flex-col gap-2">
            <h2
              id="map-places"
              className="flex items-center gap-2 font-semibold"
            >
              <Swatch className="bg-chart-5" />
              Places in the graph
            </h2>
            <ul className="flex flex-col gap-1.5">
              {places.map((p) => {
                const key = placeKey(p)
                return (
                  <li
                    key={key}
                    className={cn(
                      "flex flex-col gap-1 rounded-lg border p-2.5",
                      selected === key && "border-primary bg-selection"
                    )}
                  >
                    <button
                      type="button"
                      aria-pressed={selected === key}
                      onClick={() => show(key, p.latitude, p.longitude)}
                      className="flex flex-col items-start rounded-sm text-left"
                    >
                      <span className="font-medium break-words">{p.name}</span>
                      <span className="font-mono text-xs text-text-secondary tabular-nums">
                        {coords(p.latitude, p.longitude)}
                      </span>
                    </button>
                    <span className="flex flex-wrap gap-x-3 text-sm">
                      <Link
                        to="/cases/$caseId/graph"
                        params={{ caseId }}
                        search={{ root: p.entityId }}
                        className="text-accent-foreground hover:underline"
                      >
                        Graph
                      </Link>
                      <NearbyLink
                        caseId={caseId}
                        point={[p.longitude, p.latitude]}
                        name={p.name}
                      />
                    </span>
                  </li>
                )
              })}
            </ul>
            {placeEntities.data?.items.length === MAX_PLACES ? (
              <p className="text-sm text-muted-foreground">
                Only the first {MAX_PLACES} addresses and properties were read.
              </p>
            ) : null}
          </section>
        ) : null}
        <SiteSection
          caseId={caseId}
          sites={sites}
          error={monitors.error}
          selected={selected}
          onSelect={(s) => {
            setSelected(siteKey(s))
            showArea(s.bbox)
          }}
          draft={site}
          onDraftChange={setSite}
          onStart={startSite}
        />
        <TrackingSection
          caseId={caseId}
          movers={movers}
          time={time}
          shown={shown}
          onShownChange={(kind: MoverKind, on) =>
            setShown((now) => ({ ...now, [kind]: on }))
          }
          selected={selected}
          onSelect={(key, at) =>
            at ? show(key, at.lat, at.lon, 6) : setSelected(key)
          }
          onShowArea={showArea}
          drawing={corners}
          onDrawingChange={(next) => {
            setSite(null)
            setCorners(next)
          }}
          view={view}
        />
        {conflicts.length > 0 ? (
          <ConflictSection
            places={conflictsNow}
            shown={showConflicts}
            onShownChange={setShowConflicts}
            selected={selected}
            onSelect={(p) => show(conflictKey(p), p.latitude, p.longitude)}
          />
        ) : null}
        {investigations.data?.items.length ? (
          <section
            aria-labelledby="map-investigations"
            className="flex flex-col gap-2"
          >
            <h2 id="map-investigations" className="font-semibold">
              Geolocation investigations
            </h2>
            <ul className="flex flex-col gap-1">
              {investigations.data.items.map((inv) => (
                <li key={inv.id} className="flex items-baseline gap-2">
                  <Link
                    to="/cases/$caseId/geolocate/$investigationId"
                    params={{ caseId, investigationId: inv.id }}
                    className="min-w-0 truncate text-accent-foreground hover:underline"
                  >
                    {inv.title ||
                      `Investigation on ${shortHash(inv.subject_sha256)}`}
                  </Link>
                  <InvestigationMark investigation={inv} />
                </li>
              ))}
            </ul>
          </section>
        ) : null}
      </aside>
    </div>
  )
}

/** A clicked point of the map, and the way to ask what else was there in the time the map shows. */
function SpotBar({
  caseId,
  point,
  time,
  onClose,
}: {
  caseId: string
  point: LngLat
  time: TimeWindow | null
  onClose: () => void
}) {
  // When it was clicked, for a map that shows now.
  const [now] = React.useState(Date.now)
  return (
    <div
      role="status"
      className="absolute bottom-10 left-3 flex flex-wrap items-center gap-x-3 gap-y-2 rounded-lg border bg-card px-3 py-2"
    >
      <span className="font-mono text-xs tabular-nums">
        {formatLatLon(point)}
      </span>
      <NearbyLink
        button
        caseId={caseId}
        point={point}
        spans={[
          time
            ? { start: time.from, end: time.to }
            : { start: now - LAST.day.ms, end: now },
        ]}
      />
      <Button size="sm" variant="ghost" onClick={onClose}>
        Close
      </Button>
    </div>
  )
}

const spotFeature = (point: LngLat, color: string): Feature => ({
  type: "Feature",
  geometry: { type: "Point", coordinates: point },
  properties: { color, radius: 4 },
})

/** Says of a listed point why the map leaves it out. */
function OtherTime({ off }: { off: boolean }) {
  return off ? (
    <span className="text-sm text-muted-foreground">
      Not on the map: it can't be from the time shown
    </span>
  ) : null
}

type Spot = { latitude: number; longitude: number }

const lastSpots = (tracks: Track[]): Spot[] =>
  tracks.flatMap((t) => {
    const fix = lastFix(t.fixes, Infinity)
    return fix ? [{ latitude: fix.lat, longitude: fix.lon }] : []
  })

const cornersOf = (b: ViewBounds | null): Spot[] =>
  b
    ? [
        { longitude: b[0], latitude: b[1] },
        { longitude: b[2], latitude: b[3] },
      ]
    : []

/** The lines over the slider. `key` holds the reports' days and the times of the pictures. */
function useLanes(
  key: string,
  aircraft: Track[],
  vessels: Track[],
  keeping: Keeping
): Lane[] {
  return React.useMemo(() => {
    const [dates, media] = JSON.parse(key) as [string[], Span[][]]
    const heard = (tracks: Track[]) =>
      tracks.flatMap((t) =>
        legs(t, keeping).map((leg) => ({
          start: leg[0].t,
          end: leg[leg.length - 1].t,
        }))
      )
    return [
      {
        name: "Aircraft",
        className: "bg-foreground",
        spans: heard(aircraft),
      },
      { name: "Ships", className: "bg-chart-2", spans: heard(vessels) },
      {
        name: "News reports",
        className: "bg-chart-3",
        spans: [...new Set(dates)].map(daySpan),
      },
      {
        name: "Pictures",
        className: "bg-primary",
        // One with an open side would fill the whole line and say little.
        spans: media.flat().filter((s) => s.start !== null && s.end !== null),
      },
    ]
  }, [key, aircraft, vessels, keeping])
}

/** The place being chosen: its middle, and the square around it. */
function siteDraftFeatures(draft: SiteDraft, color: string): Feature[] {
  const point = parsePoint(draft.at)
  const box = draftBox(draft)
  return [
    ...(box
      ? [boxFeature(box, { color, fillOpacity: 0.1, lineWidth: 2 })]
      : []),
    ...(point.ok
      ? [
          {
            type: "Feature" as const,
            geometry: { type: "Point" as const, coordinates: point.value },
            properties: { color, radius: 4 },
          },
        ]
      : []),
  ]
}

/** The area being drawn: its corners, and its outline from the second on. */
function draftFeatures(corners: string, color: string): Feature[] {
  const points = corners
    .split("\n")
    .map(parsePoint)
    .flatMap((p) => (p.ok ? [p.value] : []))
  return [
    ...(points.length > 1
      ? [
          {
            type: "Feature" as const,
            geometry: polygonOf(points),
            properties: { color, fillOpacity: 0.1, lineWidth: 2 },
          },
        ]
      : []),
    ...points.map((p) => ({
      type: "Feature" as const,
      geometry: { type: "Point" as const, coordinates: p },
      properties: { color, radius: 4 },
    })),
  ]
}

function Swatch({ className }: { className: string }) {
  return (
    <span
      aria-hidden="true"
      className={cn("size-2.5 shrink-0 rounded-full", className)}
    />
  )
}
