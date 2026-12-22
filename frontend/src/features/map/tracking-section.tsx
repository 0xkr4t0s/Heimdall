import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { XIcon } from "lucide-react"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  createAoiMutation,
  createWatchMutation,
  deleteAoiMutation,
  deleteWatchMutation,
  updateAoiMutation,
  updateWatchMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AoiOut, WatchIn, WatchOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Switch } from "@/components/ui/switch"
import {
  boundsOf,
  formatLatLon,
  formatPoints,
  parseArea,
} from "@/features/geolocate/model"
import { inputClass } from "@/features/geolocate/parts"
import { cn } from "@/lib/utils"
import {
  factsText,
  lastFix,
  methodText,
  moverKey,
  watchName,
  type Mover,
  type Track,
} from "./movers"
import { AreaAlerts } from "./area-alerts"
import type { ViewBounds } from "./map-view"
import type { TimeWindow } from "./time-window"
import {
  invalidateAreas,
  invalidateWatches,
  MAX_TRACKS,
  type Movers,
} from "./use-movers"

// Aircraft beside the case map (GEO-001, GEO-003): the watched ones and where each was at the
// slider's moment, the areas the collector asks about, and what is wrong with the collection. Ships
// are collected too (W3.4), but not drawn yet, so watched ships are left out here.

const iso = (ms: number) => new Date(ms).toISOString()

export function TrackingSection({
  caseId,
  movers,
  time,
  shown,
  onShownChange,
  selected,
  onSelect,
  onShowArea,
  drawing,
  onDrawingChange,
  view,
}: {
  caseId: string
  movers: Movers
  time: TimeWindow | null
  shown: boolean
  onShownChange: (shown: boolean) => void
  selected: string | null
  /** With where it is, when that is known. */
  onSelect: (key: string, at: { lat: number; lon: number } | null) => void
  onShowArea: (bounds: ViewBounds) => void
  /** The corners of the area being drawn, one per line, or null. */
  drawing: string | null
  onDrawingChange: (corners: string | null) => void
  view: ViewBounds | null
}) {
  const [adding, setAdding] = React.useState(false)
  const watches = (movers.watches.data?.items ?? []).filter(
    (w) => w.kind === "aircraft"
  )
  const areas = movers.areas.data?.items ?? []
  const keyOf = (w: WatchOut) =>
    w.aircraft ? moverKey("aircraft", w.aircraft.icao24) : null
  const placed = new Map(movers.movers.map((m) => [m.key, m]))
  const tracks = new Map(movers.tracks.map((t) => [t.key, t]))
  // One picked on the map that isn't watched gets its own card.
  const other =
    selected && !watches.some((w) => keyOf(w) === selected)
      ? (tracks.get(selected) ?? placed.get(selected))
      : undefined
  const failed =
    movers.watches.error ?? movers.areas.error ?? movers.error ?? null

  return (
    <section aria-labelledby="map-aircraft" className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <span
          aria-hidden="true"
          className="size-2.5 shrink-0 rounded-full bg-foreground"
        />
        <h2 id="map-aircraft" className="font-semibold">
          Aircraft
        </h2>
        <Switch
          size="sm"
          className="ml-auto"
          aria-label="Show aircraft on the map"
          checked={shown}
          onCheckedChange={onShownChange}
        />
      </div>
      <Collection movers={movers} />
      {failed ? (
        <p role="alert" className="text-sm text-destructive">
          Couldn't load the aircraft: {errorMessage(failed)}
        </p>
      ) : null}
      {shown ? (
        <p className="text-sm text-muted-foreground">
          {movers.movers.length === 0
            ? "None heard in this part of the map"
            : movers.movers.length === 1
              ? "1 aircraft"
              : `${movers.movers.length.toLocaleString("en")} aircraft`}
          {time ? " at this moment." : " now."}
          {movers.truncated ? " There are more: zoom in to see them all." : ""}
          {movers.sampled
            ? ` This long ago, one position every ${Math.round(movers.keeping.sample_s / 60)} minutes is left.`
            : ""}
        </p>
      ) : null}
      {other ? (
        <div className="flex flex-col gap-1 rounded-lg border border-primary bg-selection p-2.5">
          <Identity name={other.name} about={other.about} />
          <Whereabouts
            track={tracks.get(other.key)}
            place={placed.get(other.key)}
            time={time}
            open
          />
          <WatchThis caseId={caseId} icao24={other.id} />
        </div>
      ) : null}

      <h3 className="mt-1 text-sm font-semibold">Watched</h3>
      {watches.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {movers.watches.isPending
            ? "Loading…"
            : "None yet. A watched aircraft is followed wherever it flies."}
        </p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {watches.map((w) => {
            const key = keyOf(w)
            return (
              <WatchRow
                key={w.id}
                watch={w}
                track={key ? tracks.get(key) : undefined}
                place={key ? placed.get(key) : undefined}
                time={time}
                loading={movers.tracksPending}
                selected={key !== null && key === selected}
                onSelect={(at) => key && onSelect(key, at)}
              />
            )
          })}
        </ul>
      )}
      {movers.leftOut > 0 ? (
        <p className="text-sm text-muted-foreground">
          The map draws the tracks of the first {MAX_TRACKS}. Select another to
          see its track.
        </p>
      ) : null}
      {adding ? (
        <WatchForm caseId={caseId} onDone={() => setAdding(false)} />
      ) : (
        <Button
          size="sm"
          variant="outline"
          className="self-start"
          onClick={() => setAdding(true)}
        >
          Watch an aircraft
        </Button>
      )}

      <h3 className="mt-1 text-sm font-semibold">Areas</h3>
      {areas.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {movers.areas.isPending
            ? "Loading…"
            : "None yet. Every aircraft heard in an area is stored."}
        </p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {areas.map((a) => (
            <AreaRow key={a.id} area={a} onShow={onShowArea} />
          ))}
        </ul>
      )}
      {drawing !== null ? (
        <AreaForm
          caseId={caseId}
          corners={drawing}
          onCorners={onDrawingChange}
          view={view}
          onDone={() => onDrawingChange(null)}
        />
      ) : (
        <Button
          size="sm"
          variant="outline"
          className="self-start"
          onClick={() => onDrawingChange("")}
        >
          Draw area
        </Button>
      )}
      <Credits movers={movers} />
    </section>
  )
}

