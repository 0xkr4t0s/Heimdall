import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  listAdaptersOptions,
  listJobsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CreateJobData, JobOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { JobCard } from "@/features/jobs/jobs-page"
import { useJobEvents } from "@/features/jobs/use-job-events"
import { evidenceUrl } from "@/features/search/model"
import { useJobResults } from "@/features/search/use-job-results"
import {
  COMPARE_ADAPTER,
  HISTORY_ADAPTER,
  MAX_PICTURES,
  STYLE_LABEL,
  VERDICT,
  apart,
  comparisonOf,
  groundSize,
  historyOf,
  pairOf,
  satelliteJob,
  satelliteName,
  sceneChangeOf,
  scenesOf,
  searchBox,
  takenAt,
  type Bbox,
  type Comparison,
  type History,
  type Pair,
  type Picture,
  type Scene,
  type SceneChange,
} from "./model"
import { SwipeView } from "./swipe-view"

// The satellite pages of a job (GEO-005): pictures of one place over time with two of them to compare,
// a saved comparison, and the scenes a search found, to draw.

export function SatelliteView({ job }: { job: JobOut }) {
  const live = useJobEvents(job.id, job.case_id, !TERMINAL_JOB.has(job.status))
  const results = useJobResults(job.id, live).data
  const kind = satelliteJob(job)
  const caseId = job.case_id
  const shown = React.useMemo(() => {
    const list = results ?? []
    const history = kind === "history" ? historyOf(list) : null
    const saved = kind === "comparison" ? comparisonOf(list) : null
    const scenes = kind === "scenes" ? scenesOf(list) : []
    const box = searchBox(job.input)
    if (history)
      return (
        <HistoryPanel
          history={history}
          change={sceneChangeOf(list)}
          caseId={caseId}
        />
      )
    if (saved) return <ComparisonPanel saved={saved} caseId={caseId} />
    if (scenes.length && box)
      return <ScenesPanel scenes={scenes} box={box} caseId={caseId} />
    return null
  }, [results, kind, job.input, caseId])

  return (
    <div className="flex flex-col gap-5">
      {shown}
      <JobCard job={job} caseId={caseId} defaultOpen={!shown} />
    </div>
  )
}

/** Starts a job and opens its page. */
function useStartJob(caseId: string) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const start = useMutation({
    ...createJobMutation(),
    onSuccess: ({ job_id }) => {
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      void navigate({
        to: "/cases/$caseId/jobs/$jobId",
        params: { caseId, jobId: job_id },
      })
    },
  })
  return {
    pending: start.isPending,
    error: start.error ? errorMessage(start.error) : null,
    start: (body: CreateJobData["body"]) =>
      start.mutate({ path: { case_id: caseId }, body }),
  }
}

const PANEL = "flex flex-col gap-4 rounded-xl border bg-card px-5 py-4"
const SELECT =
  "h-9 min-w-0 rounded-md border border-input bg-transparent px-2.5 text-base"

function Failure({ text }: { text: string | null }) {
  return text ? (
    <p role="alert" className="text-base text-destructive">
      {text}
    </p>
  ) : null
}

// ---- pictures over time ----

function HistoryPanel({
  history,
  change,
  caseId,
}: {
  history: History
  /** What a model made of two of them. */
  change: SceneChange | null
  caseId: string
}) {
  const { pictures, width, height } = history
  const [before, setBefore] = React.useState<string | null>(null)
  const [after, setAfter] = React.useState<string | null>(null)
  const save = useStartJob(caseId)
  const pair = pairOf(pictures, before, after)

  if (!pair) {
    const [only] = pictures
    return (
      <section aria-label="Picture" className={PANEL}>
        <img
          src={evidenceUrl(only.sha256, caseId)}
          alt={`The place on ${takenAt(only.acquired_at)}`}
          className="mx-auto max-h-[max(24rem,100svh-20rem)] max-w-full rounded-lg bg-media"
        />
        <p className="text-base text-muted-foreground">
          Only one picture so far, so there is nothing to compare it with.
        </p>
        <Facts label="Picture" picture={only} caseId={caseId} />
        <p className="text-xs text-muted-foreground">{only.credit}</p>
      </section>
    )
  }

  const later = pictures.slice(pictures.indexOf(pair.before) + 1)
  // What was found is about two of the pictures, not about any other pair.
  const compared =
    change?.before.sha256 === pair.before.sha256 &&
    change.after.sha256 === pair.after.sha256
      ? change
      : null
  return (
    <section aria-label="Before and after" className={PANEL}>
      <div className="flex flex-wrap items-end gap-3">
        <PictureSelect
          id="picture-before"
          label="Before"
          value={pair.before}
          pictures={pictures.slice(0, -1)}
          onChange={setBefore}
        />
        <PictureSelect
          id="picture-after"
          label="After"
          value={pair.after}
          pictures={later}
          onChange={setAfter}
        />
        <p className="flex h-9 items-center text-base text-muted-foreground">
          {apart(pair)} apart
        </p>
        <Button
          className="ml-auto"
          disabled={save.pending}
          onClick={() =>
            save.start({
              adapters: [COMPARE_ADAPTER],
              input: {
                before_sha256: pair.before.sha256,
                after_sha256: pair.after.sha256,
              },
            })
          }
        >
          {save.pending ? <Spinner /> : null}
          Save comparison
        </Button>
      </div>
      <Failure text={save.error} />
      <SwipeView
        pair={pair}
        caseId={caseId}
        width={width}
        height={height}
        boxes={compared?.changes.map((c) => c.box)}
      />
      {compared ? <Findings change={compared} /> : null}
      <PairFacts pair={pair} caseId={caseId} />
    </section>
  )
}

