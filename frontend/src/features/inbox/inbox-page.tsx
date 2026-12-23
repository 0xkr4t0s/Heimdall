import * as React from "react"
import { Link } from "@tanstack/react-router"
import {
  BellIcon,
  BotIcon,
  CopyIcon,
  InboxIcon,
  ImagesIcon,
  MonitorIcon,
  SparklesIcon,
} from "lucide-react"

import { errorMessage } from "@/api/errors"
import type { InboxOut } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { evidenceUrl } from "@/features/geolocate/model"
import { mayBeByRule } from "@/features/rules/model"
import { RuleSuffix } from "@/features/rules/started-by"
import { formatTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { keyFor } from "./keys"
import {
  ago,
  count,
  describe,
  inOrder,
  investigationTitle,
  isCaseInvestigation,
  nextAfter,
  outcome,
  summary,
  workTitle,
} from "./model"
import { useNotifySetting } from "./notifications"
import { useInbox, type Inbox, type WaitingItem } from "./use-inbox"
import { isLater, setLater, useVisit, type Visit } from "./visit"
import { WaitingDetail } from "./waiting-detail"

/** How many ended jobs show before "Show all". */
const FINISHED_SHOWN = 8

// UI-007: everything that needs the operator, across cases, as a list worked from top to bottom with
// the keyboard: the chosen item's detail and its action are beside it. Under it, what is running and
// what ended since the last visit.
export function InboxPage({
  openId,
  onOpen,
}: {
  /** The item to show first, when it still waits. */
  openId?: string
  onOpen: (id: string) => void
}) {
  const { query, inbox } = useInbox()

  return (
    <div className="flex min-h-full flex-col">
      <PageHeader
        title="Waiting for you"
        description={
          inbox ? (inbox.total ? summary(inbox) : "Nothing now") : undefined
        }
        actions={<NotifySwitch />}
      />
      {query.isError && !query.data ? (
        <p role="alert" className="px-6 py-7 text-destructive md:px-10">
          Couldn't load what waits: {errorMessage(query.error)}
        </p>
      ) : !inbox || !query.data ? (
        <div className="flex flex-col gap-3 px-6 py-7 md:px-10">
          <Skeleton className="h-20 w-full" />
          <Skeleton className="h-20 w-full" />
        </div>
      ) : (
        <Lists inbox={inbox} out={query.data} openId={openId} onOpen={onOpen} />
      )}
    </div>
  )
}

function NotifySwitch() {
  const { on, problem, set } = useNotifySetting()
  return (
    <div className="flex max-w-sm flex-col items-end gap-1">
      <label className="flex items-center gap-2.5 text-sm text-muted-foreground">
        Tell me when I'm in another tab
        <Switch
          checked={on}
          disabled={problem !== null}
          onCheckedChange={(next) => void set(next)}
        />
      </label>
      {problem ? (
        <p className="text-right text-xs text-muted-foreground">{problem}</p>
      ) : null}
    </div>
  )
}

function Lists({
  inbox,
  out,
  openId,
  onOpen,
}: {
  inbox: Inbox
  out: InboxOut
  openId: string | undefined
  onOpen: (id: string) => void
}) {
  const visit = useVisit()
  const items = React.useMemo(
    () => inOrder(inbox.waiting, visit),
    [inbox.waiting, visit]
  )
  // The open item stays open while others come and go. Once it is dealt with, the one that took its
  // place opens.
  const [open, setOpen] = React.useState({ id: openId, index: 0 })
  const found = items.findIndex((w) => w.id === open.id)
  const index = found >= 0 ? found : Math.min(open.index, items.length - 1)
  const item: WaitingItem | undefined = items[index]
  if (item && (item.id !== open.id || index !== open.index))
    setOpen({ id: item.id, index })

  const show = (next: WaitingItem) => {
    setOpen({ id: next.id, index: items.indexOf(next) })
    onOpen(next.id)
  }
  const later = item ? isLater(visit, item) : false
  const putOff = () => {
    if (!item) return
    const next = later ? undefined : nextAfter(items, item.id, visit)
    setLater(item, !later)
    if (next) show(next)
  }

  return (
    <div className="grid flex-1 content-start bg-card lg:grid-cols-[minmax(0,1fr)_minmax(22rem,36%)] lg:grid-rows-[auto_1fr]">
      {item ? (
        <>
          <WaitingList
            items={items}
            open={item}
            visit={visit}
            now={out.computed_at}
            onOpen={show}
          />
          <aside
            aria-label="Chosen item"
            className="border-b bg-background p-5 lg:col-start-2 lg:row-span-2 lg:row-start-1 lg:border-b-0 lg:border-l"
          >
            <div className="lg:sticky lg:top-5">
              <WaitingDetail
                key={`${item.id}@${item.since}`}
                item={item}
                now={out.computed_at}
                later={later}
                onLater={putOff}
              />
            </div>
          </aside>
        </>
      ) : (
        <Nothing out={out} paused={inbox.paused.length} />
      )}
      <div className={cn("min-w-0 pb-8", !item && "lg:col-span-2")}>
        {inbox.waiting.length < inbox.total ? (
          <p className="border-b px-5 py-3 text-sm text-muted-foreground">
            The first {inbox.waiting.length.toLocaleString("en")} of{" "}
            {inbox.total.toLocaleString("en")} are listed. The rest move up as
            you go.
          </p>
        ) : null}
        <Running out={out} />
        <Paused inbox={inbox} now={out.computed_at} />
        <Finished out={out} since={visit.since} />
      </div>
    </div>
  )
}

const ICON = {
  run: MonitorIcon,
  alerts: BellIcon,
  recipe: ImagesIcon,
  investigation: BotIcon,
  proposals: SparklesIcon,
  merge: CopyIcon,
} satisfies Record<WaitingItem["kind"], React.ComponentType>

function WaitingList({
  items,
  open,
  visit,
  now,
  onOpen,
}: {
  items: WaitingItem[]
  open: WaitingItem
  visit: Visit
  now: string
  onOpen: (item: WaitingItem) => void
}) {
  const sourceTitle = useSourceTitle()
  const list = React.useRef<HTMLDivElement>(null)

  // Arrow keys work without clicking into the list first.
  const move = React.useEffectEvent((event: KeyboardEvent) => {
    const at = items.indexOf(open)
    const to = {
      arrowdown: at + 1,
      arrowup: at - 1,
      home: 0,
      end: items.length - 1,
    }[keyFor(event) ?? ""]
    if (to === undefined) return
    event.preventDefault()
    const next = items[to]
    if (!next) return
    onOpen(next)
    list.current?.querySelectorAll<HTMLElement>("[role=option]")[to]?.focus()
  })
  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => move(event)
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])

  return (
    <div
      ref={list}
      role="listbox"
      aria-label="Waiting for you"
      className="min-w-0"
    >
      {items.map((w) => {
        const { title, detail } = describe(w, sourceTitle)
        const chosen = w === open
        return (
          <div
            key={w.id}
            role="option"
            aria-selected={chosen}
            tabIndex={chosen ? 0 : -1}
            onClick={() => onOpen(w)}
            className={cn(
              "flex cursor-pointer items-center gap-3.5 border-b py-3 pr-5 pl-4 outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
              chosen
                ? "bg-accent shadow-[inset_3px_0_0_var(--primary)]"
                : "hover:bg-muted"
            )}
          >
            <Thumb item={w} />
            <span className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span className="font-semibold break-words">{title}</span>
              {detail ? (
                <span className="line-clamp-2 text-sm text-muted-foreground">
                  {detail}
                </span>
              ) : null}
              <span className="truncate text-xs text-muted-foreground">
                {w.case?.title ?? "Across cases"}
                <WaitingRule item={w} />
              </span>
            </span>
            <span className="flex shrink-0 flex-col items-end gap-0.5 text-xs text-muted-foreground">
              <Ago value={w.since} now={now} />
              {isLater(visit, w) ? <span>Later</span> : null}
            </span>
          </div>
        )
      })}
    </div>
  )
}

