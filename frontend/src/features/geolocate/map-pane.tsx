import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type * as maplibregl from "maplibre-gl"

import {
  addCandidateMutation,
  addClueMutation,
  getMapConfigOptions,
  rejectCandidateMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CandidateView,
  ClueView,
  InvestigationView,
  SolverSummary,
  StepView,
} from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Segmented } from "@/components/segmented"
import { StateMark } from "@/components/state-mark"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { MapView, type MapClick } from "@/features/map/map-view"
import { NearbyMediaLink } from "@/features/nearby/nearby-link"
import { readPreference, writePreference } from "@/lib/preferences"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { toolName } from "./agent"
import { ChronolocateButton } from "./chronolocate-button"
import { placeClues } from "./check"
import { ConfirmLocationDialog } from "./confirm-location"
import {
  LAYER_NAME,
  LAYERS,
  layerFeatures,
  pickedFrom,
  type LayerId,
  type Picked,
} from "./layers"
import {
  boundsOf,
  buildOverlay,
  candidateName,
  centreOf,
  circlePolygon,
  clueName,
  constraintName,
  eliminatedBy,
  evidenceUrl,
  formatDistance,
  formatLatLon,
  formatPoints,
  parseArea,
  isOut,
  markOf,
  leadOf,
  parsePoint,
  scoreParts,
  topScore,
  sortCandidates,
  type Draft,
  type LngLat,
  type OverlayColors,
} from "./model"
import {
  FromAgent,
  inputClass,
  PaneHeader,
  Pill,
  useGeointMutation,
} from "./parts"
import { useLayerSwitches, useMapLayers } from "./use-map-layers"

// The map pane (13 §8, §11): candidates with their state marks, the areas clues rule in or out, what
// the tools found as layers that switch on and off, the ranked shortlist, and the tools to add a
// candidate or an area by hand. A click on the map only fills the tool's form, so
// everything can also be typed; the list under the map names every candidate and its status.

type Tool = "select" | "candidate" | "area"
type AreaKind = "within" | "not_within"

const LAYER_PREF = "map.layer"

function readColors(): OverlayColors {
  return {
    notChecked: token("--ai", "#5b3fb0"),
    checked: token("--success", "#1f6b45"),
    ruledOut: token("--muted-foreground", "#5f6b7a"),
    draft: token("--foreground", "#1f2933"),
    ring: token("--canvas", "#fcfcfc"),
    // Not violet nor green: those are the state marks.
    space: token("--chart-5", "#56616d"),
    hits: token("--chart-3", "#2b8a7e"),
    sun: token("--chart-2", "#b9772a"),
    street: token("--foreground", "#1f2933"),
  }
}

function useOverlayColors(): OverlayColors {
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  return colors
}

