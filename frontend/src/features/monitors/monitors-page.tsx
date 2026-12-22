import * as React from "react"
import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  checkMonitorMutation,
  deleteMonitorMutation,
  listMonitorKindsOptions,
  listMonitorsOptions,
  listRulesOptions,
  markAlertsSeenMutation,
  updateMonitorMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { MonitorOut } from "@/api/gen/types.gen"
import { alertsInfiniteOptions } from "@/api/infinite"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { PageHeader } from "@/components/page-header"
import { Segmented } from "@/components/segmented"
import { StateMark } from "@/components/state-mark"
import { StatusBadge } from "@/components/status-badge"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { invalidateRules } from "@/features/rules/model"
import { RuleDialog } from "@/features/rules/rule-dialog"
import { RulesSection } from "@/features/rules/rules-section"
import { AlertBody, AlertCard } from "./alert-card"
import { MEDIA, inputText, intervalText, invalidateMonitors } from "./model"
import { NewMonitorDialog } from "./new-monitor-dialog"

/** The worker looks for checks that are due once a minute. */
const REFRESH_MS = 30_000

// CORE-008/009/016: what the monitors found, the monitors themselves, and what starts on its own then.
export function MonitorsPage({ rule }: { rule?: string }) {
  const [creating, setCreating] = React.useState(false)
  const [alertsShown, setAlertsShown] = React.useState(false)
  const monitors = useQuery({
    ...listMonitorsOptions(),
    refetchInterval: REFRESH_MS,
  })
  const items = monitors.data?.items ?? []

  return (
    <>
      <PageHeader
        title="Monitors"
        description="Searches and lookups that run again on their own, and what they found."
        actions={<Button onClick={() => setCreating(true)}>New monitor</Button>}
      />
      <div className="flex w-full max-w-[1200px] flex-col gap-9 px-6 py-7 md:px-10">
        <Alerts onSettled={setAlertsShown} />
        <section
          aria-labelledby="monitors-heading"
          className="flex flex-col gap-3.5"
        >
          <h2 id="monitors-heading" className="text-lg font-semibold">
            Watching
          </h2>
          {monitors.isPending ? (
            <Skeleton className="h-40" />
          ) : monitors.isError ? (
            <p className="text-destructive">{errorMessage(monitors.error)}</p>
          ) : items.length === 0 ? (
            <Empty className="border bg-card">
              <EmptyHeader>
                <EmptyTitle>Nothing is watched yet</EmptyTitle>
                <EmptyDescription>
                  Start one with New monitor, for example a web search that
                  tells you about new pages.
                </EmptyDescription>
              </EmptyHeader>
            </Empty>
          ) : (
            <ul className="flex flex-col gap-3">
              {items.map((m) => (
                <MonitorCard key={m.id} monitor={m} />
              ))}
            </ul>
          )}
        </section>
        <RulesSection
          chosen={rule}
          settled={alertsShown && !monitors.isPending}
        />
      </div>
      <NewMonitorDialog open={creating} onOpenChange={setCreating} />
    </>
  )
}