/** Which rule started what waits here (CORE-016). */
function WaitingRule({ item: w }: { item: WaitingItem }) {
  switch (w.kind) {
    case "run":
      return (
        <RuleSuffix jobId={w.job_id} investigationId={w.investigation_id} />
      )
    case "recipe":
      return <RuleSuffix jobId={w.job_id} />
    case "investigation":
      return <RuleSuffix investigationId={w.investigation_id} />
    default:
      return null
  }
}

/** The case of a job, and the rule that started it. */
function JobSub({
  job,
}: {
  job: { job_id: string; recipe: string | null; case: { title: string } }
}) {
  return (
    <>
      {job.case.title}
      {mayBeByRule(job.recipe) ? <RuleSuffix jobId={job.job_id} /> : null}
    </>
  )
}

function Ago({ value, now }: { value: string; now: string }) {
  const { text, title } = formatTime(value)
  return (
    <time dateTime={value} title={text === title ? text : `${text} (${title})`}>
      <span className="sr-only">Waiting </span>
      {ago(value, now)}
    </time>
  )
}

function Thumb({ item }: { item: WaitingItem }) {
  // A video's file is no picture; then the icon stands in for it.
  const [broken, setBroken] = React.useState(false)
  const Icon = ICON[item.kind]
  // One of a goal or a text has no picture.
  return item.kind === "investigation" &&
    item.subject &&
    !isCaseInvestigation(item) &&
    !broken ? (
    <img
      src={evidenceUrl(item.subject.sha256, item.case.id)}
      alt=""
      loading="lazy"
      onError={() => setBroken(true)}
      className="h-12 w-18 shrink-0 rounded-md bg-media object-cover"
    />
  ) : (
    <span
      aria-hidden="true"
      className="flex h-12 w-18 shrink-0 items-center justify-center rounded-md bg-secondary text-muted-foreground"
    >
      <Icon className="size-5" />
    </span>
  )
}