export function MapPane({
  investigation,
  candidates,
  clues,
  selectedCandidateId,
  onSelectCandidate,
  onSelectClue,
  readOnly,
  steps,
  solver,
  toolTitles,
}: {
  investigation: InvestigationView
  candidates: CandidateView[]
  clues: ClueView[]
  selectedCandidateId: string | null
  onSelectCandidate: (id: string | null) => void
  onSelectClue: (id: string | null) => void
  readOnly: boolean
  steps: StepView[]
  solver: SolverSummary | null | undefined
  toolTitles: Record<string, string>
}) {
  const config = useQuery(getMapConfigOptions())
  const colors = useOverlayColors()
  const map = React.useRef<maplibregl.Map | null>(null)
  // The agent's first candidates bring the map to them; after that it stays where it is put.
  const fitted = React.useRef(false)
  React.useEffect(() => {
    if (!map.current || fitted.current) return
    if (!candidates.some((c) => c.origin === "ai")) return
    fitted.current = true
    fitAll(map.current, candidates)
  }, [candidates])
  const [tool, setTool] = React.useState<Tool>("select")
  const [layer, setLayer] = React.useState(
    () => readPreference(LAYER_PREF) ?? "basemap"
  )
  // What the open tool's form holds; the map draws it as it is typed or clicked.
  const [point, setPoint] = React.useState("")
  const [radius, setRadius] = React.useState("")
  const [corners, setCorners] = React.useState("")

  const parsedPoint = point.trim() ? parsePoint(point) : null
  const radiusM = Number(radius) > 0 ? Number(radius) : null
  const cornerPoints = React.useMemo(
    () =>
      corners
        .split("\n")
        .map((l) => parsePoint(l))
        .flatMap((p) => (p.ok ? [p.value] : [])),
    [corners]
  )
  const draft: Draft = React.useMemo(() => {
    if (tool === "candidate")
      return {
        tool,
        point: parsedPoint?.ok ? parsedPoint.value : null,
        radiusM,
      }
    if (tool === "area") return { tool, points: cornerPoints }
    return null
    // eslint-disable-next-line react-hooks/exhaustive-deps -- parsedPoint is derived from `point`
  }, [tool, point, radiusM, cornerPoints])
  const [layersOn, toggleLayer] = useLayerSwitches()
  const constrained = solver?.space.constrained ?? false
  const { sources, space } = useMapLayers(
    investigation.id,
    steps,
    solver?.digest,
    constrained,
    layersOn
  )
  const [picked, setPicked] = React.useState<Picked | null>(null)
  const overlay = React.useMemo(
    () =>
      buildOverlay(
        candidates,
        clues,
        selectedCandidateId,
        colors,
        draft,
        layerFeatures(sources, space, layersOn, colors)
      ),
    [
      candidates,
      clues,
      selectedCandidateId,
      colors,
      draft,
      sources,
      space,
      layersOn,
    ]
  )
  const layersWithData = LAYERS.filter((l) =>
    l === "space" ? constrained : sources.some((s) => s.layer === l)
  )

  const closeTool = () => {
    setTool("select")
    setPoint("")
    setRadius("")
    setCorners("")
  }
  const showOnMap = (c: CandidateView) => {
    const m = map.current
    const centre = centreOf(c.geom)
    if (!m || !centre) return
    // A point is shown with its uncertainty circle; an area with all of itself.
    const b = boundsOf(
      c.radius_m && (c.geom as { type?: string }).type === "Point"
        ? circlePolygon(centre, c.radius_m)
        : c.geom
    )
    if (!b || (b[0] === b[2] && b[1] === b[3]))
      m.easeTo({ center: centre, zoom: Math.max(m.getZoom(), 9) })
    else
      m.fitBounds(
        [
          [b[0], b[1]],
          [b[2], b[3]],
        ],
        { padding: 60, maxZoom: 14 }
      )
  }
  const select = (id: string | null) => {
    onSelectCandidate(id)
    const c = candidates.find((x) => x.id === id)
    if (c) showOnMap(c)
  }
  const onMapClick = (click: MapClick) => {
    const at: LngLat = [click.lng, click.lat]
    if (tool === "candidate") setPoint(formatLatLon(at))
    else if (tool === "area")
      setCorners((text) =>
        [text.trim(), formatLatLon(at)].filter(Boolean).join("\n")
      )
    else {
      const hit = click.features.find((f) => f.kind === "candidate")
      onSelectCandidate(hit ? String(hit.candidateId) : null)
      setPicked(hit ? null : pickedFrom(click.features))
    }
  }

  const cfg = config.data
  const imagery = cfg?.imagery.find((s) => s.name === layer)?.name ?? null
  const layers = cfg
    ? [
        ...(cfg.basemap ? [{ value: "basemap", label: "Map" }] : []),
        ...cfg.imagery.map((s) => ({ value: s.name, label: s.title })),
      ]
    : []
  const selected = candidates.find((c) => c.id === selectedCandidateId) ?? null

  return (
    <section aria-label="Map" className="flex min-h-0 flex-1 flex-col">
      <PaneHeader title="Map">
        {layers.length > 1 ? (
          <Segmented
            label="Map layer"
            value={imagery ?? "basemap"}
            options={layers}
            onChange={(value) => {
              setLayer(value)
              writePreference(LAYER_PREF, value)
            }}
          />
        ) : null}
        <div role="group" aria-label="Map tools" className="flex gap-1.5">
          <Button
            size="sm"
            variant={tool === "candidate" ? "default" : "outline"}
            aria-pressed={tool === "candidate"}
            disabled={readOnly}
            onClick={() =>
              tool === "candidate" ? closeTool() : setTool("candidate")
            }
          >
            Add candidate
          </Button>
          <Button
            size="sm"
            variant={tool === "area" ? "default" : "outline"}
            aria-pressed={tool === "area"}
            disabled={readOnly}
            onClick={() => (tool === "area" ? closeTool() : setTool("area"))}
          >
            Draw area
          </Button>
        </div>
      </PaneHeader>
      {tool === "candidate" ? (
        <CandidateForm
          investigationId={investigation.id}
          clues={clues}
          point={point}
          onPoint={setPoint}
          radius={radius}
          onRadius={setRadius}
          onDone={(c) => {
            closeTool()
            if (c) onSelectCandidate(c.id)
          }}
        />
      ) : null}
      {tool === "area" ? (
        <AreaForm
          investigationId={investigation.id}
          corners={corners}
          onCorners={setCorners}
          count={cornerPoints.length}
          onDone={(clue) => {
            closeTool()
            if (clue) onSelectClue(clue.id)
          }}
        />
      ) : null}
      <div className="relative min-h-48 flex-1">
        {cfg ? (
          <MapView
            config={cfg}
            imagery={cfg.basemap ? imagery : (imagery ?? cfg.imagery[0]?.name)}
            overlay={overlay}
            cursor={tool === "select" ? undefined : "crosshair"}
            onMapClick={onMapClick}
            onReady={(m) => {
              map.current = m
              fitted.current = candidates.length > 0
              fitAll(m, candidates)
            }}
          />
        ) : config.isError ? (
          <p className="p-4 text-base text-destructive">
            Couldn't load the map settings.
          </p>
        ) : (
          <Skeleton className="size-full" />
        )}
        {layersWithData.length ? (
          <LayerSwitches
            layers={layersWithData}
            on={layersOn}
            colors={colors}
            onToggle={toggleLayer}
          />
        ) : null}
        {picked ? (
          <PickedCard
            picked={picked}
            caseId={investigation.case_id}
            onClose={() => setPicked(null)}
          />
        ) : null}
        {cfg && !cfg.basemap && cfg.imagery.length === 0 ? (
          <p className="pointer-events-none absolute right-14 bottom-10 left-3 rounded-md border bg-card/95 px-3 py-2 text-xs text-muted-foreground">
            No basemap yet, so the map is blank. Fetch it once on the server
            with{" "}
            <code className="font-mono text-foreground">
              heimdall map fetch-basemap
            </code>
            . Candidates and areas still work.
          </p>
        ) : null}
      </div>
      <CandidateList
        investigation={investigation}
        candidates={candidates}
        clues={clues}
        selected={selected}
        onSelect={select}
        onSelectClue={onSelectClue}
        readOnly={readOnly}
        steps={steps}
        spaceLine={spaceLine(solver)}
        toolTitles={toolTitles}
      />
    </section>
  )
}

