import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import type * as maplibregl from "maplibre-gl"

import { getMapConfigOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { JobOut } from "@/api/gen/types.gen"
import { Segmented } from "@/components/segmented"
import { Label } from "@/components/ui/label"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { JobCard } from "@/features/jobs/jobs-page"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { evidenceUrl } from "@/features/search/model"
import { useJobResults } from "@/features/search/use-job-results"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { MapView } from "./map-view"
import {
  formatArea,
  matchKey,
  overheadOverlay,
  overheadSearch,
  overheadTitle,
  type OverheadColors,
  type OverheadLayer,
  type OverheadMatch,
  type OverheadSearch,
} from "./overhead"

// One overhead search (GEO-027): the heat layer on the map and the best places beside it.

// The colours are drawn into the picture, so the legend uses the same ones in both themes
// (`RAMP` in adapters/heimdall-adapter-geo-embed/src/render.rs).
const RAMP =
  "linear-gradient(to right, rgb(255 237 160 / 0.25), rgb(254 191 90 / 0.41), rgb(252 130 58 / 0.58), rgb(227 50 36 / 0.74), rgb(150 0 40 / 0.9))"

function readColors(): OverheadColors {
  return {
    match: token("--primary", "#3d66d6"),
    patch: token("--foreground", "#1f2933"),
    ring: token("--canvas", "#fcfcfc"),
  }
}

export function OverheadView({ job }: { job: JobOut }) {
  const live = useJobEvents(job.id, job.case_id, !TERMINAL_JOB.has(job.status))
  const results = useJobResults(job.id, live)
  const search = React.useMemo(
    () => overheadSearch(results.data ?? []),
    [results.data]
  )
  return (
    <div className="flex flex-col gap-5">
      {search ? (
        <OverheadMap
          key={search.layer.heat_sha256}
          search={search}
          caseId={job.case_id}
        />
      ) : null}
      <JobCard job={job} caseId={job.case_id} defaultOpen={!search} />
    </div>
  )
}

function OverheadMap({
  search,
  caseId,
}: {
  search: OverheadSearch
  caseId: string
}) {
  const { layer, matches } = search
  const config = useQuery(getMapConfigOptions())
  const cfg = config.data
  const [chosen, setChosen] = React.useState<string | null>(null)
  const [heat, setHeat] = React.useState(true)
  const [selected, setSelected] = React.useState<string | null>(null)
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  const map = React.useRef<maplibregl.Map | null>(null)
  const overlay = React.useMemo(
    () => overheadOverlay(search, selected, colors),
    [search, selected, colors]
  )

  const backgrounds = [
    ...(cfg?.basemap ? [{ value: "basemap", label: "Map" }] : []),
    ...(cfg?.imagery ?? []).map((s) => ({ value: s.name, label: s.title })),
  ]
  const background = chosen ?? backgrounds[0]?.value ?? "basemap"
  const [topLeft, , bottomRight] = layer.corners

  const show = (m: OverheadMatch) => {
    setSelected(matchKey(m))
    map.current?.easeTo({
      center: [m.longitude, m.latitude],
      zoom: Math.max(map.current.getZoom(), 13),
    })
  }

  return (
    <div className="flex flex-wrap items-stretch gap-5">
      <div className="flex min-w-0 flex-[2_1_560px] flex-col gap-2">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Switch id="heat-layer" checked={heat} onCheckedChange={setHeat} />
            <Label htmlFor="heat-layer">Heat layer</Label>
          </div>
          {backgrounds.length > 1 ? (
            <Segmented
              label="Map layer"
              value={background}
              options={backgrounds}
              onChange={setChosen}
            />
          ) : null}
        </div>
        <div className="relative h-[calc(100svh-20rem)] min-h-[24rem] overflow-hidden rounded-xl border bg-card md:h-[calc(100svh-14rem)]">
          {cfg ? (
            <MapView
              config={cfg}
              imagery={background === "basemap" ? null : background}
              overlay={overlay}
              picture={
                heat
                  ? {
                      url: evidenceUrl(layer.heat_sha256, caseId),
                      corners: layer.corners,
                    }
                  : null
              }
              onMapClick={(click) => {
                const key = click.features.find(
                  (f) => typeof f.key === "string"
                )?.key
                setSelected(typeof key === "string" ? key : null)
              }}
              onReady={(m) => {
                map.current = m
                m.fitBounds(
                  [
                    [topLeft[0], bottomRight[1]],
                    [bottomRight[0], topLeft[1]],
                  ],
                  { padding: 40, animate: false }
                )
              }}
            />
          ) : config.isError ? (
            <p className="p-4 text-base text-destructive">
              Couldn't load the map settings.
            </p>
          ) : (
            <Skeleton className="size-full" />
          )}
        </div>
        <p className="text-xs text-muted-foreground">{layer.attribution}</p>
      </div>
      <aside
        aria-label="Best places"
        className="flex max-h-[calc(100svh-14rem)] min-h-[24rem] min-w-0 flex-[1_1_320px] flex-col gap-4 overflow-y-auto rounded-xl border bg-card px-5 py-4 md:max-h-[calc(100svh-10.5rem)]"
      >
        <h3 className="font-semibold">{overheadTitle(layer)}</h3>
        <Scale layer={layer} />
        <Matches matches={matches} selected={selected} onShow={show} />
        <p className="text-sm text-muted-foreground">
          Squares of {layer.size_m.toLocaleString("en")} m were compared, in
          steps of {layer.resolution_m} m.
          {layer.covered_pct < 99
            ? ` Only ${layer.covered_pct}% of the area has data.`
            : ""}{" "}
          Looking alike from above is a lead to check, not proof.
        </p>
        <EvidenceLink
          caseId={caseId}
          sha256={layer.heat_sha256}
          className="w-fit text-sm text-accent-foreground hover:underline"
        >
          Heat layer in Evidence
        </EvidenceLink>
      </aside>
    </div>
  )
}

function Scale({ layer }: { layer: OverheadLayer }) {
  const [low, high] = layer.scale
  return (
    <div className="flex flex-col gap-1 text-sm text-muted-foreground">
      <div
        aria-hidden="true"
        className="h-2.5 rounded-sm border"
        style={{ background: RAMP }}
      />
      <div className="flex justify-between tabular-nums">
        <span>{low.toFixed(2)}</span>
        <span>{high.toFixed(2)}</span>
      </div>
      <p>
        {layer.mode === "change"
          ? "0 looks the same in both years; higher has changed more."
          : "1 looks the same as the patch; 0 is unrelated."}{" "}
        Half of the area scores below {layer.median.toFixed(2)}.
      </p>
    </div>
  )
}

function Matches({
  matches,
  selected,
  onShow,
}: {
  matches: OverheadMatch[]
  selected: string | null
  onShow: (m: OverheadMatch) => void
}) {
  if (!matches.length)
    return (
      <p className="text-sm text-muted-foreground">
        No place stands out from the rest of the area.
      </p>
    )
  return (
    <ol className="flex flex-col gap-1.5">
      {matches.map((m) => {
        const on = selected === matchKey(m)
        return (
          <li key={m.rank}>
            <button
              type="button"
              aria-pressed={on}
              onClick={() => onShow(m)}
              className={cn(
                "flex w-full items-baseline gap-2.5 rounded-lg border p-2.5 text-left",
                on && "border-primary bg-selection"
              )}
            >
              <span className="text-muted-foreground tabular-nums">
                {m.rank}
              </span>
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="font-mono text-xs tabular-nums">
                  {m.latitude.toFixed(5)}, {m.longitude.toFixed(5)}
                </span>
                <span className="text-sm text-muted-foreground">
                  {formatArea(m.area_km2)}
                </span>
              </span>
              <span className="font-medium tabular-nums">
                {m.score.toFixed(2)}
              </span>
            </button>
          </li>
        )
      })}
    </ol>
  )
}