function Nothing({ out, paused }: { out: InboxOut; paused: number }) {
  const running = out.running_total
  return (
    <Empty className="rounded-none border-b border-solid py-14 lg:col-span-2">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <InboxIcon />
        </EmptyMedia>
        <EmptyTitle>Nothing is waiting for you</EmptyTitle>
        <EmptyDescription>
          {running
            ? `${count(running, "thing")} ${running === 1 ? "is" : "are"} running, listed below. What needs you shows up here by itself.`
            : paused
              ? "Nothing is running either. What you paused is listed below."
              : "Nothing is running either. Open a case to start something."}
        </EmptyDescription>
      </EmptyHeader>
      {running ? null : (
        <EmptyContent>
          <Link to="/cases" className={buttonVariants({ variant: "outline" })}>
            Open cases
          </Link>
        </EmptyContent>
      )}
    </Empty>
  )
}

function Section({
  title,
  children,
}: {
  title: string
  children: React.ReactNode
}) {
  const id = React.useId()
  return (
    <section aria-labelledby={id} className="pt-6">
      <h2 id={id} className="border-b px-5 pb-2 text-base font-semibold">
        {title}
      </h2>
      <ul>{children}</ul>
    </section>
  )
}

const rowClass =
  "flex flex-wrap items-center gap-x-4 gap-y-1 border-b px-5 py-2.5 outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"

function RowText({ title, sub }: { title: string; sub: React.ReactNode }) {
  return (
    <span className="flex min-w-0 flex-1 basis-60 flex-col">
      <span className="font-medium break-words">{title}</span>
      <span className="truncate text-xs text-muted-foreground">{sub}</span>
    </span>
  )
}

