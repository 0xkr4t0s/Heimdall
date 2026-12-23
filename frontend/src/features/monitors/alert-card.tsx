import * as React from "react"
import { Link } from "@tanstack/react-router"
import { ExternalLinkIcon } from "lucide-react"

import type { AlertOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { formatLatLon } from "@/features/geolocate/model"
import { RuleDialog } from "@/features/rules/rule-dialog"
import { AlertStarts } from "@/features/rules/started-by"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  SEVERITY,
  changesOf,
  eventText,
  eventsOf,
  filesOf,
  jobOf,
  lookOf,
  reasonOf,
  ruleOf,
  unnamed,
  valueText,
  type AreaEvent,
  type Change,
} from "./model"

const SHOWN = 5

const CHANGE: Record<Change["change"], string> = {
  new: "New",
  changed: "Changed",
  gone: "Gone",
}

/** One alert (CORE-009): what happened, in which case, and what to look at. */
export function AlertCard({
  alert,
  pending,
  onSeen,
}: {
  alert: AlertOut
  pending: boolean
  onSeen: () => void
}) {
  const job = jobOf(alert)
  const rule = ruleOf(alert)
  const [ruling, setRuling] = React.useState(false)

  return (
    <li
      aria-label={alert.title}
      className="flex flex-col gap-2.5 rounded-xl border bg-card px-5 py-4"
    >
      <div className="flex flex-wrap items-start gap-3">
        <div className="flex min-w-0 flex-1 basis-80 flex-col">
          <h3
            className={cn(
              "text-base break-words",
              alert.seen_at ? "font-normal" : "font-semibold"
            )}
          >
            {alert.title}
          </h3>
          <p className="text-sm text-muted-foreground">
            <span
              className={
                alert.severity === "critical"
                  ? "font-semibold text-destructive"
                  : undefined
              }
            >
              {SEVERITY[alert.severity]}
            </span>
            {" · "}
            <Time value={alert.ts} />
            {alert.times > 1 ? ` · raised ${alert.times} times` : null}
            {alert.case_id ? (
              <>
                {" · "}
                <Link
                  to="/cases/$caseId"
                  params={{ caseId: alert.case_id }}
                  className="text-accent-foreground hover:underline"
                >
                  {alert.case_title}
                </Link>
              </>
            ) : null}
            {alert.case_id && job ? (
              <>
                {" · "}
                <Link
                  to="/cases/$caseId/jobs/$jobId"
                  params={{ caseId: alert.case_id, jobId: job }}
                  className="text-accent-foreground hover:underline"
                >
                  Open the check
                </Link>
              </>
            ) : null}
            {rule ? (
              <>
                {" · "}
                <Link
                  to="/monitors"
                  search={{ rule }}
                  className="text-accent-foreground hover:underline"
                >
                  Go to the rule
                </Link>
              </>
            ) : null}
            {alert.case_id && alert.kind === "area" ? (
              <>
                {" · "}
                <Link
                  to="/cases/$caseId/map"
                  params={{ caseId: alert.case_id }}
                  className="text-accent-foreground hover:underline"
                >
                  Open the map
                </Link>
              </>
            ) : null}
          </p>
        </div>
        {canHaveRule(alert) ? (
          <Button variant="outline" size="sm" onClick={() => setRuling(true)}>
            When this happens again…
          </Button>
        ) : null}
        {alert.seen_at ? null : (
          <Button
            variant="outline"
            size="sm"
            disabled={pending}
            onClick={onSeen}
          >
            Mark as seen
          </Button>
        )}
      </div>
      <AlertBody alert={alert} />
      <AlertStarts alert={alert} />
      {ruling && alert.case_id ? (
        <RuleDialog
          target={{
            caseId: alert.case_id,
            monitorId: alert.monitor_id,
            alert,
          }}
          onClose={() => setRuling(false)}
        />
      ) : null}
      {alert.push_error && !alert.pushed_at ? (
        <p className="text-sm text-muted-foreground">
          Not sent to your webhook yet: {alert.push_error}
        </p>
      ) : null}
    </li>
  )
}

/** Rules listen to what a monitor found, but not to what came of a rule's own work (CORE-016). */
export function canHaveRule(alert: AlertOut): boolean {
  return (
    alert.kind === "changes" &&
    alert.case_id !== null &&
    alert.rule_start_id === null
  )
}

