import * as React from "react"
import { Link } from "@tanstack/react-router"

import type { NearbyHit } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { formatDate } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  distanceText,
  doubt,
  facts,
  KIND_LABEL,
  pageOf,
  placeText,
  timeText,
  type Kind,
} from "./model"

const LINK = "text-accent-foreground hover:underline"
const PAGE = 100
const VISITS = 5

export const KIND_DOT: Record<Kind, string> = {
  aircraft: "bg-foreground",
  ship: "bg-chart-2",
  conflict_event: "bg-chart-3",
  fire: "bg-chart-4",
  satellite_scene: "bg-chart-5",
  media: "bg-primary",
}

/** What the page knows and does about one hit of the list. */
export type HitActions = {
  caseId: string
  sourceTitle: (hit: NearbyHit) => string
  /** The entity a hit is in the case's graph, by its id; undefined while that isn't known. */
  added: Map<string, string> | undefined
  /** The hit being added, and what went wrong with the last. */
  adding: string | null
  failed: { id: string; message: string } | null
  /** Undefined: the case takes nothing new. */
  onAdd?: (hit: NearbyHit) => void
}

/** The hits by time. The chosen one opens, wherever it was chosen. */
export function HitList({
  hits,
  selected,
  onSelect,
  actions,
}: {
  hits: NearbyHit[]
  selected: string | null
  onSelect: (hit: NearbyHit | null) => void
  actions: HitActions
}) {
  const [most, setMost] = React.useState(PAGE)
  // One chosen on the map can be farther down than the list goes.
  const at = selected ? hits.findIndex((h) => h.id === selected) : -1
  const shown = hits.slice(0, Math.max(most, at + 1))
  const open = React.useRef<HTMLLIElement>(null)
  React.useEffect(() => {
    if (selected) open.current?.scrollIntoView?.({ block: "nearest" })
  }, [selected])
  return (
    <>
      <ol aria-label="Results by time" className="flex flex-col gap-1.5">
        {shown.map((hit) => {
          const chosen = hit.id === selected
          const unsure = doubt(hit)
          return (
            <li
              key={hit.id}
              ref={chosen ? open : undefined}
              className={cn(
                "flex flex-col gap-2 rounded-lg border p-2.5",
                chosen && "border-primary bg-selection"
              )}
            >
              <button
                type="button"
                aria-expanded={chosen}
                onClick={() => onSelect(chosen ? null : hit)}
                className="flex flex-col items-start gap-0.5 rounded-sm text-left"
              >
                <span className="text-sm text-text-secondary tabular-nums">
                  <When hit={hit} />
                </span>
                <span className="flex max-w-full items-baseline gap-2">
                  <span
                    aria-hidden="true"
                    className={cn(
                      "size-2.5 shrink-0 rounded-full",
                      KIND_DOT[hit.kind]
                    )}
                  />
                  <span className="min-w-0 font-medium break-words">
                    {hit.title}
                  </span>
                </span>
                <span className="text-sm text-text-secondary">
                  {KIND_LABEL[hit.kind].one}, {distanceText(hit).toLowerCase()}
                </span>
                {unsure ? (
                  <span className="text-sm text-muted-foreground">
                    {unsure}
                  </span>
                ) : null}
              </button>
              {chosen ? <Details hit={hit} actions={actions} /> : null}
            </li>
          )
        })}
      </ol>
      {shown.length < hits.length ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          onClick={() => setMost(shown.length + PAGE)}
        >
          Show more ({(hits.length - shown.length).toLocaleString("en")} left)
        </Button>
      ) : null}
    </>
  )
}

function When({ hit }: { hit: NearbyHit }) {
  const { from, to } = hit
  if (hit.time_basis === "undated")
    return to ? (
      <>
        Undated, there by <Time value={to} />
      </>
    ) : (
      <>Undated</>
    )
  // The span is the day of the report and the one before.
  if (hit.time_basis === "news_day" && to)
    return <>Reported on {formatDate(to)}</>
  return <Span from={from} to={to} />
}

function Span({ from, to }: { from: string | null; to: string | null }) {
  if (from && from === to) return <Time value={from} />
  return (
    <>
      {from ? <Time value={from} /> : "Unknown"} to{" "}
      {to ? <Time value={to} /> : "still going on when last looked at"}
    </>
  )
}

function Details({ hit, actions }: { hit: NearbyHit; actions: HitActions }) {
  const { caseId, added, adding, failed, onAdd } = actions
  const page = pageOf(hit)
  const entity = added?.get(hit.id)
  // A file of this case is in it already, whether or not the graph has it.
  const here = hit.case?.id === caseId
  const ours = hit.kind === "media" && here
  const visits = hit.visits.length > 1 ? hit.visits : []
  return (
    <div className="flex flex-col gap-2 text-sm">
      <p className="text-text-secondary">
        {placeText(hit)} {timeText(hit)}
      </p>
      {facts(hit).length ? (
        <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-0.5">
          {facts(hit).map((f) => (
            <React.Fragment key={f.label}>
              <dt className="text-muted-foreground">{f.label}</dt>
              <dd className="break-words">{f.value}</dd>
            </React.Fragment>
          ))}
        </dl>
      ) : null}
      {visits.length ? (
        <div>
          <p className="text-muted-foreground">
            In the place {visits.length === 50 ? "at least " : ""}
            {visits.length} times:
          </p>
          <ul>
            {visits.slice(0, VISITS).map((v) => (
              <li key={v.from} className="tabular-nums">
                <Span from={v.from} to={v.to} />
              </li>
            ))}
          </ul>
          {visits.length > VISITS ? (
            <p className="text-muted-foreground">
              and {visits.length - VISITS} more
            </p>
          ) : null}
        </div>
      ) : null}
      <p className="text-muted-foreground">
        From {actions.sourceTitle(hit)}
        {hit.case && !here ? (
          <>
            , in the case{" "}
            <Link
              to="/cases/$caseId"
              params={{ caseId: hit.case.id }}
              className={LINK}
            >
              {hit.case.title}
            </Link>
          </>
        ) : null}
        .
      </p>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        {page ? (
          <a
            href={page}
            target="_blank"
            rel="noreferrer noopener"
            className={LINK}
          >
            Open the page
          </a>
        ) : null}
        {hit.case && hit.evidence_sha256 ? (
          <EvidenceLink
            caseId={hit.case.id}
            sha256={hit.evidence_sha256}
            className={LINK}
          >
            Evidence
          </EvidenceLink>
        ) : null}
        {entity ? (
          <>
            <Link
              to="/cases/$caseId/graph"
              params={{ caseId }}
              search={{ root: entity }}
              className={LINK}
            >
              Graph
            </Link>
            <span className="text-muted-foreground">In this case</span>
          </>
        ) : ours ? (
          <span className="text-muted-foreground">In this case</span>
        ) : onAdd ? (
          <Button
            size="sm"
            disabled={adding !== null}
            onClick={() => onAdd(hit)}
          >
            {adding === hit.id ? <Spinner /> : null}
            Add to the case
          </Button>
        ) : null}
      </div>
      {failed?.id === hit.id ? (
        <p role="alert" className="break-words text-destructive">
          Couldn't add it: {failed.message} You can try again; nothing is added
          twice.
        </p>
      ) : null}
    </div>
  )
}