function Alerts({ onSettled }: { onSettled: (settled: boolean) => void }) {
  const queryClient = useQueryClient()
  const [show, setShow] = React.useState<"unseen" | "all">("unseen")
  const alerts = useInfiniteQuery({
    ...alertsInfiniteOptions(show === "unseen" ? { seen: false } : {}),
    refetchInterval: REFRESH_MS,
  })
  const items = alerts.data?.pages.flatMap((p) => p.items) ?? []
  const settled = !alerts.isPending
  React.useEffect(() => onSettled(settled), [settled, onSettled])
  const unseen = items.filter((a) => !a.seen_at)
  const total = alerts.data?.pages[0]?.unseen_total
  const mark = useMutation({
    ...markAlertsSeenMutation(),
    onSuccess: () => invalidateMonitors(queryClient),
    onError: (e) => toast.error(errorMessage(e)),
  })
  const seen = (ids: string[]) => mark.mutate({ body: { ids } })

  return (
    <section aria-labelledby="alerts-heading" className="flex flex-col gap-3.5">
      <div className="flex flex-wrap items-center gap-3">
        <h2 id="alerts-heading" className="mr-auto text-lg font-semibold">
          Alerts
        </h2>
        {unseen.length > 1 ? (
          <Button
            variant="outline"
            size="sm"
            disabled={mark.isPending}
            onClick={() => seen(unseen.slice(0, 200).map((a) => a.id))}
          >
            Mark all shown as seen
          </Button>
        ) : null}
        <Segmented
          label="Which alerts"
          value={show}
          onChange={setShow}
          options={[
            { value: "unseen", label: "New", count: total },
            { value: "all", label: "All" },
          ]}
        />
      </div>
      {alerts.isPending ? (
        <Skeleton className="h-24" />
      ) : alerts.isError ? (
        <p className="text-destructive">{errorMessage(alerts.error)}</p>
      ) : items.length === 0 ? (
        <p className="text-muted-foreground">
          {show === "unseen" ? "No new alerts." : "No alerts yet."}
        </p>
      ) : (
        <ul className="flex flex-col gap-3">
          {items.map((a) => (
            <AlertCard
              key={a.id}
              alert={a}
              pending={mark.isPending}
              onSeen={() => seen([a.id])}
            />
          ))}
        </ul>
      )}
      {alerts.hasNextPage ? (
        <Button
          variant="outline"
          className="self-start"
          disabled={alerts.isFetchingNextPage}
          onClick={() => void alerts.fetchNextPage()}
        >
          Show older alerts
        </Button>
      ) : null}
    </section>
  )
}

/** Everything a monitor has raised, also what never was an alert to see: a new satellite picture on which
 * nothing changed (GEO-031). */
function Found({ monitor: m }: { monitor: MonitorOut }) {
  const alerts = useInfiniteQuery(alertsInfiniteOptions({ monitor_id: m.id }))
  const items = alerts.data?.pages.flatMap((p) => p.items) ?? []
  if (alerts.isPending) return <Skeleton className="h-16 w-full" />
  if (alerts.isError)
    return <p className="text-destructive">{errorMessage(alerts.error)}</p>
  return (
    <div className="flex w-full flex-col gap-3 border-t pt-3">
      {items.length === 0 ? (
        <p className="text-muted-foreground">Nothing new since it started.</p>
      ) : (
        <ul aria-label={`What ${m.name} found`} className="flex flex-col gap-3">
          {items.map((a) => (
            <li key={a.id} className="flex flex-col gap-1">
              <p className="break-words">
                {a.title.startsWith(`${m.name}: `)
                  ? a.title.slice(m.name.length + 2)
                  : a.title}
                <span className="text-sm text-muted-foreground">
                  {" · "}
                  <Time value={a.ts} />
                </span>
              </p>
              <AlertBody alert={a} />
            </li>
          ))}
        </ul>
      )}
      {alerts.hasNextPage ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          disabled={alerts.isFetchingNextPage}
          onClick={() => void alerts.fetchNextPage()}
        >
          Show older
        </Button>
      ) : null}
    </div>
  )
}

function State({ monitor: m }: { monitor: MonitorOut }) {
  if (m.paused_by === "system")
    return <StateMark state="needs_you" label="Stopped, needs you" />
  if (!m.active) return <StatusBadge status="off" label="Paused" />
  if (m.job_id) return <StatusBadge status="running" label="Checking" />
  if (m.failures)
    return <StatusBadge status="failed" label="Last check failed" />
  return <StatusBadge status="healthy" label="Watching" />
}