function PictureSelect({
  id,
  label,
  value,
  pictures,
  onChange,
}: {
  id: string
  label: string
  value: Picture
  pictures: Picture[]
  onChange: (sha256: string) => void
}) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <label htmlFor={id} className="text-base font-medium">
        {label}
      </label>
      <select
        id={id}
        value={value.sha256}
        onChange={(e) => onChange(e.target.value)}
        className={SELECT}
      >
        {pictures.map((p) => (
          <option key={p.sha256} value={p.sha256}>
            {takenAt(p.acquired_at)}
          </option>
        ))}
      </select>
    </div>
  )
}

function PairFacts({ pair, caseId }: { pair: Pair; caseId: string }) {
  return (
    <div className="grid gap-4 border-t pt-4 sm:grid-cols-2">
      <Facts label="Before" picture={pair.before} caseId={caseId} />
      <Facts label="After" picture={pair.after} caseId={caseId} />
    </div>
  )
}

function Facts({
  label,
  picture,
  caseId,
}: {
  label: string
  picture: Picture
  caseId: string
}) {
  const facts = [
    STYLE_LABEL[picture.style] ?? picture.style,
    `${Math.round(picture.resolution_m)} m per pixel`,
    picture.cloud_cover === null
      ? null
      : `${Math.round(picture.cloud_cover)}% cloud in the whole scene`,
    picture.data_share === null || picture.data_share > 0.995
      ? null
      : `data in ${Math.round(picture.data_share * 100)}% of the picture`,
  ].filter(Boolean)
  return (
    <div className="flex min-w-0 flex-col gap-1 text-sm">
      <h3 className="text-base font-semibold">
        {label}, {takenAt(picture.acquired_at)}
      </h3>
      <p className="text-muted-foreground">{facts.join(", ")}</p>
      <p className="font-mono text-xs break-all text-muted-foreground">
        {picture.scene_id}
      </p>
      <InEvidence sha256={picture.sha256} caseId={caseId}>
        {label} in Evidence
      </InEvidence>
    </div>
  )
}

function InEvidence({
  sha256,
  caseId,
  children,
}: {
  sha256: string
  caseId: string
  children: React.ReactNode
}) {
  return (
    <EvidenceLink
      caseId={caseId}
      sha256={sha256}
      className="w-fit text-sm text-accent-foreground hover:underline"
    >
      {children}
    </EvidenceLink>
  )
}

/** What a model made of the two pictures, each change with the number of its box on them. */
function Findings({ change }: { change: SceneChange }) {
  const hidden = Math.round(change.hidden_share * 100)
  return (
    <div className="flex flex-col gap-2 border-t pt-4">
      <h3 className="font-semibold">{VERDICT[change.verdict]}</h3>
      {change.verdict_note ? <p>{change.verdict_note}</p> : null}
      {change.summary ? <p>{change.summary}</p> : null}
      {change.changes.length ? (
        <ol className="flex flex-col gap-2">
          {change.changes.map((c, i) => (
            <li key={i} className="flex gap-2">
              <span className="w-5 shrink-0 text-right font-semibold tabular-nums">
                {i + 1}
              </span>
              <span className="flex min-w-0 flex-col">
                <span className="break-words">
                  {c.what}, about {groundSize(c.size_m)}
                </span>
                <span className="text-sm break-words text-text-secondary">
                  Before: {c.before}. After: {c.after}.
                </span>
              </span>
            </li>
          ))}
        </ol>
      ) : null}
      {change.not_counted.length ? (
        <p className="text-sm text-muted-foreground">
          Not counted, as season, light or weather:{" "}
          {change.not_counted.join("; ")}
        </p>
      ) : null}
      {hidden > 0 ? (
        <p className="text-sm text-muted-foreground">
          {hidden}% of the place is hidden in one of the pictures.
        </p>
      ) : null}
      {change.model ? (
        <p className="text-sm text-muted-foreground">
          Written by {change.model}. Check it against the pictures.
        </p>
      ) : null}
    </div>
  )
}

