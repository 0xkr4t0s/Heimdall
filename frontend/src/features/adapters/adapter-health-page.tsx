import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  listAdaptersOptions,
  listAdaptersQueryKey,
  updateAdapterMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { AdapterOut } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { StatusBadge } from "@/components/status-badge"
import { Time } from "@/components/time"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { formatDuration } from "@/lib/format"

// CORE-012. A canary that failed twice in a row (08 §5) outranks the latest runs.
export function adapterHealth(a: AdapterOut): {
  status: Parameters<typeof StatusBadge>[0]["status"]
  label?: string
} {
  if (!a.enabled)
    return a.off_reason?.startsWith("missing")
      ? { status: "not_configured" }
      : { status: "off" }
  if (a.canary?.alert) return { status: "canary_failing" }
  const ok = a.last_success_at ? Date.parse(a.last_success_at) : 0
  const failed = a.last_failure_at ? Date.parse(a.last_failure_at) : 0
  if (!ok && !failed) return { status: "queued", label: "No runs yet" }
  return failed > ok
    ? { status: "failed", label: "Last run failed" }
    : { status: "healthy" }
}

/** The canary cell: its last outcome, and the failure streak when there is one. */
export function canaryCell(c: AdapterOut["canary"]): {
  text: string
  at?: string
  detail?: string
} {
  if (!c) return { text: "Not run" }
  const text = { passed: "Passed", failed: "Failed", skipped: "Skipped" }[
    c.last_status
  ]
  const streak =
    c.consecutive_failures > 1
      ? `${c.consecutive_failures} failures in a row`
      : undefined
  return {
    text,
    at: c.last_run_at,
    detail:
      [streak, c.last_status !== "passed" ? c.message : null]
        .filter(Boolean)
        .join(". ") || undefined,
  }
}

/** NFR-006: success rate and latency over the metrics window, as table cell text. */
export function metricCells(m: AdapterOut["metrics"]): {
  success: string
  latency: string
} {
  const success =
    m.success_rate === null
      ? "No runs"
      : `${Math.round(m.success_rate * 100)}% of ${m.succeeded + m.failed}`
  const latency =
    m.latency_p50_ms === null || m.latency_p95_ms === null
      ? "None"
      : `${formatDuration(m.latency_p50_ms)} / ${formatDuration(m.latency_p95_ms)}`
  return { success, latency }
}

export function AdapterHealthPage() {
  const queryClient = useQueryClient()
  const adapters = useQuery(listAdaptersOptions())
  const update = useMutation({
    ...updateAdapterMutation(),
    onSuccess: (a) => {
      void queryClient.invalidateQueries({ queryKey: listAdaptersQueryKey() })
      toast.success(`${a.title} turned ${a.enabled ? "on" : "off"}`)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const items = adapters.data ?? []
  const on = items.filter((a) => a.enabled).length

  return (
    <>
      <PageHeader
        title="Adapter health"
        description={
          adapters.data ? `${items.length} adapters, ${on} on.` : undefined
        }
      />
      <div className="w-full px-6 py-7 md:px-10">
        {adapters.isPending ? (
          <Skeleton className="h-40" />
        ) : adapters.isError ? (
          <p className="text-destructive">{errorMessage(adapters.error)}</p>
        ) : (
          <div className="overflow-x-auto rounded-xl border bg-card">
            <table className="w-full min-w-[1040px] text-left">
              <thead className="border-b text-sm text-muted-foreground">
                <tr>
                  <th className="px-5 py-3 font-normal">Status</th>
                  <th className="px-3 py-3 font-normal">Adapter</th>
                  <th className="px-3 py-3 font-normal">Route</th>
                  <th className="px-3 py-3 font-normal">Last success</th>
                  <th className="px-3 py-3 font-normal">Last failure</th>
                  <th className="px-3 py-3 font-normal">Canary</th>
                  <th className="px-3 py-3 font-normal">Success, 7 days</th>
                  <th className="px-3 py-3 font-normal">
                    Latency,{" "}
                    <span className="whitespace-nowrap">median / p95</span>
                  </th>
                  <th className="px-3 py-3 font-normal">On</th>
                </tr>
              </thead>
              <tbody>
                {items.map((a) => {
                  const health = adapterHealth(a)
                  const metrics = metricCells(a.metrics)
                  const canary = canaryCell(a.canary)
                  return (
                    <tr key={a.name} className="border-b last:border-b-0">
                      <td className="px-5 py-3">
                        <StatusBadge
                          status={health.status}
                          label={health.label}
                        />
                      </td>
                      <td className="min-w-40 px-3 py-3">
                        <div className="font-semibold">{a.title}</div>
                        <div className="text-sm wrap-anywhere text-muted-foreground">
                          {a.name}{" "}
                          <span className="font-mono text-xs">{a.version}</span>
                          {a.off_reason && !a.enabled
                            ? `, ${a.off_reason}`
                            : ""}
                        </div>
                      </td>
                      <td className="px-3 py-3 text-text-secondary">
                        {a.egress_route}
                      </td>
                      <td className="min-w-36 px-3 py-3 text-sm text-text-secondary">
                        {a.last_success_at ? (
                          <Time value={a.last_success_at} />
                        ) : (
                          "Never"
                        )}
                      </td>
                      <td className="px-3 py-3 text-sm text-text-secondary">
                        {a.last_failure_at ? (
                          <>
                            <Time value={a.last_failure_at} />
                            {a.last_failure_class
                              ? `, ${a.last_failure_class}`
                              : ""}
                          </>
                        ) : (
                          "None"
                        )}
                      </td>
                      <td className="max-w-[200px] px-3 py-3 text-sm text-text-secondary">
                        <div>
                          {canary.text}
                          {canary.at ? (
                            <>
                              {" "}
                              <Time value={canary.at} />
                            </>
                          ) : null}
                        </div>
                        {canary.detail ? (
                          <div
                            className="truncate text-muted-foreground"
                            title={canary.detail}
                          >
                            {canary.detail}
                          </div>
                        ) : null}
                      </td>
                      <td className="px-3 py-3 text-sm whitespace-nowrap text-text-secondary tabular-nums">
                        {metrics.success}
                      </td>
                      <td className="px-3 py-3 text-sm text-text-secondary tabular-nums">
                        {metrics.latency}
                      </td>
                      <td className="px-3 py-3">
                        <Switch
                          aria-label={`Turn ${a.title} on or off`}
                          checked={a.enabled}
                          disabled={
                            Boolean(a.off_reason?.startsWith("missing")) ||
                            update.isPending
                          }
                          onCheckedChange={(enabled) =>
                            update.mutate({
                              path: { name: a.name },
                              body: { enabled },
                            })
                          }
                        />
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </>
  )
}
