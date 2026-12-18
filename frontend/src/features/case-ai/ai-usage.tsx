import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"

import {
  getCaseAiUsageOptions,
  getCaseAiUsageQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { SpendLimits, UsageTotals } from "@/api/gen/types.gen"
import { Progress } from "@/components/ui/progress"

const tokens = new Intl.NumberFormat("en-US")
const dollars = new Intl.NumberFormat("en-US", {
  style: "currency",
  currency: "USD",
})

export type Scope = "case" | "day"

/** "12,400 of 500,000 tokens" and "$0.42 of $5.00", whichever the limits or the ledger give. */
export function usedAgainstCap(
  used: UsageTotals,
  limits: SpendLimits,
  scope: Scope
): { text: string; fraction: number | null } {
  const capTokens = scope === "case" ? limits.case_tokens : limits.day_tokens
  const capUsd = scope === "case" ? limits.case_usd : limits.day_usd
  const parts = [
    capTokens != null
      ? `${tokens.format(used.hosted_tokens)} of ${tokens.format(capTokens)} tokens`
      : `${tokens.format(used.hosted_tokens)} tokens`,
  ]
  if (capUsd != null)
    parts.push(`${dollars.format(used.cost_usd)} of ${dollars.format(capUsd)}`)
  else if (used.cost_usd > 0) parts.push(dollars.format(used.cost_usd))
  if (used.local_tokens > 0)
    parts.push(`${tokens.format(used.local_tokens)} local tokens`)
  const fractions = [
    capTokens ? used.hosted_tokens / capTokens : null,
    capUsd ? used.cost_usd / capUsd : null,
  ].filter((f): f is number => f !== null)
  return {
    text: parts.join(" · "),
    fraction: fractions.length ? Math.min(1, Math.max(...fractions)) : null,
  }
}

/** AI-011: what the case's AI runs have used against the caps; says so when the next run would be refused. */
export function CaseAiUsage({
  caseId,
  pending,
}: {
  caseId: string
  pending: boolean
}) {
  const queryClient = useQueryClient()
  const path = { case_id: caseId }
  const usage = useQuery(getCaseAiUsageOptions({ path }))
  // A run that just ended has new numbers in the ledger.
  React.useEffect(() => {
    if (!pending)
      void queryClient.invalidateQueries({
        queryKey: getCaseAiUsageQueryKey({ path: { case_id: caseId } }),
      })
  }, [pending, caseId, queryClient])

  const data = usage.data
  if (!data) return null
  const kase = usedAgainstCap(data.case, data.limits, "case")
  const day = usedAgainstCap(data.day, data.limits, "day")
  const dayCapped =
    data.limits.day_tokens != null || data.limits.day_usd != null
  if (data.case.calls === 0 && !data.blocked && kase.fraction === null)
    return null
  return (
    <div className="flex flex-col gap-1.5 text-[13px] text-muted-foreground">
      <p>
        AI use in this case: {kase.text}
        {dayCapped ? <>. Today, all cases: {day.text}</> : null}
        {data.case.unpriced_calls > 0 && data.case.cost_usd > 0
          ? ". Some calls had no price and are missing from the cost"
          : null}
        .
      </p>
      {kase.fraction !== null ? (
        <Progress
          value={Math.round(kase.fraction * 100)}
          aria-label="Share of the case's AI cap used"
          className="max-w-[320px]"
        />
      ) : null}
      {data.blocked ? (
        <p role="alert" className="text-destructive">
          AI runs are stopped: {data.blocked}.
        </p>
      ) : null}
    </div>
  )
}
