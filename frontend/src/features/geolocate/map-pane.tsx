import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type * as maplibregl from "maplibre-gl"

import {
  addCandidateMutation,
  addClueMutation,
  confirmCandidateMutation,
  getMapConfigOptions,
  rejectCandidateMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CandidateView,
  ClueView,
  InvestigationView,
} from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Segmented } from "@/components/segmented"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Skeleton } from "@/components/ui/skeleton"
import { MapView, type MapClick } from "@/features/map/map-view"
import { readPreference, writePreference } from "@/lib/preferences"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { ChronolocateButton } from "./chronolocate-button"
import {
  boundsOf,
  buildOverlay,
  CANDIDATE_STATUS,
  candidateName,
  centreOf,
  circlePolygon,
  clueName,
  formatDistance,
  formatLatLon,
  formatPoints,
  parseArea,
  parsePoint,
  sortCandidates,
  type Draft,
  type LngLat,
  type OverlayColors,
} from "./model"
import {
  CANDIDATE_TONE,
  inputClass,
  PaneHeader,
  Pill,
  useGeointMutation,
} from "./parts"

// The map pane (13 §11): candidates coloured by status, the areas clues rule in or out, and the
// tools to add a candidate or an area by hand. A click on the map only fills the tool's form, so
// everything can also be typed; the list under the map names every candidate and its status.

type Tool = "select" | "candidate" | "area"
type AreaKind = "within" | "not_within"

const LAYER_PREF = "map.layer"