/** What an alert tells: why a monitor stopped, the damaged files, what changed, or who did
 * what in an area. */
export function AlertBody({ alert }: { alert: AlertOut }) {
  const [all, setAll] = React.useState(false)
  const changes = changesOf(alert)
  const events = eventsOf(alert)
  const files = filesOf(alert)
  const reason = reasonOf(alert)
  const look = lookOf(alert)
  const more = unnamed(alert)
  const named = changes.length + events.length
  const shown = all ? changes : changes.slice(0, SHOWN)
  return (
    <>
      {reason ? <p className="break-words">{reason}</p> : null}
      {look?.summary ? <p className="break-words">{look.summary}</p> : null}
      {look && alert.case_id ? (
        <Link
          to="/cases/$caseId/jobs/$jobId"
          params={{ caseId: alert.case_id, jobId: look.job_id }}
          className="w-fit text-accent-foreground hover:underline"
        >
          {look.since ? "See before and after" : "Open the comparison"}
        </Link>
      ) : null}
      {files.length ? (
        <ul className="flex flex-col gap-1.5">
          {files.map((f) => (
            <li key={f.sha256} className="flex flex-wrap gap-x-2">
              <span className="font-mono text-sm">{shortHash(f.sha256)}</span>
              <span className="text-text-secondary">{f.detail}</span>
              {f.cases.map((c) => (
                <EvidenceLink
                  key={c.id}
                  caseId={c.id}
                  sha256={f.sha256}
                  className="text-accent-foreground hover:underline"
                >
                  {c.title}
                </EvidenceLink>
              ))}
            </li>
          ))}
        </ul>
      ) : null}
      {shown.length ? (
        <ul className="flex flex-col gap-1.5">
          {shown.map((c, i) => (
            <ChangeRow key={i} change={c} />
          ))}
        </ul>
      ) : null}
      {events.length ? (
        <ul className="flex flex-col gap-1.5">
          {(all ? events : events.slice(0, SHOWN)).map((e, i) => (
            <EventRow key={i} event={e} />
          ))}
        </ul>
      ) : null}
      {named > SHOWN && !all ? (
        <Button
          variant="ghost"
          size="sm"
          className="self-start"
          onClick={() => setAll(true)}
        >
          Show {named - SHOWN} more
        </Button>
      ) : null}
      {more > 0 && (all || named <= SHOWN) ? (
        <p className="text-sm text-muted-foreground">
          And {more} more{events.length ? "" : " in the check's results"}.
        </p>
      ) : null}
    </>
  )
}

function EventRow({ event }: { event: AreaEvent }) {
  return (
    <li className="flex min-w-0 flex-col">
      <span className="font-medium break-words">{event.name}</span>
      <span className="text-sm text-text-secondary">
        {eventText(event)} · <Time value={event.ts} /> ·{" "}
        <span className="font-mono text-xs tabular-nums">
          {formatLatLon([event.lon, event.lat])}
        </span>
      </span>
    </li>
  )
}

function ChangeRow({ change }: { change: Change }) {
  return (
    <li className="flex min-w-0 flex-col">
      <span className="flex min-w-0 items-center gap-2">
        <span className="w-16 shrink-0 text-sm text-muted-foreground">
          {CHANGE[change.change]}
        </span>
        {change.url && /^https?:/i.test(change.url) ? (
          <a
            href={change.url}
            target="_blank"
            rel="noreferrer noopener"
            className="flex min-w-0 items-center gap-1 text-accent-foreground hover:underline"
          >
            <span className="truncate">{change.title}</span>
            <ExternalLinkIcon
              className="size-3.5 shrink-0"
              aria-hidden="true"
            />
          </a>
        ) : (
          <span className="truncate">{change.title}</span>
        )}
      </span>
      {change.photos?.length ? (
        <span className="pl-[4.5rem] text-sm text-text-secondary">
          {change.photos.length === 1
            ? "1 photo saved"
            : `${change.photos.length} photos saved`}
        </span>
      ) : null}
      {change.fields.map((f) => (
        <span
          key={f.field}
          className="pl-[4.5rem] text-sm break-words text-text-secondary"
        >
          {f.field.replaceAll("_", " ")}: {valueText(f.before)}, now{" "}
          <span className="font-medium text-foreground">
            {valueText(f.after)}
          </span>
        </span>
      ))}
    </li>
  )
}
