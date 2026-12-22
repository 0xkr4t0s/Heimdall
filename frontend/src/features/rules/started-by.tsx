import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import {
  listRuleStartsOptions,
  listRulesOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AlertOut, RuleStartOut } from "@/api/gen/types.gen"
import { StatusBadge, type Status } from "@/components/status-badge"
import { dollars } from "@/features/geolocate/agent"
import { statusText } from "@/features/geolocate/model"
import { reasonText, unsettled } from "./model"

const REFRESH_MS = 30_000
const LINK = "text-accent-foreground hover:underline"

type Work = { jobId?: string | null; investigationId?: string | null }

/** The start behind a job or an investigation; undefined when a person started it. */
export function useStartedBy({
  jobId,
  investigationId,
}: Work): RuleStartOut | undefined {
  // The jobs of an investigation belong to the start that opened it.
  const query = investigationId
    ? { investigation_id: investigationId, limit: 1 }
    : { job_id: jobId ?? "", limit: 1 }
  const starts = useQuery({
    ...listRuleStartsOptions({ query }),
    enabled: Boolean(investigationId || jobId),
    // It is written with the job, and stays.
    staleTime: Infinity,
  })
  return starts.data?.items[0]
}

/** The rule's name, as a link to it while it exists. */
export function RuleLink({ start }: { start: RuleStartOut }) {
  return start.rule_id ? (
    <Link to="/monitors" search={{ rule: start.rule_id }} className={LINK}>
      {start.rule_name}
    </Link>
  ) : (
    <>{start.rule_name} (deleted)</>
  )
}

/** "Started by the rule Look up new sites"; nothing for work a person started. */
export function StartedByRule(work: Work) {
  const start = useStartedBy(work)
  if (!start) return null
  return (
    <p className="text-sm break-words text-muted-foreground">
      Started by the rule <RuleLink start={start} />
    </p>
  )
}

/** The same as plain text after something else, for a row that is a link itself. */
export function RuleSuffix(work: Work) {
  const start = useStartedBy(work)
  return start ? <> · started by the rule {start.rule_name}</> : null
}

/** What came of one alert under one rule: the work and how it stands, or why there is none. */
export function StartResult({ start }: { start: RuleStartOut }) {
  if (start.outcome !== "started")
    return <span className="break-words">{reasonText(start)}</span>
  return (
    <span className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
      {start.investigation_id ? (
        <>
          <Link
            to="/cases/$caseId/geolocate/$investigationId"
            params={{
              caseId: start.case_id,
              investigationId: start.investigation_id,
            }}
            className={LINK}
          >
            Open the geolocation
          </Link>
          {start.investigation_status ? (
            <span className="text-sm text-muted-foreground">
              {statusText({ status: start.investigation_status })}
            </span>
          ) : null}
        </>
      ) : start.job_id ? (
        <>
          <Link
            to="/cases/$caseId/jobs/$jobId"
            params={{ caseId: start.case_id, jobId: start.job_id }}
            className={LINK}
          >
            Open what it started
          </Link>
          {start.job_status ? (
            <StatusBadge status={start.job_status as Status} />
          ) : null}
        </>
      ) : (
        <span>What it started is no longer there</span>
      )}
      <span className="text-sm text-muted-foreground">
        AI {dollars.format(start.spent_usd)} of {dollars.format(start.max_usd)}
        {start.left_out > 0
          ? ` · ${start.left_out.toLocaleString("en")} more in the alert, not looked at`
          : null}
      </span>
    </span>
  )
}

/** What the rules of its case did with an alert (CORE-016). */
export function AlertStarts({ alert }: { alert: AlertOut }) {
  // One request per alert, so only where there is a rule to ask about.
  const rules = useQuery(listRulesOptions())
  const heard =
    alert.kind === "changes" &&
    (rules.data?.items ?? []).some((r) => r.case_id === alert.case_id)
  const starts = useQuery({
    ...listRuleStartsOptions({ query: { alert_id: alert.id } }),
    enabled: heard,
    refetchInterval: ({ state }) =>
      unsettled(alert, state.data?.items, Date.now()) ? REFRESH_MS : false,
  })
  if (alert.rule_start_id)
    return (
      <p className="text-sm text-muted-foreground">
        It comes from work a rule started, so no rule starts on it.
      </p>
    )
  if (!starts.data?.items.length) return null
  return (
    <ul aria-label="What rules did" className="flex flex-col gap-1.5">
      {starts.data.items.map((s) => (
        <li
          key={s.id}
          className="flex flex-wrap items-center gap-x-2.5 gap-y-1"
        >
          <span className="break-words text-text-secondary">
            Rule <RuleLink start={s} />
          </span>
          <StartResult start={s} />
        </li>
      ))}
    </ul>
  )
}