/** The space in a sentence: how much of the world the clues leave. */
function spaceLine(solver: SolverSummary | null | undefined): string | null {
  const space = solver?.space
  if (!space?.constrained) return null
  if (space.empty) return "The clues contradict each other: nowhere is left."
  const area =
    space.area_km2 != null
      ? `${Math.round(space.area_km2).toLocaleString("en")} km²`
      : "Part of the world"
  const n = space.country_count
  return `${area} left${n ? ` in ${n} ${n === 1 ? "country" : "countries"}` : ""}`
}

/** The layers that have something to show: the legend and the switches in one. */
function LayerSwitches({
  layers,
  on,
  colors,
  onToggle,
}: {
  layers: LayerId[]
  on: ReadonlySet<LayerId>
  colors: OverlayColors
  onToggle: (layer: LayerId) => void
}) {
  return (
    <div
      role="group"
      aria-label="Tool layers"
      className="absolute top-2.5 left-2.5 flex max-w-[calc(100%-4rem)] flex-wrap gap-1.5"
    >
      {layers.map((layer) => (
        <button
          key={layer}
          type="button"
          aria-pressed={on.has(layer)}
          onClick={() => onToggle(layer)}
          className={cn(
            "flex h-7 items-center gap-1.5 rounded-md border bg-card/95 px-2 text-xs font-medium",
            !on.has(layer) && "text-muted-foreground"
          )}
        >
          <span
            aria-hidden="true"
            className="size-2.5 rounded-full"
            style={{
              background: on.has(layer) ? colors[layer] : "transparent",
              boxShadow: `inset 0 0 0 1.5px ${colors[layer]}`,
            }}
          />
          {LAYER_NAME[layer]}
        </button>
      ))}
    </div>
  )
}

