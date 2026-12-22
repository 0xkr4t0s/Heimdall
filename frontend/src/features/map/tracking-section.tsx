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
  creditText,
  factsText,
  lastFix,
  methodText,
  sourceText,
  watchAbout,
  watchedKey,
  watchName,
  type Mover,
  type MoverKind,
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

// What moves, beside the case map (GEO-001, GEO-002, GEO-003): the watched aircraft and ships and
// where each was at the slider's moment, the areas the collector listens in, and what is wrong with
// the collection.

const iso = (ms: number) => new Date(ms).toISOString()

/** What the two kinds are called. */
const WORDS: Record<
  MoverKind,
  { title: string; one: string; many: string; swatch: string; none: string }
> = {
  aircraft: {
    title: "Aircraft",
    one: "aircraft",
    many: "aircraft",
    swatch: "bg-foreground",
    none: "None yet. A watched aircraft is followed wherever it flies.",
  },
  vessel: {
    title: "Ships",
    one: "ship",
    many: "ships",
    swatch: "bg-chart-2",
    none: "None yet. A watched ship is followed wherever a receiver hears it.",
  },
}

type Select = (key: string, at: { lat: number; lon: number } | null) => void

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
  shown: Record<MoverKind, boolean>
  onShownChange: (kind: MoverKind, shown: boolean) => void
  selected: string | null
  /** With where it is, when that is known. */
  onSelect: Select
  onShowArea: (bounds: ViewBounds) => void
  /** The corners of the area being drawn, one per line, or null. */
  drawing: string | null
  onDrawingChange: (corners: string | null) => void
  view: ViewBounds | null
}) {
  const areas = movers.areas.data?.items ?? []
  const failed = movers.watches.error ?? movers.areas.error
  const status = movers.collector.data
  const unheard = new Set(status?.ships.source?.areas_left_out)
  return (
    <>
      {status &&
      !status.running &&
      status.active_areas +
        status.active_watches +
        status.ships.active_watches >
        0 ? (
        <Trouble>
          No new positions: the collector isn't running. Start it on the server
          with <code className="font-mono">heimdall collector</code>.
        </Trouble>
      ) : null}
      {failed ? (
        <p role="alert" className="text-sm text-destructive">
          Couldn't load what the case watches: {errorMessage(failed)}
        </p>
      ) : null}
      {(["aircraft", "vessel"] as const).map((kind) => (
        <KindSection
          key={kind}
          kind={kind}
          caseId={caseId}
          movers={movers}
          time={time}
          shown={shown[kind]}
          onShownChange={(on) => onShownChange(kind, on)}
          selected={selected}
          onSelect={onSelect}
        />
      ))}
      <section aria-labelledby="map-areas" className="flex flex-col gap-2">
        <h2 id="map-areas" className="font-semibold">
          Areas
        </h2>
        {areas.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            {movers.areas.isPending
              ? "Loading…"
              : "None yet. Every aircraft and ship heard in an area is stored."}
          </p>
        ) : (
          <ul className="flex flex-col gap-1.5">
            {areas.map((a) => (
              <AreaRow
                key={a.id}
                area={a}
                noShips={a.active && unheard.has(a.id)}
                onShow={onShowArea}
              />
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
      </section>
    </>
  )
}

/** One kind: how many are on the map, the one picked there, and the watched ones. */
function KindSection({
  kind,
  caseId,
  movers,
  time,
  shown,
  onShownChange,
  selected,
  onSelect,
}: {
  kind: MoverKind
  caseId: string
  movers: Movers
  time: TimeWindow | null
  shown: boolean
  onShownChange: (shown: boolean) => void
  selected: string | null
  onSelect: Select
}) {
  const [adding, setAdding] = React.useState(false)
  const words = WORDS[kind]
  const own = movers[kind]
  const watches = (movers.watches.data?.items ?? []).filter(
    (w) => w.kind === kind
  )
  const placed = new Map(own.movers.map((m) => [m.key, m]))
  const tracks = new Map(own.tracks.map((t) => [t.key, t]))
  // One picked on the map that isn't watched gets its own card.
  const other =
    selected && !watches.some((w) => watchedKey(w) === selected)
      ? (tracks.get(selected) ?? placed.get(selected))
      : undefined
  const unheard = new Set(
    kind === "vessel"
      ? movers.collector.data?.ships.source?.vessels_left_out
      : []
  )
  const count = own.movers.length

  return (
    <section aria-labelledby={`map-${kind}`} className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <span
          aria-hidden="true"
          className={cn("size-2.5 shrink-0 rounded-full", words.swatch)}
        />
        <h2 id={`map-${kind}`} className="font-semibold">
          {words.title}
        </h2>
        <Switch
          size="sm"
          className="ml-auto"
          aria-label={`Show ${words.many} on the map`}
          checked={shown}
          onCheckedChange={onShownChange}
        />
      </div>
      <Collection kind={kind} movers={movers} />
      {own.error ? (
        <p role="alert" className="text-sm text-destructive">
          Couldn't load the {words.many}: {errorMessage(own.error)}
        </p>
      ) : null}
      {shown ? (
        <p className="text-sm text-muted-foreground">
          {count === 0
            ? "None heard in this part of the map"
            : `${count.toLocaleString("en")} ${count === 1 ? words.one : words.many}`}
          {time ? " at this moment." : " now."}
          {own.truncated ? " There are more: zoom in to see them all." : ""}
          {own.sampled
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
          <WatchThis caseId={caseId} kind={kind} id={other.id} />
        </div>
      ) : null}

      <h3 className="mt-1 text-sm font-semibold">Watched</h3>
      {watches.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {movers.watches.isPending ? "Loading…" : words.none}
        </p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {watches.map((w) => {
            const key = watchedKey(w)
            return (
              <WatchRow
                key={w.id}
                watch={w}
                track={key ? tracks.get(key) : undefined}
                place={key ? placed.get(key) : undefined}
                time={time}
                loading={own.tracksPending}
                overLimit={w.active && unheard.has(w.identifier)}
                selected={key !== null && key === selected}
                onSelect={(at) => key && onSelect(key, at)}
              />
            )
          })}
        </ul>
      )}
      {own.leftOut > 0 ? (
        <p className="text-sm text-muted-foreground">
          The map draws the tracks of the first {MAX_TRACKS}. Select another to
          see its track.
        </p>
      ) : null}
      {adding ? (
        <WatchForm
          caseId={caseId}
          kind={kind}
          onDone={() => setAdding(false)}
        />
      ) : (
        <Button
          size="sm"
          variant="outline"
          className="self-start"
          onClick={() => setAdding(true)}
        >
          {kind === "vessel" ? "Watch a ship" : "Watch an aircraft"}
        </Button>
      )}
      <Credits kind={kind} movers={movers} />
    </section>
  )
}

function Trouble({ children }: { children: React.ReactNode }) {
  return (
    <p className="text-sm text-text-secondary">
      <span aria-hidden="true">▲ </span>
      {children}
    </p>
  )
}

/** What keeps new positions of one kind from coming in, while the collector runs. */
function Collection({ kind, movers }: { kind: MoverKind; movers: Movers }) {
  const status = movers.collector.data
  if (!status) return null
  const { ships } = status
  if (kind === "vessel" && !ships.enabled)
    return (
      <Trouble>
        No ships are collected: the server has no AIS network set (
        <code className="font-mono">HEIMDALL_COLLECTOR__AIS_URL</code>).
      </Trouble>
    )
  if (!status.running || !(kind === "vessel" ? ships.stale : status.stale))
    return null
  const last =
    kind === "vessel" ? ships.source?.last_message : status.last_answer
  return (
    <Trouble>
      No new positions:{" "}
      {kind === "vessel"
        ? "no connection to the AIS network"
        : "none of the flight services has answered"}
      {last ? (
        <>
          {kind === "vessel" ? ". Last heard " : " since "}
          <Time value={last} />
        </>
      ) : null}
      .
    </Trouble>
  )
}

function Credits({ kind, movers }: { kind: MoverKind; movers: Movers }) {
  const status = movers.collector.data
  if (!status) return null
  const look = "text-xs break-words text-muted-foreground"
  if (kind === "vessel") {
    const { credits } = status.ships
    return credits.length ? (
      <p className={look}>Positions from {creditText(credits)}</p>
    ) : null
  }
  const sources = status.sources.filter((s) => s.last_ok !== null)
  if (sources.length === 0) return null
  return (
    <p className={look}>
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
          {factsText(place.kind, fix) || "Heard"} at <Time value={iso(fix.t)} />
        </span>
        {open ? (
          <>
            <span className="font-mono text-xs tabular-nums">
              {formatLatLon([fix.lon, fix.lat])}
            </span>
            <span className="text-muted-foreground">
              From {sourceText(fix)}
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
  overLimit,
  selected,
  onSelect,
}: {
  watch: WatchOut
  track: Track | undefined
  place: Mover | undefined
  time: TimeWindow | null
  loading: boolean
  /** More are watched than the network lets this connection follow. */
  overLimit: boolean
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
  const heard = watchedKey(w) !== null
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
        disabled={!heard}
        onClick={() => {
          const at = place?.fix ?? (track && lastFix(track.fixes, Infinity))
          onSelect(at ? { lat: at.lat, lon: at.lon } : null)
        }}
        className="flex min-w-0 flex-1 flex-col items-start rounded-sm text-left"
      >
        <Identity name={name} about={watchAbout(w)} />
        {!heard ? (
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
        {overLimit ? (
          <span className="text-sm text-text-secondary">
            Not followed: more ships are watched than the AIS network allows
          </span>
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

/** Watches the one picked on the map. */
function WatchThis({
  caseId,
  kind,
  id,
}: {
  caseId: string
  kind: MoverKind
  id: string
}) {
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
          body: {
            id_type: kind === "vessel" ? "mmsi" : "icao24",
            identifier: id,
            case_id: caseId,
          },
        })
      }
    >
      Watch this {WORDS[kind].one}
    </Button>
  )
}

type IdType = WatchIn["id_type"]

const ID_TYPE: Record<IdType, { label: string; example: string }> = {
  registration: { label: "Registration", example: "G-KELS" },
  callsign: { label: "Callsign", example: "DLH7YA" },
  icao24: { label: "ICAO address", example: "4ca87c" },
  mmsi: { label: "MMSI", example: "244123456" },
}
/** By what each kind is watched, the usual one first. */
const ID_TYPES: Record<MoverKind, IdType[]> = {
  aircraft: ["registration", "callsign", "icao24"],
  vessel: ["mmsi"],
}

function WatchForm({
  caseId,
  kind,
  onDone,
}: {
  caseId: string
  kind: MoverKind
  onDone: () => void
}) {
  const queryClient = useQueryClient()
  const choices = ID_TYPES[kind]
  const [idType, setIdType] = React.useState(choices[0])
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
      aria-label={kind === "vessel" ? "Watch a ship" : "Watch an aircraft"}
      className="flex flex-col gap-2 rounded-lg border p-2.5"
      onSubmit={(e) => {
        e.preventDefault()
        create.mutate({
          body: { id_type: idType, identifier, label, case_id: caseId },
        })
      }}
    >
      <div className={cn("grid gap-2", choices.length > 1 && "grid-cols-2")}>
        {choices.length > 1 ? (
          <label className="flex flex-col gap-1 text-xs font-medium">
            By
            <select
              value={idType}
              onChange={(e) => setIdType(e.target.value as IdType)}
              className={inputClass}
            >
              {choices.map((value) => (
                <option key={value} value={value}>
                  {ID_TYPE[value].label}
                </option>
              ))}
            </select>
          </label>
        ) : null}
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
          placeholder={kind === "vessel" ? "The ferry" : "The minister's jet"}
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
  noShips,
  onShow,
}: {
  area: AoiOut
  /** The AIS network allows this connection fewer areas. */
  noShips: boolean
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
        {noShips ? (
          <span className="block text-sm font-normal text-text-secondary">
            Aircraft only: the areas together are larger than the AIS network
            allows
          </span>
        ) : null}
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