// ---- a saved comparison ----

function ComparisonPanel({
  saved,
  caseId,
}: {
  saved: Comparison
  caseId: string
}) {
  return (
    <section aria-label="Before and after" className={PANEL}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-base">
          Saved in Evidence as one picture with both dates, {apart(saved)}{" "}
          apart.
        </p>
        <InEvidence sha256={saved.sha256} caseId={caseId}>
          Comparison in Evidence
        </InEvidence>
      </div>
      <SwipeView
        pair={saved}
        caseId={caseId}
        width={saved.layout.picture_width}
        height={saved.layout.picture_height}
      />
      <PairFacts pair={saved} caseId={caseId} />
    </section>
  )
}

// ---- the scenes of a search ----

const OPTICAL_STYLES = ["true_color", "false_color", "swir"]
const RADAR_STYLES = ["radar", "radar_gray"]

function ScenesPanel({
  scenes,
  box,
  caseId,
}: {
  scenes: Scene[]
  box: Bbox
  caseId: string
}) {
  const adapters = useQuery(listAdaptersOptions())
  const tool = adapters.data?.find((a) => a.name === HISTORY_ADAPTER)
  const [chosen, setChosen] = React.useState<string[]>([])
  const [style, setStyle] = React.useState("")
  const draw = useStartJob(caseId)

  const full = chosen.length >= MAX_PICTURES
  const picked = scenes.filter((s) => chosen.includes(s.id))
  const kinds = new Set(picked.map((s) => s.collection))
  const styles =
    kinds.size !== 1
      ? []
      : kinds.has("sentinel-2-l2a")
        ? OPTICAL_STYLES
        : RADAR_STYLES
  // A style of the other kind of satellite doesn't stay chosen.
  const used = styles.includes(style) ? style : (styles[0] ?? null)

  const toggle = (id: string, on: boolean) =>
    setChosen((all) => (on ? [...all, id] : all.filter((x) => x !== id)))

  return (
    <section aria-label="Scenes" className={PANEL}>
      <p className="text-base text-muted-foreground">
        Choose up to {MAX_PICTURES} scenes to draw over the area you searched,
        then compare two of them.
      </p>
      <ul className="flex max-h-[28rem] flex-col gap-1.5 overflow-y-auto">
        {scenes.map((s) => {
          const on = chosen.includes(s.id)
          return (
            <li key={s.id}>
              <label className="flex items-center gap-3 rounded-lg border px-3 py-2 text-base has-checked:border-primary has-checked:bg-selection">
                <input
                  type="checkbox"
                  checked={on}
                  disabled={!on && full}
                  onChange={(e) => toggle(s.id, e.target.checked)}
                  className="size-4 accent-primary"
                />
                <span className="flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-4">
                  <span className="font-medium tabular-nums">
                    {s.acquired_at ? takenAt(s.acquired_at) : s.id}
                  </span>{" "}
                  <span className="text-sm text-muted-foreground tabular-nums">
                    {sceneFacts(s)}
                  </span>
                </span>
              </label>
            </li>
          )
        })}
      </ul>
      <div className="flex flex-wrap items-center gap-3 border-t pt-4">
        {styles.length ? (
          <label className="flex items-center gap-2 text-base">
            Style
            <select
              value={used ?? ""}
              onChange={(e) => setStyle(e.target.value)}
              className={SELECT}
            >
              {styles.map((s) => (
                <option key={s} value={s}>
                  {STYLE_LABEL[s]}
                </option>
              ))}
            </select>
          </label>
        ) : null}
        <Button
          disabled={!picked.length || !tool?.enabled || draw.pending}
          onClick={() =>
            draw.start({
              adapters: [HISTORY_ADAPTER],
              input: {
                bbox: box,
                scene_ids: picked.map((s) => s.id),
                style: used,
              },
            })
          }
        >
          {draw.pending ? <Spinner /> : null}
          {picked.length === 0
            ? "Draw scenes"
            : picked.length === 1
              ? "Draw 1 scene"
              : `Draw ${picked.length} scenes`}
        </Button>
        {tool && !tool.enabled ? (
          <p className="min-w-0 flex-1 basis-60 text-base text-muted-foreground">
            Drawing is off ({tool.off_reason}).
          </p>
        ) : null}
      </div>
      <Failure text={draw.error} />
    </section>
  )
}

function sceneFacts(s: Scene): string {
  return [
    satelliteName(s),
    s.cloud_cover === null ? null : `${Math.round(s.cloud_cover)}% cloud`,
    s.coverage === null
      ? null
      : `covers ${Math.round(s.coverage * 100)}% of the area`,
  ]
    .filter(Boolean)
    .join(", ")
}