function PickedCard({
  picked,
  caseId,
  onClose,
}: {
  picked: Picked
  caseId: string
  onClose: () => void
}) {
  return (
    <aside
      aria-label="On the map"
      className="absolute right-2.5 bottom-9 flex max-w-72 flex-col gap-1.5 rounded-lg border bg-card p-2.5 text-sm shadow-sm"
    >
      {picked.sha256 ? (
        <Link
          to="/cases/$caseId/evidence"
          params={{ caseId }}
          search={{ sha: picked.sha256 }}
        >
          <img
            src={evidenceUrl(picked.sha256, caseId)}
            alt={`${picked.title}, open in Evidence`}
            className="max-h-40 w-full rounded-md bg-media object-contain"
          />
        </Link>
      ) : null}
      <span className="font-medium break-words">{picked.title}</span>
      {picked.detail ? (
        <span className="text-xs text-muted-foreground">{picked.detail}</span>
      ) : null}
      <div className="flex items-center gap-2">
        {picked.url ? (
          <a
            href={picked.url}
            target="_blank"
            rel="noreferrer"
            className="text-xs text-accent-foreground hover:underline"
          >
            Open the source
          </a>
        ) : null}
        <span className="flex-1" />
        <Button size="xs" variant="ghost" onClick={onClose}>
          Close
        </Button>
      </div>
    </aside>
  )
}

function fitAll(m: maplibregl.Map, candidates: CandidateView[]) {
  const live = candidates.filter(
    (c) => c.status === "confirmed" || c.status === "proposed"
  )
  const boxes = (live.length ? live : candidates)
    .map((c) => boundsOf(c.geom))
    .filter((b) => b !== null)
  if (!boxes.length) return
  const w = Math.min(...boxes.map((b) => b[0]))
  const s = Math.min(...boxes.map((b) => b[1]))
  const e = Math.max(...boxes.map((b) => b[2]))
  const n = Math.max(...boxes.map((b) => b[3]))
  m.fitBounds(
    [
      [w, s],
      [e, n],
    ],
    { padding: 80, maxZoom: 11, animate: false }
  )
}

function CandidateForm({
  investigationId,
  clues,
  point,
  onPoint,
  radius,
  onRadius,
  onDone,
}: {
  investigationId: string
  clues: ClueView[]
  point: string
  onPoint: (v: string) => void
  radius: string
  onRadius: (v: string) => void
  onDone: (candidate: CandidateView | null) => void
}) {
  const [name, setName] = React.useState("")
  const [supports, setSupports] = React.useState<string[]>([])
  const add = useGeointMutation(investigationId, addCandidateMutation(), onDone)
  const parsed = point.trim() ? parsePoint(point) : null
  const radiusValue = radius.trim() === "" ? null : Number(radius)
  const radiusBad =
    radiusValue !== null &&
    (!Number.isFinite(radiusValue) || radiusValue <= 0 || radiusValue > 5e6)
  const usable = clues.filter((c) => c.status !== "rejected")

  return (
    <form
      aria-label="New candidate"
      className="flex flex-col gap-2 border-b bg-card px-3 py-2.5"
      onSubmit={(e) => {
        e.preventDefault()
        if (!parsed?.ok || radiusBad) return
        add.mutate({
          path: { investigation_id: investigationId },
          body: {
            geom: { type: "Point", coordinates: parsed.value },
            radius_m: radiusValue,
            label: name.trim(),
            confidence: 1,
            supports,
          },
        })
      }}
    >
      <p className="text-xs text-muted-foreground">
        Click the map where you think this is, or type the coordinates.
      </p>
      <div className="grid grid-cols-[minmax(0,2fr)_minmax(0,1fr)_minmax(0,2fr)] gap-2">
        <label className="flex flex-col gap-1 text-xs font-medium">
          Latitude, longitude
          <input
            value={point}
            onChange={(e) => onPoint(e.target.value)}
            placeholder="48.85837, 2.29448"
            className={cn(inputClass, "font-mono tabular-nums")}
          />
        </label>
        <label className="flex flex-col gap-1 text-xs font-medium">
          Radius (m)
          <input
            inputMode="decimal"
            value={radius}
            onChange={(e) => onRadius(e.target.value)}
            placeholder="Optional"
            className={cn(inputClass, "font-mono tabular-nums")}
          />
        </label>
        <label className="flex flex-col gap-1 text-xs font-medium">
          Name
          <input
            value={name}
            maxLength={300}
            onChange={(e) => setName(e.target.value)}
            placeholder="Optional"
            className={inputClass}
          />
        </label>
      </div>
      {parsed && !parsed.ok ? (
        <p role="alert" className="text-xs text-destructive">
          {parsed.error}
        </p>
      ) : null}
      {radiusBad ? (
        <p role="alert" className="text-xs text-destructive">
          The radius is a number of metres above zero.
        </p>
      ) : null}
      {usable.length ? (
        <fieldset className="flex flex-col gap-1">
          <legend className="text-xs font-medium">Clues that support it</legend>
          <div className="flex max-h-20 flex-col gap-0.5 overflow-y-auto">
            {usable.map((clue) => (
              <label key={clue.id} className="flex items-center gap-2 text-xs">
                <input
                  type="checkbox"
                  checked={supports.includes(clue.id)}
                  onChange={(e) =>
                    setSupports((s) =>
                      e.target.checked
                        ? [...s, clue.id]
                        : s.filter((id) => id !== clue.id)
                    )
                  }
                />
                <span className="truncate">{clueName(clue)}</span>
              </label>
            ))}
          </div>
        </fieldset>
      ) : null}
      <div className="flex gap-2">
        <Button
          type="submit"
          size="sm"
          disabled={!parsed?.ok || radiusBad || add.isPending}
        >
          Save candidate
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          onClick={() => onDone(null)}
        >
          Cancel
        </Button>
      </div>
    </form>
  )
}

