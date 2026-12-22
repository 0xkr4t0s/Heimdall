import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import {
  ChevronRightIcon,
  FilmIcon,
  ImageIcon,
  TriangleAlertIcon,
} from "lucide-react"

import { ApiError, errorMessage } from "@/api/errors"
import { getTimelineOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { MediaTimeline, TimeClaim } from "@/api/gen/types.gen"
import { Segmented } from "@/components/segmented"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  bands,
  claimText,
  domainOf,
  estimateText,
  firmText,
  KIND,
  marks,
  showsUtc,
  ticks,
  TRUST,
  type Domain,
  type Mark,
  type Trust,
} from "./model"

// MV-018: every time claim about each media item of the case, with its evidence and trust, on one
// time axis. Everything the axis shows is also in words beside it.

/** Text beside the axis; below `md` the axis goes under the text. */
const ROW = "grid gap-x-5 gap-y-2 md:grid-cols-[minmax(280px,2fr)_3fr]"

/** Pages of one item shown before "Show more". */
const PAGES = 3

export function TimelinePage({ caseId }: { caseId: string }) {
  const timeline = useQuery(getTimelineOptions({ path: { case_id: caseId } }))
  const [toggled, setToggled] = React.useState<Record<string, boolean>>({})
  const [range, setRange] = React.useState<"all" | "open">("all")

  if (timeline.isPending) return <Skeleton className="h-64 w-full" />
  if (timeline.isError) {
    // The case itself loaded, so a 404 means that the server has no such route.
    const missing =
      timeline.error instanceof ApiError && timeline.error.status === 404
    return missing ? (
      <Notice title="This server has no timeline yet">
        The timeline comes with the Rust server, and this one still runs the
        Python server. Until the switch, file dates and search results are in
        the Jobs tab.
      </Notice>
    ) : (
      <p className="text-destructive">{errorMessage(timeline.error)}</p>
    )
  }
  const { items } = timeline.data
  if (items.length === 0)
    return (
      <Notice title="No media yet">
        Upload an image or a video in the Evidence tab, or download one with a
        job. Every date that the case finds about it is collected here.
      </Notice>
    )

  const isOpen = (sha: string) => toggled[sha] ?? sha === items[0]?.sha256
  const open = items.filter((i) => isOpen(i.sha256))
  const domain = domainOf(range === "open" && open.length > 0 ? open : items)

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
        <p className="max-w-2xl text-muted-foreground">
          When each image and video was made, as far as its dates can tell.
          Earliest first. Open an item to see every date and where it comes
          from.
        </p>
        <div className="flex-1" />
        <Segmented
          label="Time range"
          value={range}
          options={[
            { value: "all", label: "All media" },
            { value: "open", label: "Open items" },
          ]}
          onChange={setRange}
        />
      </div>
      <div className="rounded-xl border bg-card">
        <div className={cn(ROW, "items-end border-b px-5 py-3")}>
          <Legend />
          {domain ? <Axis domain={domain} /> : null}
        </div>
        <ul aria-label="Media by time">
          {items.map((item) => (
            <MediaRow
              key={item.sha256}
              caseId={caseId}
              item={item}
              domain={domain}
              open={isOpen(item.sha256)}
              onToggle={() =>
                setToggled((t) => ({
                  ...t,
                  [item.sha256]: !isOpen(item.sha256),
                }))
              }
            />
          ))}
        </ul>
      </div>
    </div>
  )
}

function Notice({
  title,
  children,
}: {
  title: string
  children: React.ReactNode
}) {
  return (
    <Empty className="border bg-card">
      <EmptyHeader>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{children}</EmptyDescription>
      </EmptyHeader>
    </Empty>
  )
}

function Legend() {
  return (
    <ul
      aria-label="Legend"
      className="flex flex-wrap gap-x-4 gap-y-1.5 text-[13px] text-muted-foreground"
    >
      {(["high", "medium", "low"] as const).map((trust) => (
        <li key={trust} className="flex items-center gap-1.5">
          <Dot trust={trust} />
          {TRUST[trust]}
        </li>
      ))}
      <li className="flex items-center gap-1.5">
        <Dot trust="low" setAside />
        Set aside
      </li>
      <li className="flex items-center gap-1.5">
        <span aria-hidden="true" className={cn("h-3 w-5 rounded-sm", BAND)} />
        Best estimate
      </li>
    </ul>
  )
}