function MonitorCard({ monitor: m }: { monitor: MonitorOut }) {
  const queryClient = useQueryClient()
  const tool = useSourceTitle()(m.adapter)
  const kinds = useQuery(listMonitorKindsOptions())
  const hasMedia = kinds.data?.items.some(
    (k) => k.adapter === m.adapter && k.media
  )
  const [deleting, setDeleting] = React.useState(false)
  const [ruling, setRuling] = React.useState(false)
  const rules = (useQuery(listRulesOptions()).data?.items ?? []).filter(
    (r) => r.monitor_id === m.id
  )
  const [found, setFound] = React.useState(false)
  const done = () => invalidateMonitors(queryClient)
  const failed = (e: unknown) => {
    toast.error(errorMessage(e))
    // A refused change usually means the list is out of date.
    done()
  }
  const update = useMutation({
    ...updateMonitorMutation(),
    onSuccess: done,
    onError: failed,
  })
  const check = useMutation({
    ...checkMonitorMutation(),
    onSuccess: () => {
      done()
      toast.success("The check starts within a minute")
    },
    onError: failed,
  })
  const remove = useMutation({
    ...deleteMonitorMutation(),
    // Its rules go with it.
    onSuccess: () => Promise.all([done(), invalidateRules(queryClient)]),
    onError: failed,
    onSettled: () => setDeleting(false),
  })
  const path = { monitor_id: m.id }
  const about = inputText(m.input)

  return (
    <li
      aria-label={m.name}
      className="flex flex-wrap items-start gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <div className="flex min-w-0 flex-1 basis-80 flex-col gap-0.5">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <h3 className="text-base font-semibold break-words">{m.name}</h3>
          <State monitor={m} />
        </div>
        <p className="break-words text-text-secondary">
          {tool}
          {about ? `: ${about}` : ""}
        </p>
        <p className="text-sm text-muted-foreground">
          <Link
            to="/cases/$caseId"
            params={{ caseId: m.case_id }}
            className="text-accent-foreground hover:underline"
          >
            {m.case_title}
          </Link>
          {" · "}
          {intervalText(m.every_s)}
          {" · "}
          {m.last_ok_at ? (
            <>
              last checked <Time value={m.last_ok_at} />, {m.items} known
            </>
          ) : (
            "not checked yet"
          )}
          {m.active && !m.job_id ? (
            <>
              {" · "}next <Time value={m.next_run_at} />
            </>
          ) : null}
          {m.unseen_alerts
            ? ` · ${m.unseen_alerts} new ${m.unseen_alerts === 1 ? "alert" : "alerts"}`
            : null}
        </p>
        {hasMedia ? (
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm">
            <label htmlFor={`media-${m.id}`}>New photos and videos</label>
            <select
              id={`media-${m.id}`}
              value={m.media}
              disabled={update.isPending}
              onChange={(e) =>
                update.mutate({
                  path,
                  body: { media: e.target.value as MonitorOut["media"] },
                })
              }
              className="h-8 max-w-full rounded-md border border-input bg-transparent px-2"
            >
              {Object.entries(MEDIA).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
            {m.media_waiting ? (
              <span className="text-muted-foreground">
                {m.media_waiting} waiting to be searched
              </span>
            ) : null}
          </div>
        ) : null}
        {m.last_ok_at ? (
          <Button
            variant="ghost"
            size="sm"
            className="-ml-2.5 self-start"
            aria-expanded={found}
            onClick={() => setFound(!found)}
          >
            {found ? "Hide what it found" : "Show what it found"}
          </Button>
        ) : null}
        {m.last_error || m.error_class ? (
          <p className="text-sm break-words">{m.last_error || m.error_class}</p>
        ) : null}
      </div>
      <div className="flex flex-wrap gap-2">
        {m.active ? (
          <Button
            variant="outline"
            size="sm"
            disabled={Boolean(m.job_id) || check.isPending}
            onClick={() => check.mutate({ path })}
          >
            Check now
          </Button>
        ) : null}
        <Button
          variant="outline"
          size="sm"
          disabled={update.isPending}
          onClick={() => update.mutate({ path, body: { active: !m.active } })}
        >
          {m.active ? "Pause" : "Resume"}
        </Button>
        <Button variant="outline" size="sm" onClick={() => setRuling(true)}>
          Add a rule
        </Button>
        <Button variant="ghost" size="sm" onClick={() => setDeleting(true)}>
          Delete
        </Button>
      </div>
      {found ? <Found monitor={m} /> : null}
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={`Stop watching ${m.name}?`}
        description={`The monitor and what it has recorded are deleted${
          rules.length
            ? `, and so ${rules.length === 1 ? "is the rule" : "are the rules"} on it: ${rules.map((r) => r.name).join(", ")}`
            : ""
        }. Its alerts and the results of its checks stay in the case.`}
        confirmLabel="Delete monitor"
        pending={remove.isPending}
        onConfirm={() => remove.mutate({ path })}
      />
      {ruling ? (
        <RuleDialog
          target={{ caseId: m.case_id, monitorId: m.id }}
          onClose={() => setRuling(false)}
        />
      ) : null}
    </li>
  )
}
