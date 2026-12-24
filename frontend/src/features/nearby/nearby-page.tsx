import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import type * as maplibregl from "maplibre-gl"

import {
  getCaseOptions,
  getNearbyJobOptions,
  listJobsQueryKey,
  startNearbyJobMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { NearbyHit, NearbyMeeting } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/features/explore/queries"
import {
  boundsOf,
  circlePolygon,
  formatDistance,
  formatLatLon,
  parsePoint,
} from "@/features/geolocate/model"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { MapView, type MapClick } from "@/features/map/map-view"
import { observeTheme, token } from "@/lib/theme-tokens"
import { cn } from "@/lib/utils"
import { addHit, refreshAfterAdd } from "./add"
import { HitList, KIND_DOT } from "./hit-list"
import {
  DEFAULT_KM,
  emptyText,
  hitsOf,
  KIND_LABEL,
  KINDS,
  meetingsOf,
  nearbyOverlay,
  onMap,
  questionOf,
  sameQuestion,
  type Kind,
  type NearbyColors,
  type NearbySearch,
} from "./model"
import { addedOptions, heldOptions } from "./queries"
import { QuestionForm } from "./question-form"
import { SourceList } from "./sources"
import { fallbackImagery } from "@/features/map/style"
import { useMapConfig } from "@/features/map/use-map-config"

// GEO-030: what else was at a place at a time. What Heimdall holds shows at once and asks nobody;
// the outside sources are a job the operator starts here. Both answers are one list by time, and
// each keeps its own list of sources, so that "nothing found" is never said for one that failed.

const NONE: NearbyHit[] = []
const PAIRS = 10

function readColors(): NearbyColors {
  return {
    aircraft: token("--foreground", "#1f2933"),
    ship: token("--chart-2", "#b9772a"),
    conflict_event: token("--chart-3", "#1f8f86"),
    fire: token("--chart-4", "#8a4fd0"),
    media: token("--primary", "#3d66d6"),
    place: token("--primary", "#3d66d6"),
    ring: token("--canvas", "#fcfcfc"),
  }
}

export function NearbyPage({
  caseId,
  search,
  onSearchChange,
}: {
  caseId: string
  search: NearbySearch
  onSearchChange: (next: NearbySearch) => void
}) {
  const queryClient = useQueryClient()
  const question = questionOf(search)
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const archived = kase.data?.status === "archived"
  const config = useMapConfig()

  // ---------- the two answers ----------
  const held = useQuery(heldOptions(question))
  const job = useNearbyJob(caseId, search.job)
  const asked = job.data?.question
  // An address can name a job that asked something else.
  const other = Boolean(asked && question && !sameQuestion(asked, question))
  const found = other ? undefined : job.data
  const running = Boolean(found?.job && !TERMINAL_JOB.has(found.job.status))
  const heldData = held.data
  const hits = React.useMemo(
    () => (heldData || found ? hitsOf(heldData, found) : NONE),
    [heldData, found]
  )
  const meetings = React.useMemo(
    () => meetingsOf(heldData, found),
    [heldData, found]
  )
  const sources = [...(heldData?.sources ?? []), ...(found?.sources ?? [])]
  const start = useMutation({
    ...startNearbyJobMutation(),
    onSuccess: (answer) => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      if (answer.job) onSearchChange({ ...search, job: answer.job.id })
    },
  })

  // ---------- what is shown ----------
  const [hidden, setHidden] = React.useState<ReadonlySet<Kind>>(new Set())
  const [selected, setSelected] = React.useState<string | null>(null)
  const shown = React.useMemo(
    () => hits.filter((h) => !hidden.has(h.kind)),
    [hits, hidden]
  )
  const [at, setAt] = React.useState(search.at ?? "")
  const [picking, setPicking] = React.useState(false)
  const [colors, setColors] = React.useState(readColors)
  React.useEffect(() => observeTheme(() => setColors(readColors())), [])
  const radiusM = (search.km ?? DEFAULT_KM) * 1000
  const overlay = React.useMemo(() => {
    const point = parsePoint(at)
    return nearbyOverlay(
      point.ok ? { point: point.value, radiusM } : null,
      shown,
      selected,
      colors
    )
  }, [at, radiusM, shown, selected, colors])

  const map = React.useRef<maplibregl.Map | null>(null)
  const fit = React.useCallback(
    (m: maplibregl.Map) => {
      const point = parsePoint(search.at ?? "")
      if (!point.ok) return
      const b = boundsOf(circlePolygon(point.value, radiusM))!
      // A circle over the date line has its corners on both sides of the world.
      if (b[2] - b[0] > 180) m.jumpTo({ center: point.value, zoom: 8 })
      else
        m.fitBounds(
          [
            [b[0], b[1]],
            [b[2], b[3]],
          ],
          { padding: 40, animate: false }
        )
    },
    [search.at, radiusM]
  )
  React.useEffect(() => {
    if (map.current) fit(map.current)
  }, [fit])
  const select = (hit: NearbyHit | null) => {
    setSelected(hit?.id ?? null)
    const m = map.current
    if (hit && m && onMap(hit) && !m.getBounds().contains([hit.lon, hit.lat]))
      m.easeTo({ center: [hit.lon, hit.lat] })
  }
  const onMapClick = (click: MapClick) => {
    if (picking) {
      setAt(formatLatLon([click.lng, click.lat]))
      setPicking(false)
      return
    }
    const key = click.features.find((f) => typeof f.key === "string")?.key
    setSelected(typeof key === "string" ? key : null)
  }

  // ---------- adding ----------
  const added = useQuery(addedOptions(caseId, hits))
  const sourceTitle = (hit: NearbyHit) =>
    sources.find((s) => s.source === hit.source)?.title ?? hit.source
  const add = useMutation({
    mutationFn: (hit: NearbyHit) =>
      addHit({
        caseId,
        question: question!,
        hit,
        source: sourceTitle(hit),
      }),
    onSettled: () => refreshAfterAdd(queryClient),
  })
  // Until the look at the graph is done again, what was just added is known from the answer.
  const inCase = React.useMemo(() => {
    const all = new Map(added.data)
    if (add.data && add.variables) all.set(add.variables.id, add.data)
    return all
  }, [added.data, add.data, add.variables])

  const cfg = config.data
  return (
    <div className="flex flex-col gap-5">
      <QuestionForm
        // The fields start over when another question is opened.
        key={[search.at, search.km, search.from, search.to].join(" ")}
        search={search}
        at={at}
        onAtChange={setAt}
        picking={picking}
        onPickingChange={setPicking}
        onSearch={(next) => {
          setSelected(null)
          add.reset()
          start.reset()
          onSearchChange(next)
        }}
      />
      {search.name ? (
        <p className="text-text-secondary">
          Around <span className="font-medium break-words">{search.name}</span>
        </p>
      ) : null}
      <div className="flex flex-wrap items-stretch gap-5">
        <div className="relative h-[calc(100svh-22rem)] min-h-[30rem] min-w-0 flex-[2_1_520px] overflow-hidden rounded-xl border bg-card md:h-[calc(100svh-17rem)]">
          {cfg ? (
            <MapView
              config={cfg}
              imagery={fallbackImagery(cfg)}
              overlay={overlay}
              cursor={picking ? "crosshair" : undefined}
              onMapClick={onMapClick}
              onReady={(m) => {
                map.current = m
                fit(m)
              }}
            />
          ) : config.isError ? (
            <p className="p-4 text-destructive">
              Couldn't load the map settings.
            </p>
          ) : (
            <Skeleton className="size-full" />
          )}
        </div>
        <section
          aria-labelledby="nearby-results"
          className="flex h-[calc(100svh-22rem)] min-h-[30rem] min-w-0 flex-[1_1_360px] flex-col gap-3 overflow-y-auto rounded-xl border bg-card px-5 py-4 md:h-[calc(100svh-17rem)]"
        >
          <h3
            id="nearby-results"
            className="flex items-center gap-2 font-semibold"
          >
            Results by time
            {held.isFetching || running ? <Spinner /> : null}
          </h3>
          {!question ? (
            <p className="text-text-secondary">
              {search.at
                ? "The time of this place isn't known, or it is a longer stretch than 28 days. Fill in from when to when, then search."
                : "Fill in a place and a time, or choose the place on the map, then search."}
            </p>
          ) : null}
          {question && held.isPending ? (
            <p role="status" className="text-text-secondary">
              Reading what Heimdall holds. This can take up to 20 seconds.
            </p>
          ) : null}
          {held.isError ? (
            <div role="alert" className="flex flex-col items-start gap-2">
              <p className="text-destructive">
                Couldn't read what Heimdall holds: {errorText(held.error)}
              </p>
              <Button
                variant="outline"
                size="sm"
                onClick={() => void held.refetch()}
              >
                Try again
              </Button>
            </div>
          ) : null}
          {job.isError ? (
            <p role="alert" className="text-destructive">
              Couldn't read what the outside sources found:{" "}
              {errorText(job.error)}
            </p>
          ) : null}
          {added.isError ? (
            <p role="alert" className="text-destructive">
              Couldn't look up which results the case has already:{" "}
              {errorText(added.error)}
            </p>
          ) : null}
          {hits.length ? (
            <>
              <KindSwitches
                hits={hits}
                hidden={hidden}
                onToggle={(kind) =>
                  setHidden((now) => {
                    const next = new Set(now)
                    if (!next.delete(kind)) next.add(kind)
                    return next
                  })
                }
              />
              {shown.length < hits.length ? (
                <p className="text-sm text-muted-foreground">
                  {(hits.length - shown.length).toLocaleString("en")} of{" "}
                  {hits.length.toLocaleString("en")} results are switched off.
                </p>
              ) : null}
              <HitList
                hits={shown}
                selected={selected}
                onSelect={select}
                actions={{
                  caseId,
                  sourceTitle,
                  added: inCase,
                  adding: add.isPending ? (add.variables?.id ?? null) : null,
                  failed:
                    add.isError && add.variables
                      ? {
                          id: add.variables.id,
                          message: errorText(add.error),
                        }
                      : null,
                  onAdd:
                    question && kase.data && !archived
                      ? (hit) => add.mutate(hit)
                      : undefined,
                }}
              />
            </>
          ) : heldData ? (
            <p className="text-text-secondary">{emptyText(sources)}</p>
          ) : null}
        </section>
      </div>
      {meetings.length || heldData?.meetings_note || found?.meetings_note ? (
        <Meetings
          meetings={meetings}
          notes={[heldData?.meetings_note, found?.meetings_note]}
        />
      ) : null}
      {question ? (
        <section
          aria-labelledby="nearby-sources"
          className="flex flex-col gap-4 rounded-xl border bg-card px-5 py-4"
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <h3 id="nearby-sources" className="font-semibold">
              Where this was looked for
            </h3>
            {archived || running ? null : (
              <Button
                variant={found ? "outline" : "default"}
                disabled={start.isPending || !kase.data}
                onClick={() =>
                  start.mutate({ path: { case_id: caseId }, body: question })
                }
              >
                {start.isPending ? <Spinner /> : null}
                {found
                  ? "Ask the outside sources again"
                  : "Ask outside sources"}
              </Button>
            )}
          </div>
          {start.isError ? (
            <p role="alert" className="text-destructive">
              Couldn't ask them: {errorText(start.error)}
            </p>
          ) : null}
          {other ? (
            <p role="alert" className="text-text-secondary">
              The job in this address asked about another place or time, so its
              results aren't shown.
            </p>
          ) : null}
          <div className="flex flex-wrap items-start gap-x-8 gap-y-5">
            {heldData ? (
              <SourceList
                title="Already in Heimdall"
                note="What it followed itself and what earlier searches of any case found. Nobody was asked."
                sources={heldData.sources}
              />
            ) : null}
            {found ? (
              <SourceList
                title="Outside sources"
                note={
                  running
                    ? "They are being asked now. Results show as they come in."
                    : "What this search asked them."
                }
                sources={found.sources}
              />
            ) : search.job && job.isPending ? (
              <Skeleton className="h-32 flex-1 basis-80" />
            ) : (
              <p className="min-w-0 flex-1 basis-80 text-sm text-muted-foreground">
                {archived
                  ? "The case is archived, so outside sources can't be asked. Reopen it to ask them."
                  : "Aircraft archives, ships, news of conflict events, fires and satellite pictures can be asked as well. They then see the place and the time."}
              </p>
            )}
          </div>
          {found?.job ? (
            <Link
              to="/cases/$caseId/jobs"
              params={{ caseId }}
              className="w-fit text-sm text-accent-foreground hover:underline"
            >
              Jobs of this case
            </Link>
          ) : null}
        </section>
      ) : null}
    </div>
  )
}