function readColors(): OverlayColors {
  return {
    proposed: token("--primary", "#3d66d6"),
    ai: token("--ai", "#5b3fb0"),
    confirmed: token("--success", "#1f6b45"),
    rejected: token("--destructive", "#a8321f"),
    eliminated: token("--muted-foreground", "#5f6b7a"),
    within: token("--primary", "#3d66d6"),
    notWithin: token("--destructive", "#a8321f"),
    draft: token("--foreground", "#1f2933"),
    ring: token("--canvas", "#fcfcfc"),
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
}: {
  investigation: InvestigationView
  candidates: CandidateView[]
  clues: ClueView[]
  selectedCandidateId: string | null
  onSelectCandidate: (id: string | null) => void
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const config = useQuery(getMapConfigOptions())
  const colors = useOverlayColors()
  const map = React.useRef<maplibregl.Map | null>(null)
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
  const overlay = React.useMemo(
    () => buildOverlay(candidates, clues, selectedCandidateId, colors, draft),
    [candidates, clues, selectedCandidateId, colors, draft]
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
              fitAll(m, candidates)
            }}
          />
        ) : config.isError ? (
          <p className="p-4 text-sm text-destructive">
            Couldn't load the map settings.
          </p>
        ) : (
          <Skeleton className="size-full" />
        )}
        {cfg && !cfg.basemap && cfg.imagery.length === 0 ? (
          <p className="pointer-events-none absolute top-3 right-14 left-3 rounded-md border bg-card/95 px-3 py-2 text-xs text-muted-foreground">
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
      />
    </section>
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

function CandidateList({
  investigation,
  candidates,
  clues,
  selected,
  onSelect,
  onSelectClue,
  readOnly,
}: {
  investigation: InvestigationView
  candidates: CandidateView[]
  clues: ClueView[]
  selected: CandidateView | null
  onSelect: (id: string | null) => void
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const sorted = sortCandidates(candidates)
  return (
    <div className="flex max-h-[42%] min-h-24 shrink-0 flex-col overflow-y-auto border-t bg-card">
      {sorted.length === 0 ? (
        <p className="p-3 text-[13px] text-muted-foreground">
          No candidates yet. Use Add candidate to put your first guess on the
          map.
        </p>
      ) : (
        <ul aria-label="Candidates" className="flex flex-col">
          {sorted.map((c) => {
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
                  <span className="min-w-0 flex-1 truncate text-[13.5px] font-medium">
                    {candidateName(c)}
                  </span>
                  {c.origin === "ai" ? <Pill tone="ai">AI draft</Pill> : null}
                  <Pill tone={CANDIDATE_TONE[c.status] ?? "neutral"}>
                    {CANDIDATE_STATUS[c.status] ?? c.status}
                  </Pill>
                </button>
                {on ? (
                  <CandidateDetail
                    investigation={investigation}
                    candidate={c}
                    clues={clues}
                    onSelectClue={onSelectClue}
                    readOnly={readOnly}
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
                className="rounded-sm text-left text-[13px] underline-offset-4 hover:underline"
              >
                {clueName(clue)}
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-[13px] text-muted-foreground">None</p>
      )}
    </div>
  )
}

function CandidateDetail({
  investigation,
  candidate: c,
  clues,
  onSelectClue,
  readOnly,
}: {
  investigation: InvestigationView
  candidate: CandidateView
  clues: ClueView[]
  onSelectClue: (id: string | null) => void
  readOnly: boolean
}) {
  const [confirming, setConfirming] = React.useState(false)
  const [rejecting, setRejecting] = React.useState(false)
  const reject = useGeointMutation(
    investigation.id,
    rejectCandidateMutation(),
    () => setRejecting(false)
  )
  const centre = centreOf(c.geom)
  const isArea = (c.geom as { type?: string }).type !== "Point"
  const caseId = investigation.case_id
  const canConfirm =
    !readOnly &&
    c.status !== "confirmed" &&
    investigation.status !== "confirmed"

  return (
    <div className="flex flex-col gap-2.5 px-3 pb-3">
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-[13px]">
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
            <dd className="tabular-nums">{c.score.toFixed(2)}</dd>
          </>
        ) : null}
        {c.eliminated_by ? (
          <>
            <dt className="text-muted-foreground">Ruled out by</dt>
            <dd>
              {clues.find((x) => x.id === c.eliminated_by)
                ? clueName(clues.find((x) => x.id === c.eliminated_by)!)
                : c.eliminated_by}
            </dd>
          </>
        ) : null}
      </dl>
      {c.reasoning ? <p className="text-[13px]">{c.reasoning}</p> : null}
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
        {canConfirm ? (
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
            {readOnly ? null : (
              <ChronolocateButton
                caseId={caseId}
                investigationId={investigation.id}
              />
            )}
          </>
        ) : null}
      </div>
      <ConfirmLocationDialog
        open={confirming}
        onOpenChange={setConfirming}
        investigation={investigation}
        candidate={c}
      />
      <ConfirmDialog
        open={rejecting}
        onOpenChange={setRejecting}
        title="Reject this candidate?"
        description="It stays on the map and in the trail, marked as rejected. This can't be undone, but you can add the place again."
        confirmLabel="Reject candidate"
        pending={reject.isPending}
        onConfirm={() =>
          reject.mutate({ path: { candidate_id: c.id }, body: {} })
        }
      />
    </div>
  )
}

/** GEO-012 by hand: the confirmed place enters the graph as an `HdGeolocation` citing the subject. */
function ConfirmLocationDialog({
  open,
  onOpenChange,
  investigation,
  candidate,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  investigation: InvestigationView
  candidate: CandidateView
}) {
  const [accuracy, setAccuracy] = React.useState(
    candidate.radius_m ? String(candidate.radius_m) : ""
  )
  const confirm = useGeointMutation(
    investigation.id,
    confirmCandidateMutation(),
    () => onOpenChange(false)
  )
  const value = accuracy.trim() === "" ? null : Number(accuracy)
  const bad =
    value !== null && (!Number.isFinite(value) || value <= 0 || value > 5e6)
  const centre = centreOf(candidate.geom)

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Confirm this location?</DialogTitle>
          <DialogDescription>
            {candidateName(candidate)}
            {centre && candidate.label ? ` (${formatLatLon(centre)})` : ""} is
            saved to the case graph as the location of this{" "}
            {investigation.subject_kind === "video" ? "video" : "picture"}, with
            you as the source, and shows on the case Map tab. An investigation
            holds one confirmed location.
          </DialogDescription>
        </DialogHeader>
        <label className="flex flex-col gap-1 text-sm font-medium">
          Accuracy in metres (optional)
          <input
            inputMode="decimal"
            value={accuracy}
            onChange={(e) => setAccuracy(e.target.value)}
            placeholder="How far off the point could be"
            className={cn(inputClass, "font-mono tabular-nums")}
          />
        </label>
        {bad ? (
          <p role="alert" className="text-sm text-destructive">
            The accuracy is a number of metres above zero.
          </p>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            disabled={bad || confirm.isPending}
            onClick={() =>
              confirm.mutate({
                path: { candidate_id: candidate.id },
                body: { accuracy_m: value },
              })
            }
          >
            Confirm location
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