/** The axis labels, thinned out by the width they get. */
function Axis({ domain }: { domain: Domain }) {
  const all = ticks(domain, 7)
  return (
    <div aria-hidden="true" className="relative h-5 text-xs tabular-nums">
      {all.map((t, i) => (
        <span
          key={t.at}
          className={cn(
            "absolute bottom-0 -translate-x-1/2 whitespace-nowrap text-muted-foreground",
            i % 2 === 1 && "max-lg:hidden",
            (t.at < 3 || t.at > 97) && "hidden"
          )}
          style={{ left: `${t.at}%` }}
        >
          {t.label}
        </span>
      ))}
      <span className="sr-only">{showsUtc() ? "UTC" : "Local time"}</span>
    </div>
  )
}

const BAND = "bg-primary/20 dark:bg-primary/40"

/** One line of the axis: the grid, what the estimate leaves possible, and the claims' marks. */
function Lane({
  item,
  claims,
  domain,
  className,
}: {
  item: MediaTimeline
  claims: TimeClaim[]
  domain: Domain
  className?: string
}) {
  return (
    <div
      aria-hidden="true"
      data-testid="lane"
      className={cn("relative h-9 min-w-0", className)}
    >
      {ticks(domain, 7).map((t) => (
        <span
          key={t.at}
          className="absolute inset-y-0 w-px bg-border"
          style={{ left: `${t.at}%` }}
        />
      ))}
      {bands(item.best, domain).map((b) => (
        <span
          key={b.from}
          className={cn(
            "absolute inset-y-1.5 min-w-1 rounded-r-sm",
            BAND,
            !b.open && "rounded-l-sm"
          )}
          style={{ left: `${b.from}%`, width: `${b.to - b.from}%` }}
        />
      ))}
      {/* The most trusted on top. */}
      {[...claims].reverse().flatMap((claim) =>
        marks(claim, domain, claims.length > 1).map((mark, i) => (
          <Tooltip key={`${claim.id}/${i}`}>
            <TooltipTrigger
              render={<span className={HIT[mark.shape]} style={place(mark)} />}
            >
              <Shape mark={mark} claim={claim} />
            </TooltipTrigger>
            <TooltipContent className="flex-col items-start gap-0.5">
              <span className="font-semibold">{claimText(claim)}</span>
              <span>
                {KIND[claim.kind]}, {TRUST[claim.trust].toLowerCase()}
                {setAside(claim) ? ", set aside" : ""}
              </span>
            </TooltipContent>
          </Tooltip>
        ))
      )}
    </div>
  )
}

/** The part of the lane that answers to the pointer: larger than the mark. */
const HIT: Record<Mark["shape"], string> = {
  point:
    "absolute top-1/2 flex size-6 -translate-x-1/2 -translate-y-1/2 items-center justify-center",
  span: "absolute top-1/2 flex h-6 -translate-y-1/2 items-center",
  outside:
    "absolute top-1/2 flex size-6 -translate-y-1/2 items-center justify-center",
}

function place(mark: Mark): React.CSSProperties {
  switch (mark.shape) {
    case "point":
      return { left: `${mark.at}%` }
    case "span":
      return { left: `${mark.from}%`, width: `${mark.to - mark.from}%` }
    case "outside":
      return mark.side === "before" ? { left: 0 } : { right: 0 }
  }
}

function Shape({ mark, claim }: { mark: Mark; claim: TimeClaim }) {
  const aside = setAside(claim)
  switch (mark.shape) {
    case "point":
      return <Dot trust={claim.trust} setAside={aside} />
    case "span":
      return (
        <span
          className={cn(
            "h-2 w-full rounded-full border-2 ring-2 ring-card",
            tone(claim.trust, aside)
          )}
        />
      )
    case "outside":
      return (
        <ChevronRightIcon
          className={cn(
            "size-4",
            aside ? "text-warning" : "text-accent-foreground",
            mark.side === "before" && "rotate-180"
          )}
        />
      )
  }
}