function Running({ out }: { out: InboxOut }) {
  const sourceTitle = useSourceTitle()
  if (!out.running.length) return null
  const more = out.running_total - out.running.length
  return (
    <Section title="Working now">
      {out.running.map((r) => (
        <li key={r.id}>
          {r.kind === "investigation" ? (
            <Link
              to={
                isCaseInvestigation(r)
                  ? "/cases/$caseId/investigations/$investigationId"
                  : "/cases/$caseId/geolocate/$investigationId"
              }
              params={{
                caseId: r.case.id,
                investigationId: r.investigation_id,
              }}
              className={rowClass}
            >
              <RowText
                title={investigationTitle(r)}
                sub={
                  <>
                    {r.case.title}
                    <RuleSuffix investigationId={r.investigation_id} />
                  </>
                }
              />
              <span className="text-sm text-muted-foreground">
                {!r.round
                  ? "Starting"
                  : isCaseInvestigation(r)
                    ? "Running"
                    : `Round ${r.round}`}
              </span>
            </Link>
          ) : (
            <Link
              to="/cases/$caseId/jobs/$jobId"
              params={{ caseId: r.case.id, jobId: r.job_id }}
              className={rowClass}
            >
              <RowText
                title={workTitle(r, sourceTitle)}
                sub={<JobSub job={r} />}
              />
              {r.runs > 1 ? (
                <Progress
                  value={(100 * r.runs_ended) / r.runs}
                  aria-label={`${workTitle(r, sourceTitle)}: runs done`}
                  className="w-30"
                />
              ) : null}
              <span className="text-sm text-muted-foreground tabular-nums">
                {r.status === "queued"
                  ? "Queued"
                  : r.runs > 1
                    ? `${r.runs_ended} of ${r.runs} done`
                    : "Running"}
              </span>
            </Link>
          )}
        </li>
      ))}
      {more > 0 ? (
        <li className="px-5 py-2.5 text-sm text-muted-foreground">
          And {more.toLocaleString("en")} more
        </li>
      ) : null}
    </Section>
  )
}

function Paused({ inbox, now }: { inbox: Inbox; now: string }) {
  if (!inbox.paused.length) return null
  return (
    <Section title="Paused by you">
      {inbox.paused.map((p) => (
        <li key={p.id}>
          <Link
            to={
              isCaseInvestigation(p)
                ? "/cases/$caseId/investigations/$investigationId"
                : "/cases/$caseId/geolocate/$investigationId"
            }
            params={{ caseId: p.case.id, investigationId: p.investigation_id }}
            className={rowClass}
          >
            <RowText title={investigationTitle(p)} sub={p.case.title} />
            <span className="text-sm text-muted-foreground">
              Paused {ago(p.since, now)}
              {ago(p.since, now) === "now" ? "" : " ago"}
            </span>
          </Link>
        </li>
      ))}
    </Section>
  )
}

function Finished({ out, since }: { out: InboxOut; since: string | null }) {
  const sourceTitle = useSourceTitle()
  const [all, setAll] = React.useState(false)
  if (!out.finished.length) return null
  const shown = all ? out.finished : out.finished.slice(0, FINISHED_SHOWN)
  const unlisted = out.finished_total - out.finished.length
  return (
    <Section
      title={
        since ? "Finished since your last visit" : "Finished in the last day"
      }
    >
      {shown.map((job) => {
        const { text, failed } = outcome(job)
        return (
          <li key={job.id}>
            <Link
              to="/cases/$caseId/jobs/$jobId"
              params={{ caseId: job.case.id, jobId: job.job_id }}
              className={rowClass}
            >
              <RowText
                title={workTitle(job, sourceTitle)}
                sub={<JobSub job={job} />}
              />
              <span
                title={text}
                className={cn(
                  "line-clamp-2 max-w-[50%] text-right text-sm break-words",
                  failed ? "text-destructive" : "text-muted-foreground"
                )}
              >
                {text}
              </span>
            </Link>
          </li>
        )
      })}
      {shown.length < out.finished.length ? (
        <li className="px-5 py-3">
          <Button variant="outline" size="sm" onClick={() => setAll(true)}>
            Show all {out.finished.length.toLocaleString("en")}
          </Button>
        </li>
      ) : unlisted > 0 ? (
        <li className="px-5 py-3 text-sm text-muted-foreground">
          And {unlisted.toLocaleString("en")} older ones, in their cases
        </li>
      ) : null}
    </Section>
  )
}
