import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  listAdaptersOptions,
  listAlertsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import {
  createMonitor,
  createRule,
  deleteMonitor,
  updateRule,
} from "@/api/gen/sdk.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { parsePoint } from "@/features/geolocate/model"
import { inputClass } from "@/features/geolocate/parts"
import {
  INTERVALS,
  intervalText,
  invalidateMonitors,
  lookOf,
} from "@/features/monitors/model"
import type { Bbox } from "@/features/satellite/model"
import { cn } from "@/lib/utils"
import {
  SIDES_KM,
  siteKey,
  siteMonitor,
  siteRule,
  squareAround,
  type Site,
} from "./site-watch"

// Watched places on the case map (GEO-031, CORE-008): each new clear Sentinel-2 picture of one is
// compared with the last clear one, and the operator is told when something changed.

/** A place being chosen: its centre as typed or clicked, and the length of a side. */
export type SiteDraft = { name: string; at: string; km: number }

export const draftBox = (draft: SiteDraft): Bbox | null => {
  const point = parsePoint(draft.at)
  return point.ok ? squareAround(point.value, draft.km) : null
}

export function SiteSection({
  caseId,
  sites,
  error,
  selected,
  onSelect,
  draft,
  onDraftChange,
  onStart,
}: {
  caseId: string
  /** Undefined while they load. */
  sites: Site[] | undefined
  error: Error | null
  selected: string | null
  onSelect: (site: Site) => void
  draft: SiteDraft | null
  onDraftChange: (draft: SiteDraft | null) => void
  /** Opens the form, on the selected place when there is one. */
  onStart: () => void
}) {
  return (
    <section aria-labelledby="map-sites" className="flex flex-col gap-2">
      <h2 id="map-sites" className="font-semibold">
        Watched places
      </h2>
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          Couldn't load the watched places: {errorMessage(error)}
        </p>
      ) : !sites ? (
        <p className="text-sm text-muted-foreground">Loading…</p>
      ) : sites.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          None yet. New satellite pictures of a watched place are compared with
          the last clear one, and you are told when something changed.
        </p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {sites.map((site) => (
            <SiteRow
              key={site.monitor.id}
              site={site}
              selected={siteKey(site) === selected}
              onSelect={() => onSelect(site)}
            />
          ))}
        </ul>
      )}
      {draft ? (
        <SiteForm caseId={caseId} draft={draft} onChange={onDraftChange} />
      ) : (
        <Button
          size="sm"
          variant="outline"
          className="self-start"
          onClick={onStart}
        >
          Watch this place
        </Button>
      )}
    </section>
  )
}

function SiteRow({
  site,
  selected,
  onSelect,
}: {
  site: Site
  selected: boolean
  onSelect: () => void
}) {
  const m = site.monitor
  const alerts = useQuery(
    listAlertsOptions({ query: { monitor_id: m.id, limit: 1 } })
  )
  const last = alerts.data?.items[0]
  const look = last ? lookOf(last) : null
  return (
    <li
      className={cn(
        "flex flex-col gap-1 rounded-lg border p-2.5",
        selected && "border-primary bg-selection"
      )}
    >
      <button
        type="button"
        aria-pressed={selected}
        title="Show on the map"
        onClick={onSelect}
        className="rounded-sm text-left font-medium break-words"
      >
        {m.name}
      </button>
      <p className="text-sm text-text-secondary">
        {last ? (
          <>
            {last.title.replace(`${m.name}: `, "")}, <Time value={last.ts} />
          </>
        ) : m.last_ok_at ? (
          "No new picture yet"
        ) : (
          "Not checked yet"
        )}
      </p>
      {m.active ? null : (
        <p className="text-sm text-muted-foreground">
          {m.last_error ? `Stopped: ${m.last_error}` : "Paused"}
        </p>
      )}
      <span className="flex flex-wrap gap-x-3 text-sm">
        {look ? (
          <Link
            to="/cases/$caseId/jobs/$jobId"
            params={{ caseId: m.case_id, jobId: look.job_id }}
            className="text-accent-foreground hover:underline"
          >
            Before and after
          </Link>
        ) : null}
        <Link to="/monitors" className="text-accent-foreground hover:underline">
          Monitors
        </Link>
      </span>
    </li>
  )
}

const DAILY = 86_400

/** Makes the monitor and the rule on it. Without the rule every new picture would be an alert, so a rule
 * that can't be made takes the monitor with it. */
async function watchSite(
  caseId: string,
  name: string,
  bbox: Bbox,
  every: number,
  usd: number
) {
  const options = { throwOnError: true as const }
  const { data: monitor } = await createMonitor({
    ...options,
    body: siteMonitor(caseId, name, bbox, every),
  })
  try {
    const { data: rule } = await createRule({
      ...options,
      body: siteRule(caseId, name, bbox, monitor.id, usd),
    })
    await updateRule({
      ...options,
      path: { rule_id: rule.id },
      body: { active: true },
    })
  } catch (error) {
    await deleteMonitor({ path: { monitor_id: monitor.id } })
    throw error
  }
}