/** It says when the media was made, but can't be true together with more trusted claims. */
const setAside = (claim: TimeClaim) =>
  !claim.used && claim.relation !== "reference"

/** Trust is how filled a mark is, so it reads without colour. */
const FILL: Record<Trust, string> = {
  high: "border-accent-foreground bg-accent-foreground",
  medium:
    "border-accent-foreground bg-[linear-gradient(to_top,var(--accent-foreground)_50%,var(--card)_50%)]",
  low: "border-accent-foreground bg-card",
}

const tone = (trust: Trust, aside: boolean) =>
  aside ? "border-warning bg-card" : FILL[trust]

function Dot({
  trust,
  setAside: aside = false,
}: {
  trust: Trust
  setAside?: boolean
}) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "size-3 shrink-0 border-2 ring-2 ring-card",
        aside ? "rotate-45 rounded-[2px]" : "rounded-full",
        tone(trust, aside)
      )}
    />
  )
}

function MediaRow({
  caseId,
  item,
  domain,
  open,
  onToggle,
}: {
  caseId: string
  item: MediaTimeline
  domain: Domain | null
  open: boolean
  onToggle: () => void
}) {
  const panel = React.useId()
  const name = item.name ?? shortHash(item.sha256)
  const conflicts = item.claims.filter(setAside).length
  return (
    <li className="border-b last:border-b-0">
      <div className={cn(ROW, "items-center px-5 py-3")}>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={panel}
          onClick={onToggle}
          className="flex min-w-0 items-center gap-3 rounded-lg text-left"
        >
          <ChevronRightIcon
            aria-hidden="true"
            className={cn(
              "size-4 shrink-0 text-muted-foreground transition-transform",
              open && "rotate-90"
            )}
          />
          <Thumbnail caseId={caseId} item={item} />
          <span className="flex min-w-0 flex-col gap-0.5">
            <span className="truncate font-semibold" title={name}>
              {name}
            </span>
            <span className="text-[13px] text-text-secondary">
              {estimateText(item.best)}
            </span>
            <span className="mt-0.5 flex flex-wrap gap-1.5">
              {item.best.trust ? (
                <Badge variant="secondary">{TRUST[item.best.trust]}</Badge>
              ) : null}
              {conflicts > 0 ? (
                <Badge className="bg-warning-muted text-warning">
                  <TriangleAlertIcon />
                  {conflicts === 1
                    ? "1 date doesn't fit"
                    : `${conflicts} dates don't fit`}
                </Badge>
              ) : null}
            </span>
          </span>
        </button>
        {domain ? (
          <Lane item={item} claims={item.claims} domain={domain} />
        ) : null}
      </div>
      <div id={panel} hidden={!open}>
        {open ? <Claims caseId={caseId} item={item} domain={domain} /> : null}
      </div>
    </li>
  )
}

function Thumbnail({ caseId, item }: { caseId: string; item: MediaTimeline }) {
  const Icon = item.media_kind === "video" ? FilmIcon : ImageIcon
  const [broken, setBroken] = React.useState(false)
  return (
    <span className="flex h-11 w-16 shrink-0 items-center justify-center overflow-hidden rounded-md bg-media text-white/70">
      {item.media_kind === "image" && !broken ? (
        <img
          src={`/api/evidence/${item.sha256}/content?case_id=${encodeURIComponent(caseId)}`}
          alt=""
          loading="lazy"
          onError={() => setBroken(true)}
          className="size-full object-cover"
        />
      ) : (
        <Icon aria-hidden="true" className="size-5" />
      )}
    </span>
  )
}