function AreaForm({
  investigationId,
  corners,
  onCorners,
  count,
  onDone,
}: {
  investigationId: string
  corners: string
  onCorners: (v: string) => void
  count: number
  onDone: (clue: ClueView | null) => void
}) {
  const [kind, setKind] = React.useState<AreaKind>("within")
  const [note, setNote] = React.useState("")
  const add = useGeointMutation(investigationId, addClueMutation(), onDone)
  const parsed = corners.trim() ? parseArea(corners) : null
  const lines = corners.split("\n").filter((l) => l.trim())

  return (
    <form
      aria-label="New area"
      className="flex flex-col gap-2 border-b bg-card px-3 py-2.5"
      onSubmit={(e) => {
        e.preventDefault()
        if (!parsed?.ok) return
        const summary =
          note.trim() ||
          (kind === "within" ? "Inside this area" : "Not in this area")
        add.mutate({
          path: { investigation_id: investigationId },
          body: {
            type: "other",
            summary,
            value: {},
            confidence: 1,
            constraints: [{ kind, value: parsed.value }],
          },
        })
      }}
    >
      <p className="text-xs text-muted-foreground">
        Click the map to place corners, or type them one per line. The area is
        kept as a clue, so you can reject it later.
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <Segmented
          label="What the area means"
          value={kind}
          options={[
            { value: "within", label: "It is inside" },
            { value: "not_within", label: "It is not here" },
          ]}
          onChange={setKind}
        />
        <Button
          type="button"
          size="sm"
          variant="ghost"
          disabled={lines.length === 0}
          onClick={() => onCorners(lines.slice(0, -1).join("\n"))}
        >
          Undo last corner
        </Button>
      </div>
      <div className="grid grid-cols-2 gap-2">
        <label className="flex flex-col gap-1 text-xs font-medium">
          Corners (latitude, longitude)
          <textarea
            rows={3}
            value={corners}
            onChange={(e) => onCorners(e.target.value)}
            placeholder={formatPoints([
              [2.2, 48.9],
              [2.5, 48.9],
              [2.35, 48.75],
            ])}
            className={cn(
              inputClass,
              "h-auto py-1.5 font-mono text-xs tabular-nums"
            )}
          />
        </label>
        <label className="flex flex-col gap-1 text-xs font-medium">
          Why (optional)
          <input
            value={note}
            maxLength={500}
            onChange={(e) => setNote(e.target.value)}
            placeholder="Left-hand traffic rules out the mainland"
            className={inputClass}
          />
        </label>
      </div>
      {parsed && !parsed.ok && (count >= 3 || lines.length > count) ? (
        <p role="alert" className="text-xs text-destructive">
          {parsed.error}
        </p>
      ) : null}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={!parsed?.ok || add.isPending}>
          Save area
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          onClick={() => onDone(null)}
        >
          Cancel
        </Button>
      </div>
    </form>
  )
}