/** What keeps new positions from coming in, when something does. */
function Collection({ movers }: { movers: Movers }) {
  const status = movers.collector.data
  if (!status || status.active_areas + status.active_watches === 0) return null
  if (!status.running)
    return (
      <p className="text-sm text-text-secondary">
        <span aria-hidden="true">▲ </span>
        No new positions: the collector isn't running. Start it on the server
        with <code className="font-mono">heimdall collector</code>.
      </p>
    )
  if (status.stale)
    return (
      <p className="text-sm text-text-secondary">
        <span aria-hidden="true">▲ </span>
        No new positions: none of the flight services has answered
        {status.last_answer ? (
          <>
            {" "}
            since <Time value={status.last_answer} />
          </>
        ) : null}
        .
      </p>
    )
  return null
}

function Credits({ movers }: { movers: Movers }) {
  const sources = (movers.collector.data?.sources ?? []).filter(
    (s) => s.last_ok !== null
  )
  if (sources.length === 0) return null
  return (
    <p className="text-xs text-muted-foreground">
      Positions from{" "}
      {sources.map((s, i) => (
        <React.Fragment key={s.name}>
          {i > 0 ? ", " : ""}
          <a
            href={s.url}
            target="_blank"
            rel="noreferrer noopener"
            className="text-accent-foreground hover:underline"
          >
            {s.name}
          </a>
        </React.Fragment>
      ))}
    </p>
  )
}

function Identity({ name, about }: { name: string; about: string }) {
  return (
    <>
      <span className="font-medium break-words">{name}</span>
      {about ? (
        <span className="text-sm text-text-secondary">{about}</span>
      ) : null}
    </>
  )
}