function Claims({
  caseId,
  item,
  domain,
}: {
  caseId: string
  item: MediaTimeline
  domain: Domain | null
}) {
  const [allPages, setAllPages] = React.useState(false)
  const firm = firmText(item)
  const pages = item.claims.filter((c) => c.kind === "first_seen")
  // Whatever the estimate rests on, and what doesn't fit, always shows.
  const hidden = new Set(
    allPages
      ? []
      : pages
          .slice(PAGES)
          .filter((c) => !item.best.basis.includes(c.id) && !setAside(c))
          .map((c) => c.id)
  )
  const names = new Map(item.claims.map((c) => [c.id, c]))
  return (
    <div className="flex flex-col border-t bg-muted">
      {firm ? (
        <p className="px-5 pt-3 text-[13px] text-text-secondary md:pl-12">
          Without low-trust dates: {lowerFirst(firm)}.
        </p>
      ) : null}
      <ul aria-label={`Dates of ${item.name ?? shortHash(item.sha256)}`}>
        {item.claims
          .filter((c) => !hidden.has(c.id))
          .map((claim) => (
            <li
              key={claim.id}
              className={cn(ROW, "border-b px-5 py-3 last:border-b-0")}
            >
              <ClaimText
                caseId={caseId}
                item={item}
                claim={claim}
                conflicts={claim.conflicts_with.flatMap(
                  (id) => names.get(id) ?? []
                )}
              />
              {domain ? (
                <Lane item={item} claims={[claim]} domain={domain} />
              ) : null}
            </li>
          ))}
      </ul>
      {hidden.size > 0 ? (
        <div className="border-t px-5 py-3 md:pl-12">
          <Button variant="outline" size="sm" onClick={() => setAllPages(true)}>
            Show {hidden.size} more {hidden.size === 1 ? "page" : "pages"}
          </Button>
        </div>
      ) : null}
    </div>
  )
}

const lowerFirst = (text: string) =>
  text.charAt(0).toLowerCase() + text.slice(1)

const LINK = "text-accent-foreground underline-offset-4 hover:underline"

function ClaimText({
  caseId,
  item,
  claim,
  conflicts,
}: {
  caseId: string
  item: MediaTimeline
  claim: TimeClaim
  conflicts: TimeClaim[]
}) {
  return (
    <div className="flex min-w-0 flex-col gap-1 text-[13px] md:pl-7">
      <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <span className="font-semibold">{KIND[claim.kind]}</span>
        <span className="flex items-center gap-1.5 text-muted-foreground">
          <Dot trust={claim.trust} setAside={setAside(claim)} />
          {TRUST[claim.trust]}
        </span>
        {item.best.basis.includes(claim.id) ? (
          <Badge variant="secondary">Sets the estimate</Badge>
        ) : null}
      </span>
      <span className="text-sm">{claimText(claim)}</span>
      <span className="break-words text-text-secondary">{claim.source}</span>
      <span className="text-muted-foreground">{claim.reason}</span>
      {conflicts.length > 0 ? (
        <span className="flex gap-1.5 text-warning">
          <TriangleAlertIcon
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0"
          />
          <span>
            {setAside(claim) ? "Set aside: it can't" : "Can't"} be true together
            with{" "}
            {conflicts
              .map(
                (c) =>
                  `${lowerFirst(KIND[c.kind])} (${lowerFirst(claimText(c))})`
              )
              .join(" or ")}
            .
          </span>
        </span>
      ) : null}
      <span className="flex flex-wrap gap-x-3.5 gap-y-1">
        {claim.evidence_sha256 ? (
          <Link
            to="/cases/$caseId/evidence"
            params={{ caseId }}
            search={{ sha: claim.evidence_sha256 }}
            className={LINK}
          >
            Evidence{" "}
            <span className="font-mono text-xs">
              {shortHash(claim.evidence_sha256)}
            </span>
          </Link>
        ) : claim.evidence_deleted ? (
          <span className="text-muted-foreground">
            Its evidence was deleted
          </span>
        ) : null}
        {claim.job_id ? (
          <Link
            to="/cases/$caseId/jobs/$jobId"
            params={{ caseId, jobId: claim.job_id }}
            className={LINK}
          >
            Job
          </Link>
        ) : null}
        {claim.investigation_id ? (
          <Link
            to="/cases/$caseId/geolocate/$investigationId"
            params={{ caseId, investigationId: claim.investigation_id }}
            className={LINK}
          >
            Geolocation
          </Link>
        ) : null}
        {claim.url ? (
          <a
            href={claim.url}
            target="_blank"
            rel="noreferrer noopener"
            className={LINK}
          >
            Open page
          </a>
        ) : null}
      </span>
    </div>
  )
}