/** What the job's runs found, read again as they finish; at its end also what Heimdall holds. */
function useNearbyJob(caseId: string, id: string | undefined) {
  const queryClient = useQueryClient()
  const options = getNearbyJobOptions({ path: { job_id: id ?? "" } })
  const job = useQuery({
    ...options,
    enabled: id !== undefined,
    refetchOnWindowFocus: false,
  })
  const status = job.data?.job?.status
  const running = status !== undefined && !TERMINAL_JOB.has(status)
  const live = useJobEvents(id ?? "", caseId, id !== undefined && running)
  const stage = JSON.stringify([
    live.status,
    Object.values(live.runs).map((r) => [r.runId, r.status]),
  ])
  const last = React.useRef(stage)
  React.useEffect(() => {
    if (last.current === stage) return
    last.current = stage
    if (id === undefined) return
    void queryClient.invalidateQueries({
      queryKey: getNearbyJobOptions({ path: { job_id: id } }).queryKey,
    })
  }, [stage, id, queryClient])
  // Pairs of what the job found and what the collector stored are only in the held answer.
  const was = React.useRef(false)
  React.useEffect(() => {
    if (was.current && !running)
      void queryClient.invalidateQueries({
        predicate: (q) =>
          (q.queryKey[0] as { _id?: string } | undefined)?._id ===
          "searchNearby",
      })
    was.current = running
  }, [running, queryClient])
  return job
}