function SiteForm({
  caseId,
  draft,
  onChange,
}: {
  caseId: string
  draft: SiteDraft
  onChange: (draft: SiteDraft | null) => void
}) {
  const queryClient = useQueryClient()
  const [every, setEvery] = React.useState(DAILY)
  const [usd, setUsd] = React.useState("0.50")
  const missing = useMissing(caseId)
  const point = parsePoint(draft.at)
  const box = draftBox(draft)
  const cost = Number(usd)
  const create = useMutation({
    mutationFn: () => watchSite(caseId, draft.name.trim(), box!, every, cost),
    onSuccess: () => {
      void invalidateMonitors(queryClient)
      onChange(null)
    },
  })
  const set = (over: Partial<SiteDraft>) => onChange({ ...draft, ...over })
  const fields =
    create.error instanceof ApiError ? create.error.fieldErrors() : {}
  return (
    <form
      aria-label="Watch this place"
      className="flex flex-col gap-2 rounded-lg border p-2.5"
      onSubmit={(e) => {
        e.preventDefault()
        if (box) create.mutate()
      }}
    >
      <p className="text-sm text-muted-foreground">
        Click its middle on the map, or type it. Sentinel-2 passes every few
        days and sees about 10 m: buildings, earthworks and large ships, not
        cars.
      </p>
      <label className="flex flex-col gap-1 text-xs font-medium">
        Name
        <input
          value={draft.name}
          maxLength={200}
          required
          onChange={(e) => set({ name: e.target.value })}
          className={inputClass}
        />
      </label>
      <label className="flex flex-col gap-1 text-xs font-medium">
        Middle (latitude, longitude)
        <input
          value={draft.at}
          required
          onChange={(e) => set({ at: e.target.value })}
          placeholder="51.94850, 4.14200"
          className={cn(inputClass, "font-mono tabular-nums")}
        />
      </label>
      <div className="grid grid-cols-2 gap-2">
        <label className="flex flex-col gap-1 text-xs font-medium">
          Size
          <select
            value={draft.km}
            onChange={(e) => set({ km: Number(e.target.value) })}
            className={inputClass}
          >
            {SIDES_KM.map((km) => (
              <option key={km} value={km}>
                {km} by {km} km
              </option>
            ))}
          </select>
        </label>
        <label className="flex flex-col gap-1 text-xs font-medium">
          Look for new pictures
          <select
            value={every}
            onChange={(e) => setEvery(Number(e.target.value))}
            className={inputClass}
          >
            {INTERVALS.filter((i) => i.value >= DAILY).map((i) => (
              <option key={i.value} value={i.value}>
                {intervalText(i.value)}
              </option>
            ))}
          </select>
        </label>
      </div>
      <label className="flex flex-col gap-1 text-xs font-medium">
        Most the model may cost per picture (US$)
        <input
          type="number"
          min={0}
          max={100}
          step={0.01}
          required
          value={usd}
          onChange={(e) => setUsd(e.target.value)}
          className={cn(inputClass, "tabular-nums")}
        />
      </label>
      {draft.at.trim() && !point.ok ? (
        <p role="alert" className="text-sm text-destructive">
          {point.error}
        </p>
      ) : null}
      {point.ok && !box ? (
        <p role="alert" className="text-sm text-destructive">
          Pictures can't be drawn here: too close to a pole or across the date
          line.
        </p>
      ) : null}
      {missing.map((why) => (
        <p key={why} className="text-sm text-text-secondary">
          <span aria-hidden="true">▲ </span>
          {why}
        </p>
      ))}
      {create.error ? (
        <p role="alert" className="text-sm text-destructive">
          {Object.values(fields)[0] ?? errorMessage(create.error)}
        </p>
      ) : null}
      <div className="flex gap-2">
        <Button
          type="submit"
          size="sm"
          disabled={
            !box || !draft.name.trim() || missing.length > 0 || create.isPending
          }
        >
          Watch
        </Button>
        <Button
          type="button"
          size="sm"
          variant="ghost"
          onClick={() => onChange(null)}
        >
          Cancel
        </Button>
      </div>
    </form>
  )
}

const NEEDED: [adapter: string, what: string][] = [
  ["geo_cdse", "New pictures can't be looked for"],
  ["geo_satellite_history", "Pictures of the place can't be drawn"],
  ["ai_scene_change", "Pictures can't be compared"],
]

/** What keeps a watched place from working here, in words. */
function useMissing(caseId: string): string[] {
  const adapters = useQuery(listAdaptersOptions())
  const project = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const off = NEEDED.flatMap(([name, what]) => {
    const tool = adapters.data?.find((a) => a.name === name)
    return tool && !tool.enabled
      ? [`${what}: ${tool.title} is off (${tool.off_reason ?? "turned off"}).`]
      : []
  })
  return project.data?.llm_policy === "disabled"
    ? [...off, "Pictures can't be compared: this case uses no AI."]
    : off
}