type ListView = "shortlist" | "out"

/** The shortlist, best first, and apart from it what was ruled out or rejected. */
function CandidateList({
  investigation,
  candidates,
  clues,
  selected,
  onSelect,
  onSelectClue,
  readOnly,
  steps,
  spaceLine: space,
  toolTitles,
}: {
  investigation: InvestigationView
  candidates: CandidateView[]
  clues: ClueView[]
  selected: CandidateView | null
  onSelect: (id: string | null) => void
  onSelectClue: (id: string | null) => void
  readOnly: boolean
  steps: StepView[]
  spaceLine: string | null
  toolTitles: Record<string, string>
}) {
  const [chosen, setChosen] = React.useState<ListView>("shortlist")
  const sorted = sortCandidates(candidates)
  const out = sorted.filter(isOut)
  const short = sorted.filter((c) => !isOut(c))
  // One picked on the map shows in the list it belongs to.
  const [followed, setFollowed] = React.useState<string | null>(null)
  if (selected && selected.id !== followed) {
    setFollowed(selected.id)
    setChosen(isOut(selected) ? "out" : "shortlist")
  } else if (!selected && followed) setFollowed(null)
  const view = out.length === 0 ? "shortlist" : chosen
  const shown = view === "out" ? out : short
  const top = topScore(clues)
  const checkable =
    !readOnly &&
    investigation.status !== "confirmed" &&
    short.some((c) => c.status === "proposed")

  return (
    <div className="flex max-h-[42%] min-h-24 shrink-0 flex-col overflow-y-auto border-t bg-card">
      {out.length || space || checkable ? (
        <div className="flex flex-wrap items-center gap-2 border-b px-3 py-1.5">
          {out.length ? (
            <Segmented
              label="Which candidates"
              value={view}
              options={[
                { value: "shortlist", label: "Shortlist", count: short.length },
                { value: "out", label: "Ruled out", count: out.length },
              ]}
              onChange={setChosen}
            />
          ) : null}
          {space ? (
            <span className="text-xs text-muted-foreground tabular-nums">
              {space}
            </span>
          ) : null}
          {checkable ? (
            <Link
              to="/cases/$caseId/geolocate/$investigationId/check"
              params={{
                caseId: investigation.case_id,
                investigationId: investigation.id,
              }}
              className={cn(
                buttonVariants({ variant: "outline", size: "sm" }),
                "ml-auto"
              )}
            >
              Check side by side
            </Link>
          ) : null}
        </div>
      ) : null}
      {shown.length === 0 ? (
        <p className="p-3 text-sm text-muted-foreground">
          {out.length
            ? "Nothing is left on the shortlist. Look at what was ruled out, or give the agent a note and another round."
            : "No candidates yet. Run the agent, or use Add candidate to put your first guess on the map."}
        </p>
      ) : (
        <ul
          aria-label={view === "out" ? "Ruled out candidates" : "Candidates"}
          className="flex flex-col"
        >
          {shown.map((c) => {
            const on = c.id === selected?.id
            return (
              <li
                key={c.id}
                className={cn(
                  "border-b last:border-b-0",
                  on && "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
                )}
              >
                <button
                  type="button"
                  aria-expanded={on}
                  onClick={() => onSelect(on ? null : c.id)}
                  className="flex w-full flex-wrap items-center gap-x-2 gap-y-1 px-3 py-2 text-left outline-offset-[-2px]"
                >
                  {c.rank != null ? (
                    <span className="font-mono text-xs text-muted-foreground">
                      #{c.rank}
                    </span>
                  ) : null}
                  <span
                    className={cn(
                      "min-w-0 flex-1 truncate text-sm font-medium",
                      isOut(c) && "text-muted-foreground line-through"
                    )}
                  >
                    {candidateName(c)}
                  </span>
                  {c.score != null && !isOut(c) ? (
                    <span
                      title={`Score ${c.score.toFixed(2)}. A place that every clue supports could reach ${top.toFixed(2)}.`}
                      className="flex items-center gap-1.5 text-xs text-muted-foreground tabular-nums"
                    >
                      <span
                        aria-hidden="true"
                        data-testid="score-bar"
                        className="h-1.5 w-14 overflow-hidden rounded-full bg-secondary"
                      >
                        <span
                          className="block h-full rounded-full bg-muted-foreground"
                          style={{
                            width: `${Math.max(0, Math.min(1, c.score / top)) * 100}%`,
                          }}
                        />
                      </span>
                      <span className="sr-only">score </span>
                      {c.score.toFixed(2)}
                    </span>
                  ) : null}
                  {leadOf(c) ? <Pill tone="neutral">Web lead</Pill> : null}
                  <FromAgent origin={c.origin} />
                  <StateMark state={markOf(c.status)} />
                </button>
                {on ? (
                  <CandidateDetail
                    investigation={investigation}
                    candidate={c}
                    clues={clues}
                    onSelectClue={onSelectClue}
                    onRejected={() => onSelect(null)}
                    readOnly={readOnly}
                    steps={steps}
                    toolTitles={toolTitles}
                  />
                ) : null}
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
}

function ClueRefs({
  title,
  ids,
  clues,
  onSelectClue,
}: {
  title: string
  ids: string[]
  clues: ClueView[]
  onSelectClue: (id: string | null) => void
}) {
  const found = ids.flatMap((id) => clues.filter((c) => c.id === id))
  return (
    <div className="flex flex-col gap-1">
      <h4 className="text-xs font-medium text-muted-foreground">{title}</h4>
      {found.length ? (
        <ul className="flex flex-col gap-0.5">
          {found.map((clue) => (
            <li key={clue.id}>
              <button
                type="button"
                onClick={() => onSelectClue(clue.id)}
                className="rounded-sm text-left text-sm underline-offset-4 hover:underline"
              >
                {clueName(clue)}
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-sm text-muted-foreground">None</p>
      )}
    </div>
  )
}

function CandidateDetail({
  investigation,
  candidate: c,
  clues,
  onSelectClue,
  onRejected,
  readOnly,
  steps,
  toolTitles,
}: {
  investigation: InvestigationView
  candidate: CandidateView
  clues: ClueView[]
  onSelectClue: (id: string | null) => void
  onRejected: () => void
  readOnly: boolean
  steps: StepView[]
  toolTitles: Record<string, string>
}) {
  const [confirming, setConfirming] = React.useState(false)
  const [rejecting, setRejecting] = React.useState(false)
  const reject = useGeointMutation(
    investigation.id,
    rejectCandidateMutation(),
    () => {
      setRejecting(false)
      onRejected()
    }
  )
  const centre = centreOf(c.geom)
  const isArea = (c.geom as { type?: string }).type !== "Point"
  const caseId = investigation.case_id
  const lead = leadOf(c)
  const parts = scoreParts(c)
  const by = c.eliminated_by ? eliminatedBy(c.eliminated_by) : null
  const byClue = by ? clues.find((x) => x.id === by.clueId) : undefined
  const nameTool = React.useCallback(
    (id: string) => toolName(id, toolTitles),
    [toolTitles]
  )
  const canConfirm =
    !readOnly &&
    c.status !== "confirmed" &&
    investigation.status !== "confirmed"

  return (
    <div className="flex flex-col gap-2.5 px-3 pb-3">
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
        <dt className="text-muted-foreground">
          {isArea ? "Centre" : "Position"}
        </dt>
        <dd className="font-mono text-xs leading-5 tabular-nums">
          {centre ? formatLatLon(centre) : "Unknown"}
        </dd>
        {c.radius_m ? (
          <>
            <dt className="text-muted-foreground">Good to</dt>
            <dd>{formatDistance(c.radius_m)}</dd>
          </>
        ) : null}
        {c.score != null ? (
          <>
            <dt className="text-muted-foreground">Score</dt>
            <dd className="tabular-nums">
              {c.score.toFixed(2)}
              {parts.length ? (
                <span className="text-muted-foreground">
                  {" "}
                  (
                  {parts
                    .map(
                      (p) =>
                        `${p.name} ${p.value > 0 ? "+" : "−"}${Math.abs(p.value).toFixed(2)}`
                    )
                    .join(", ")}
                  )
                </span>
              ) : null}
            </dd>
          </>
        ) : null}
        {by ? (
          <>
            <dt className="text-muted-foreground">Ruled out by</dt>
            <dd>
              {byClue ? (
                <button
                  type="button"
                  onClick={() => onSelectClue(byClue.id)}
                  className="rounded-sm text-left underline-offset-4 hover:underline"
                >
                  {clueName(byClue)}
                </button>
              ) : (
                "A clue that is no longer here"
              )}
              {by.kind ? ` (${constraintName(by.kind)})` : null}
            </dd>
          </>
        ) : null}
        {c.status === "rejected" ? (
          <>
            <dt className="text-muted-foreground">Ruled out by</dt>
            <dd>You</dd>
          </>
        ) : null}
        {lead ? (
          <>
            <dt className="text-muted-foreground">Found on</dt>
            <dd className="min-w-0 break-words">
              {lead.title}
              {lead.sha256 ? (
                <>
                  {" "}
                  <Link
                    to="/cases/$caseId/evidence"
                    params={{ caseId }}
                    search={{ sha: lead.sha256 }}
                    className="text-accent-foreground hover:underline"
                  >
                    Saved page
                  </Link>
                </>
              ) : null}
            </dd>
          </>
        ) : null}
      </dl>
      {c.reasoning ? <p className="text-sm">{c.reasoning}</p> : null}
      <div className="grid grid-cols-2 gap-3">
        <ClueRefs
          title="Supporting clues"
          ids={c.supports}
          clues={clues}
          onSelectClue={onSelectClue}
        />
        <ClueRefs
          title="Contradicting clues"
          ids={c.contradicts}
          clues={clues}
          onSelectClue={onSelectClue}
        />
      </div>
      <div className="flex flex-wrap gap-2">
        {canConfirm && placeClues(c, clues).length ? (
          // A place with clues is confirmed where they are compared one by one (UI-008).
          <Link
            to="/cases/$caseId/geolocate/$investigationId/check"
            params={{ caseId, investigationId: investigation.id }}
            search={{ candidate: c.id }}
            className={buttonVariants({ size: "sm" })}
          >
            Confirm location
          </Link>
        ) : canConfirm ? (
          <Button size="sm" onClick={() => setConfirming(true)}>
            Confirm location
          </Button>
        ) : null}
        {!readOnly && c.status === "proposed" ? (
          <Button
            size="sm"
            variant="outline"
            onClick={() => setRejecting(true)}
          >
            Reject
          </Button>
        ) : null}
        {c.status === "confirmed" ? (
          <>
            <Link
              to="/cases/$caseId/map"
              params={{ caseId }}
              className={buttonVariants({ variant: "outline", size: "sm" })}
            >
              Show on the case map
            </Link>
            {c.entity_id ? (
              <Link
                to="/cases/$caseId/graph"
                params={{ caseId }}
                search={{ root: c.entity_id }}
                className={buttonVariants({ variant: "outline", size: "sm" })}
              >
                Open in the graph
              </Link>
            ) : null}
            {centre ? (
              <NearbyMediaLink
                button
                caseId={caseId}
                point={centre}
                sha256={investigation.subject_sha256}
                name={candidateName(c)}
              />
            ) : null}
            {readOnly ? null : (
              <ChronolocateButton
                caseId={caseId}
                investigationId={investigation.id}
              />
            )}
          </>
        ) : null}
      </div>
      {confirming ? (
        <ConfirmLocationDialog
          onClose={() => setConfirming(false)}
          investigation={investigation}
          candidate={c}
          steps={steps}
          toolName={nameTool}
        />
      ) : null}
      <ConfirmDialog
        open={rejecting}
        onOpenChange={setRejecting}
        title="Reject this candidate?"
        description="It stays on the map and in the trail, marked as ruled out. This can't be undone, but you can add the place again."
        confirmLabel="Reject candidate"
        pending={reject.isPending}
        onConfirm={() =>
          reject.mutate({ path: { candidate_id: c.id }, body: {} })
        }
      />
    </div>
  )
}