/** Where it was at the moment shown, or when it was last heard. */
function Whereabouts({
  track,
  place,
  time,
  open,
}: {
  track: Track | undefined
  place: Mover | undefined
  time: TimeWindow | null
  /** With the details of the position. */
  open: boolean
}) {
  const note = track?.truncated
    ? "This stretch holds more positions than fit, so the track starts later."
    : null
  if (place) {
    const { fix } = place
    const how = methodText(fix)
    return (
      <span className="flex flex-col text-sm text-text-secondary">
        <span className="tabular-nums">
          {factsText(fix) || "Heard"} at <Time value={iso(fix.t)} />
        </span>
        {open ? (
          <>
            <span className="font-mono text-xs tabular-nums">
              {formatLatLon([fix.lon, fix.lat])}
            </span>
            <span className="text-muted-foreground">
              From {fix.source}
              {how ? `, ${how}` : ""}
            </span>
          </>
        ) : null}
        {open && note ? <span>{note}</span> : null}
      </span>
    )
  }
  if (!track) return null
  const before = lastFix(track.fixes, time?.at ?? Infinity)
  const next = before ? null : track.fixes[0]
  return (
    <span className="flex flex-col text-sm text-muted-foreground">
      {before ? (
        <span>
          Not heard at this moment. Last heard <Time value={iso(before.t)} />
        </span>
      ) : next ? (
        <span>
          Not heard yet at this moment. First heard <Time value={iso(next.t)} />
        </span>
      ) : (
        <span>
          {time ? "Not heard in this time" : "Not heard in the last 24 hours"}
        </span>
      )}
      {open && note ? <span>{note}</span> : null}
    </span>
  )
}

function WatchRow({
  watch: w,
  track,
  place,
  time,
  loading,
  selected,
  onSelect,
}: {
  watch: WatchOut
  track: Track | undefined
  place: Mover | undefined
  time: TimeWindow | null
  loading: boolean
  selected: boolean
  onSelect: (at: { lat: number; lon: number } | null) => void
}) {
  const queryClient = useQueryClient()
  const done = {
    onSuccess: () => invalidateWatches(queryClient),
    onError: (error: Error) => void toast.error(errorMessage(error)),
  }
  const update = useMutation({ ...updateWatchMutation(), ...done })
  const remove = useMutation({ ...deleteWatchMutation(), ...done })
  const name = watchName(w)
  const path = { watch_id: w.id }
  const said = w.aircraft
    ? [w.aircraft.registration, w.aircraft.type_code]
        .filter((part) => part && part !== name)
        .join(", ")
    : ""
  return (
    <li
      className={cn(
        "flex items-start gap-2 rounded-lg border p-2.5",
        selected && "border-primary bg-selection"
      )}
    >
      <button
        type="button"
        aria-pressed={selected}
        disabled={!w.aircraft}
        onClick={() => {
          const at = place?.fix ?? (track && lastFix(track.fixes, Infinity))
          onSelect(at ? { lat: at.lat, lon: at.lon } : null)
        }}
        className="flex min-w-0 flex-1 flex-col items-start rounded-sm text-left"
      >
        <Identity name={name} about={said} />
        {!w.aircraft ? (
          <span className="text-sm text-muted-foreground">
            {w.active ? "Not heard yet" : "Never heard"}
          </span>
        ) : track || place ? (
          <Whereabouts
            track={track}
            place={place}
            time={time}
            open={selected}
          />
        ) : loading ? (
          <span className="text-sm text-muted-foreground">Loading…</span>
        ) : null}
      </button>
      <Switch
        size="sm"
        className="mt-1"
        aria-label={`Follow ${name}`}
        title="Whether new positions are collected"
        checked={w.active}
        disabled={update.isPending}
        onCheckedChange={(active) => update.mutate({ path, body: { active } })}
      />
      <Button
        size="icon-xs"
        variant="ghost"
        aria-label={`Stop watching ${name}`}
        title="Stop watching. The positions collected stay."
        disabled={remove.isPending}
        onClick={() => remove.mutate({ path })}
      >
        <XIcon />
      </Button>
    </li>
  )
}