function KindSwitches({
  hits,
  hidden,
  onToggle,
}: {
  hits: NearbyHit[]
  hidden: ReadonlySet<Kind>
  onToggle: (kind: Kind) => void
}) {
  const count = (kind: Kind) => hits.filter((h) => h.kind === kind).length
  return (
    <div
      role="group"
      aria-label="Which results"
      className="flex flex-wrap gap-1.5"
    >
      {KINDS.filter(count).map((kind) => (
        <button
          key={kind}
          type="button"
          aria-pressed={!hidden.has(kind)}
          onClick={() => onToggle(kind)}
          className={cn(
            "flex items-center gap-1.5 rounded-md border px-2 py-1 text-sm",
            hidden.has(kind) && "text-muted-foreground line-through opacity-70"
          )}
        >
          <span
            aria-hidden="true"
            className={cn("size-2.5 rounded-full", KIND_DOT[kind])}
          />
          {KIND_LABEL[kind].many} {count(kind).toLocaleString("en")}
        </button>
      ))}
    </div>
  )
}

function Meetings({
  meetings,
  notes,
}: {
  meetings: NearbyMeeting[]
  notes: (string | null | undefined)[]
}) {
  const [all, setAll] = React.useState(false)
  const shown = all ? meetings : meetings.slice(0, PAIRS)
  return (
    <section
      aria-labelledby="nearby-pairs"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <h3 id="nearby-pairs" className="font-semibold">
        Who stayed near whom
      </h3>
      {meetings.length ? (
        <ul className="flex flex-col divide-y">
          {shown.map((m) => (
            <li
              key={`${m.pair.map((p) => p.identifier).join(" ")} ${m.from}`}
              className="flex flex-col gap-0.5 py-2"
            >
              <span className="font-medium break-words">
                {m.pair[0].title} and {m.pair[1].title}
              </span>
              <span className="text-sm text-text-secondary tabular-nums">
                <Time value={m.from} /> to <Time value={m.to} />,{" "}
                {formatDistance(m.nearest_m)} apart at the nearest
                {m.still ? ". Both lay still, as in a port or on an apron" : ""}
              </span>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-text-secondary">No pair was found.</p>
      )}
      {shown.length < meetings.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          onClick={() => setAll(true)}
        >
          Show all {meetings.length} pairs
        </Button>
      ) : null}
      {[...new Set(notes)].map((note) =>
        note ? (
          <p key={note} className="text-sm text-muted-foreground">
            {note}
          </p>
        ) : null
      )}
    </section>
  )
}
