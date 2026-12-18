import * as React from "react"
import { useQueries, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type * as maplibregl from "maplibre-gl"

import {
  getEntityOptions,
  getMapConfigOptions,
  jobResultsOptions,
  listEntitiesOptions,
  listInvestigationsOptions,
  listJobsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { shortHash } from "@/lib/format"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import {
  boundsOfPoints,
  caseOverlay,
  confirmedLocation,
  evidenceGps,
  GEOLOCATION_SCHEMA,
  gpsKey,
  locationKey,
  metadataJobIds,
  type CaseMapColors,
} from "./case-map"
import { MapView, type MapClick } from "./map-view"

// The case Map tab (GEO-003 part, MG.8a): the locations the operator confirmed in the geolocation
// workbench, read from the graph, and the GPS positions files carry in their own metadata (MV-007).
// Tracks, events and the time slider come with M5. Everything on the map is also in the list.

const INVESTIGATION_STATUS: Record<string, string> = {
  open: "Open",
  running: "Agent running",
  waiting: "Waiting for you",
  confirmed: "Confirmed",
  closed: "Closed",
}

function readColors(): CaseMapColors {
  return {
    confirmed: token("--success", "#1f6b45"),
    gps: token("--primary", "#3d66d6"),
    ring: token("--canvas", "#fcfcfc"),
  }
}

const coords = (lat: number, lon: number) =>
  `${lat.toFixed(5)}, ${lon.toFixed(5)}`

export function CaseMapPage({ caseId }: { caseId: string }) {
  const path = { case_id: caseId }
  const config = useQuery(getMapConfigOptions())
  const entities = useQuery(
    listEntitiesOptions({ path, query: { schema: [GEOLOCATION_SCHEMA] } })
  )
  const details = useQueries({
    queries: (entities.data?.items ?? []).map((e) =>
      getEntityOptions({ path: { entity_id: e.id } })
    ),
  })
  const jobs = useQuery(listJobsOptions({ path, query: { limit: 200 } }))
  const metadata = useQueries({
    queries: metadataJobIds(jobs.data?.items ?? []).map((job_id) =>
      jobResultsOptions({ path: { job_id } })
    ),
  })
  const investigations = useQuery(listInvestigationsOptions({ path }))

  const locations = details.flatMap((d) => {
    const l = d.data ? confirmedLocation(d.data) : null
    return l ? [l] : []
  })
  const gps = evidenceGps(metadata.flatMap((m) => m.data ?? []))
  const loading =
    entities.isPending ||
    jobs.isPending ||
    details.some((d) => d.isPending) ||
    metadata.some((m) => m.isPending)

  const [selected, setSelected] = React.useState<string | null>(null)
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  const map = React.useRef<maplibregl.Map | null>(null)
  const overlayKey = JSON.stringify([locations, gps, selected, colors])
  const overlay = React.useMemo(
    () => caseOverlay(locations, gps, selected, colors),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the lists are rebuilt each render; the key says when they change
    [overlayKey]
  )

  const latest = React.useRef({ locations, gps })
  React.useEffect(() => {
    latest.current = { locations, gps }
  })
  const fitAll = React.useCallback((m: maplibregl.Map) => {
    const b = boundsOfPoints([
      ...latest.current.locations,
      ...latest.current.gps,
    ])
    if (!b) return
    m.fitBounds(
      [
        [b[0], b[1]],
        [b[2], b[3]],
      ],
      { padding: 80, maxZoom: 12, animate: false }
    )
  }, [])
  // Fit once the points are in, whichever of the map and the data arrives first.
  const pointCount = locations.length + gps.length
  React.useEffect(() => {
    if (!loading && pointCount > 0 && map.current) fitAll(map.current)
  }, [loading, pointCount, fitAll])

  const show = (key: string, lat: number, lon: number) => {
    setSelected(key)
    map.current?.easeTo({
      center: [lon, lat],
      zoom: Math.max(map.current.getZoom(), 10),
    })
  }
  const onMapClick = (click: MapClick) => {
    const key = click.features.find((f) => typeof f.key === "string")?.key
    setSelected(typeof key === "string" ? key : null)
  }

  const cfg = config.data
  const hasMap = Boolean(cfg && (cfg.basemap || cfg.imagery.length))
  const nothing =
    !loading && pointCount === 0 && !(investigations.data?.items.length ?? 0)

  if (nothing)
    return (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>Nothing to map yet</EmptyTitle>
          <EmptyDescription>
            Open an image or a video frame in Evidence and choose Geolocate. A
            location you confirm shows here, and so does the GPS position a file
            carries in its metadata.
          </EmptyDescription>
        </EmptyHeader>
        <Link
          to="/cases/$caseId/evidence"
          params={{ caseId }}
          className="text-accent-foreground hover:underline"
        >
          Go to Evidence
        </Link>
      </Empty>
    )

  return (
    <div className="flex flex-wrap items-stretch gap-5">
      <div className="relative h-[calc(100svh-16rem)] min-h-[24rem] min-w-0 flex-[2_1_560px] overflow-hidden rounded-xl border bg-card">
        {cfg ? (
          <MapView
            config={cfg}
            imagery={cfg.basemap ? null : (cfg.imagery[0]?.name ?? null)}
            overlay={overlay}
            onMapClick={onMapClick}
            onReady={(m) => {
              map.current = m
              fitAll(m)
            }}
          />
        ) : config.isError ? (
          <p className="p-4 text-sm text-destructive">
            Couldn't load the map settings.
          </p>
        ) : (
          <Skeleton className="size-full" />
        )}
        {cfg && !hasMap ? (
          <p className="pointer-events-none absolute top-3 right-14 left-3 rounded-md border bg-card/95 px-3 py-2 text-[13px] text-muted-foreground">
            No basemap yet, so the points sit on a blank map. Fetch it once on
            the server with{" "}
            <code className="font-mono text-foreground">
              heimdall map fetch-basemap
            </code>
            .
          </p>
        ) : null}
      </div>
      <aside
        aria-label="On this map"
        className="flex max-h-[calc(100svh-16rem)] min-h-[24rem] min-w-0 flex-[1_1_320px] flex-col gap-5 overflow-y-auto rounded-xl border bg-card px-5 py-4"
      >
        <section
          aria-labelledby="map-confirmed"
          className="flex flex-col gap-2"
        >
          <h2
            id="map-confirmed"
            className="flex items-center gap-2 font-semibold"
          >
            <Swatch className="bg-success" />
            Confirmed locations
          </h2>
          {loading ? (
            <Skeleton className="h-10 w-full" />
          ) : locations.length === 0 ? (
            <p className="text-[13.5px] text-muted-foreground">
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
                      <span className="font-medium break-words">{l.name}</span>
                      <span className="font-mono text-xs text-text-secondary tabular-nums">
                        {coords(l.latitude, l.longitude)}
                        {l.accuracyM
                          ? `, good to ${Math.round(l.accuracyM).toLocaleString("en")} m`
                          : ""}
                      </span>
                    </button>
                    <span className="flex flex-wrap gap-x-3 text-[13px]">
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
          <h2 id="map-gps" className="flex items-center gap-2 font-semibold">
            <Swatch className="bg-primary" />
            GPS in file metadata
          </h2>
          <p className="text-[13px] text-muted-foreground">
            What the files say about themselves. Metadata can be wrong or
            edited; it is not a confirmed location.
          </p>
          {loading ? (
            <Skeleton className="h-10 w-full" />
          ) : gps.length === 0 ? (
            <p className="text-[13.5px] text-muted-foreground">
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
                    <Link
                      to="/cases/$caseId/evidence"
                      params={{ caseId }}
                      search={{ sha: g.sha256 }}
                      className="w-fit text-[13px] text-accent-foreground hover:underline"
                    >
                      Evidence
                    </Link>
                  </li>
                )
              })}
            </ul>
          )}
        </section>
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
                  <span className="text-[13px] text-muted-foreground">
                    {INVESTIGATION_STATUS[inv.status] ?? inv.status}
                  </span>
                </li>
              ))}
            </ul>
          </section>
        ) : null}
      </aside>
    </div>
  )
}

function Swatch({ className }: { className: string }) {
  return (
    <span
      aria-hidden="true"
      className={cn("size-2.5 shrink-0 rounded-full", className)}
    />
  )
}