function WatchThis({ caseId, icao24 }: { caseId: string; icao24: string }) {
  const queryClient = useQueryClient()
  const create = useMutation({
    ...createWatchMutation(),
    onSuccess: () => invalidateWatches(queryClient),
    onError: (error) => void toast.error(errorMessage(error)),
  })
  return (
    <Button
      size="sm"
      variant="outline"
      className="mt-1 self-start"
      disabled={create.isPending}
      onClick={() =>
        create.mutate({
          body: { id_type: "icao24", identifier: icao24, case_id: caseId },
        })
      }
    >
      Watch this aircraft
    </Button>
  )
}

type AircraftId = Exclude<WatchIn["id_type"], "mmsi">

const ID_TYPE: Record<AircraftId, { label: string; example: string }> = {
  registration: { label: "Registration", example: "G-KELS" },
  callsign: { label: "Callsign", example: "DLH7YA" },
  icao24: { label: "ICAO address", example: "4ca87c" },
}

function WatchForm({ caseId, onDone }: { caseId: string; onDone: () => void }) {
  const queryClient = useQueryClient()
  const [idType, setIdType] = React.useState<AircraftId>("registration")
  const [identifier, setIdentifier] = React.useState("")
  const [label, setLabel] = React.useState("")
  const create = useMutation({
    ...createWatchMutation(),
    onSuccess: () => {
      void invalidateWatches(queryClient)
      onDone()
    },
  })
  return (
    <form
      aria-label="Watch an aircraft"
      className="flex flex-col gap-2 rounded-lg border p-2.5"
      onSubmit={(e) => {
        e.preventDefault()
        create.mutate({
          body: { id_type: idType, identifier, label, case_id: caseId },
        })
      }}
    >
      <div className="grid grid-cols-2 gap-2">
        <label className="flex flex-col gap-1 text-xs font-medium">
          By
          <select
            value={idType}
            onChange={(e) => setIdType(e.target.value as AircraftId)}
            className={inputClass}
          >
            {Object.entries(ID_TYPE).map(([value, t]) => (
              <option key={value} value={value}>
                {t.label}
              </option>
            ))}
          </select>
        </label>
        <label className="flex flex-col gap-1 text-xs font-medium">
          {ID_TYPE[idType].label}
          <input
            value={identifier}
            required
            autoFocus
            onChange={(e) => setIdentifier(e.target.value)}
            placeholder={ID_TYPE[idType].example}
            className={cn(inputClass, "font-mono")}
          />
        </label>
      </div>
      <label className="flex flex-col gap-1 text-xs font-medium">
        Name (optional)
        <input
          value={label}
          maxLength={200}
          onChange={(e) => setLabel(e.target.value)}
          placeholder="The minister's jet"
          className={inputClass}
        />
      </label>
      <FormFault error={create.error} />
      <FormButtons
        save="Watch"
        disabled={!identifier.trim() || create.isPending}
        onCancel={onDone}
      />
    </form>
  )
}

function AreaRow({
  area: a,
  onShow,
}: {
  area: AoiOut
  onShow: (bounds: ViewBounds) => void
}) {
  const queryClient = useQueryClient()
  const [deleting, setDeleting] = React.useState(false)
  const done = {
    onSuccess: () => invalidateAreas(queryClient),
    onError: (error: Error) => void toast.error(errorMessage(error)),
  }
  const update = useMutation({ ...updateAoiMutation(), ...done })
  const remove = useMutation({
    ...deleteAoiMutation(),
    ...done,
    onSettled: () => setDeleting(false),
  })
  const path = { aoi_id: a.id }
  return (
    <li className="flex items-center gap-2 rounded-lg border p-2.5">
      <button
        type="button"
        title="Show on the map"
        onClick={() => {
          const bounds = boundsOf(a.geometry)
          if (bounds) onShow(bounds)
        }}
        className="min-w-0 flex-1 rounded-sm text-left font-medium break-words"
      >
        {a.name}
        {a.active ? null : (
          <span className="block text-sm font-normal text-muted-foreground">
            Switched off
          </span>
        )}
      </button>
      <AreaAlerts area={a} />
      <Switch
        size="sm"
        aria-label={`Collect in ${a.name}`}
        title="Whether new positions are collected"
        checked={a.active}
        disabled={update.isPending}
        onCheckedChange={(active) => update.mutate({ path, body: { active } })}
      />
      <Button
        size="icon-xs"
        variant="ghost"
        aria-label={`Delete ${a.name}`}
        onClick={() => setDeleting(true)}
      >
        <XIcon />
      </Button>
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={`Delete the area ${a.name}?`}
        description="Nothing new is collected for it. The positions collected so far stay."
        confirmLabel="Delete area"
        pending={remove.isPending}
        onConfirm={() => remove.mutate({ path })}
      />
    </li>
  )
}

function AreaForm({
  caseId,
  corners,
  onCorners,
  view,
  onDone,
}: {
  caseId: string
  corners: string
  onCorners: (corners: string) => void
  view: ViewBounds | null
  onDone: () => void
}) {
  const queryClient = useQueryClient()
  const [name, setName] = React.useState("")
  const create = useMutation({
    ...createAoiMutation(),
    onSuccess: () => {
      void invalidateAreas(queryClient)
      onDone()
    },
  })
  const area = parseArea(corners)
  const lines = corners.split("\n").filter((l) => l.trim())
  return (
    <form
      aria-label="New area"
      className="flex flex-col gap-2 rounded-lg border p-2.5"
      onSubmit={(e) => {
        e.preventDefault()
        if (!area.ok) return
        create.mutate({
          body: {
            name: name.trim(),
            geometry: area.value as unknown as Record<string, unknown>,
            case_id: caseId,
          },
        })
      }}
    >
      <p className="text-sm text-muted-foreground">
        Click its corners on the map, or type them. It can be up to 500 nautical
        miles across.
      </p>
      <label className="flex flex-col gap-1 text-xs font-medium">
        Name
        <input
          value={name}
          maxLength={200}
          required
          onChange={(e) => setName(e.target.value)}
          className={inputClass}
        />
      </label>
      <label className="flex flex-col gap-1 text-xs font-medium">
        Corners (latitude, longitude)
        <textarea
          rows={4}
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
      <div className="flex flex-wrap gap-2">
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={!view || view[0] < -180 || view[2] > 180}
          onClick={() => {
            if (!view) return
            const [w, s, e, n] = view
            onCorners(
              formatPoints([
                [w, n],
                [e, n],
                [e, s],
                [w, s],
              ])
            )
          }}
        >
          Use what the map shows
        </Button>
        <Button
          type="button"
          size="xs"
          variant="ghost"
          disabled={lines.length === 0}
          onClick={() => onCorners(lines.slice(0, -1).join("\n"))}
        >
          Undo last corner
        </Button>
      </div>
      {!area.ok && lines.length >= 3 ? (
        <p role="alert" className="text-sm text-destructive">
          {area.error}
        </p>
      ) : null}
      <FormFault error={create.error} />
      <FormButtons
        save="Save area"
        disabled={!area.ok || !name.trim() || create.isPending}
        onCancel={onDone}
      />
    </form>
  )
}

function FormFault({ error }: { error: Error | null }) {
  if (!error) return null
  const fields = error instanceof ApiError ? error.fieldErrors() : {}
  return (
    <p role="alert" className="text-sm text-destructive">
      {Object.values(fields)[0] ?? errorMessage(error)}
    </p>
  )
}

function FormButtons({
  save,
  disabled,
  onCancel,
}: {
  save: string
  disabled: boolean
  onCancel: () => void
}) {
  return (
    <div className="flex gap-2">
      <Button type="submit" size="sm" disabled={disabled}>
        {save}
      </Button>
      <Button type="button" size="sm" variant="ghost" onClick={onCancel}>
        Cancel
      </Button>
    </div>
  )
}
