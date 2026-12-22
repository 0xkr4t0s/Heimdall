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
  deleteRuleMutation,
  listRulesOptions,
  updateRuleMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { RuleOut } from "@/api/gen/types.gen"
import { ruleStartsInfiniteOptions } from "@/api/infinite"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { StatusBadge } from "@/components/status-badge"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { cn } from "@/lib/utils"
import {
  invalidateRules,
  limitsText,
  startsText,
  usedUp,
  whenText,
} from "./model"
import { RuleDialog } from "./rule-dialog"
import { StartResult } from "./started-by"

/** The worker gives new alerts to the rules once a minute. */
const REFRESH_MS = 30_000

/** The rules of every case (CORE-016). `chosen` is brought into view once the page above it stands. */
export function RulesSection({
  chosen,
  settled,
}: {
  chosen?: string
  settled: boolean
}) {
  const rules = useQuery({
    ...listRulesOptions(),
    refetchInterval: REFRESH_MS,
  })
  const items = rules.data?.items ?? []

  return (
    <section aria-labelledby="rules-heading" className="flex flex-col gap-3.5">
      <h2 id="rules-heading" className="text-lg font-semibold">
        Rules
      </h2>
      {rules.isPending ? (
        <Skeleton className="h-24" />
      ) : rules.isError && !rules.data ? (
        <p className="text-destructive">{errorMessage(rules.error)}</p>
      ) : items.length === 0 ? (
        <p className="text-muted-foreground">
          No rules yet. A rule starts work for you when a monitor finds
          something: make one with When this happens again on an alert, or Add a
          rule on a monitor.
        </p>
      ) : (
        <ul className="flex flex-col gap-3">
          {items.map((r) => (
            <RuleCard key={r.id} rule={r} chosen={settled && r.id === chosen} />
          ))}
        </ul>
      )}
    </section>
  )
}

function RuleCard({ rule: r, chosen }: { rule: RuleOut; chosen: boolean }) {
  const queryClient = useQueryClient()
  const card = React.useRef<HTMLLIElement>(null)
  React.useEffect(() => {
    if (chosen) card.current?.scrollIntoView({ block: "center" })
  }, [chosen])
  const [editing, setEditing] = React.useState(false)
  const [deleting, setDeleting] = React.useState(false)
  const [showStarts, setShowStarts] = React.useState(false)
  const failed = (e: unknown) => {
    toast.error(errorMessage(e))
    void invalidateRules(queryClient)
  }
  const update = useMutation({
    ...updateRuleMutation(),
    onSuccess: (now) => {
      void invalidateRules(queryClient)
      toast.success(
        now.active ? "On. It listens from now on." : "Off. It starts nothing."
      )
    },
    onError: failed,
  })
  const remove = useMutation({
    ...deleteRuleMutation(),
    onSuccess: () => invalidateRules(queryClient),
    onError: failed,
    onSettled: () => setDeleting(false),
  })
  const path = { rule_id: r.id }

  return (
    <li
      ref={card}
      aria-label={r.name}
      className={cn(
        "flex flex-col gap-3 rounded-xl border bg-card px-5 py-4",
        chosen && "border-ring"
      )}
    >
      <div className="flex flex-wrap items-start gap-3">
        <div className="flex min-w-0 flex-1 basis-80 flex-col gap-0.5">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <h3 className="text-base font-semibold break-words">{r.name}</h3>
            {r.active ? (
              <StatusBadge status="healthy" label="On" />
            ) : (
              <StatusBadge status="off" />
            )}
          </div>
          <p className="break-words text-text-secondary">
            {whenText(r)}, {startsText(r)}
          </p>
          <p className="text-sm text-muted-foreground">
            <Link
              to="/cases/$caseId"
              params={{ caseId: r.case_id }}
              className="text-accent-foreground hover:underline"
            >
              {r.case_title}
            </Link>
            {" · "}
            {limitsText(r)}
            {" · "}
            {r.last_started_at ? (
              <>
                last start <Time value={r.last_started_at} />
              </>
            ) : (
              "never started"
            )}
          </p>
          {r.active && usedUp(r) ? (
            <p className="text-sm">
              Its limit for today is reached. It starts again after midnight
              UTC.
            </p>
          ) : null}
        </div>
        <div className="flex flex-wrap gap-2">
          <Button
            variant={r.active ? "outline" : "default"}
            size="sm"
            disabled={update.isPending}
            onClick={() => update.mutate({ path, body: { active: !r.active } })}
          >
            {r.active ? "Turn off" : "Turn on"}
          </Button>
          <Button variant="outline" size="sm" onClick={() => setEditing(true)}>
            Change
          </Button>
          <Button
            variant="outline"
            size="sm"
            aria-expanded={showStarts}
            onClick={() => setShowStarts((s) => !s)}
          >
            {showStarts ? "Hide what it did" : "What it did"}
          </Button>
          <Button variant="ghost" size="sm" onClick={() => setDeleting(true)}>
            Delete
          </Button>
        </div>
      </div>
      {showStarts ? <Starts rule={r} /> : null}
      {editing ? (
        <RuleDialog target={{ rule: r }} onClose={() => setEditing(false)} />
      ) : null}
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={`Delete the rule ${r.name}?`}
        description="It starts nothing from now on. What it started stays in the case."
        confirmLabel="Delete rule"
        pending={remove.isPending}
        onConfirm={() => remove.mutate({ path })}
      />
    </li>
  )
}

/** The alerts a rule looked at and what came of each, newest first. */
function Starts({ rule }: { rule: RuleOut }) {
  const starts = useInfiniteQuery({
    ...ruleStartsInfiniteOptions({ rule_id: rule.id, limit: 20 }),
    refetchInterval: REFRESH_MS,
  })
  const items = starts.data?.pages.flatMap((p) => p.items) ?? []
  return (
    <div className="flex flex-col gap-2.5 border-t pt-3">
      {starts.isPending ? (
        <Skeleton className="h-12" />
      ) : starts.isError && !starts.data ? (
        <p className="text-destructive">{errorMessage(starts.error)}</p>
      ) : items.length === 0 ? (
        <p className="text-muted-foreground">
          {rule.active
            ? "No alert has come in since it was turned on."
            : "It hasn't looked at an alert yet."}
        </p>
      ) : (
        <ul aria-label="What it did" className="flex flex-col gap-2.5">
          {items.map((s) => (
            <li key={s.id} className="flex flex-col gap-0.5">
              <span className="break-words">
                {s.alert_title ?? "An alert that is gone"}
                <span className="text-sm text-muted-foreground">
                  {" · "}
                  <Time value={s.ts} />
                </span>
              </span>
              <StartResult start={s} />
            </li>
          ))}
        </ul>
      )}
      {starts.hasNextPage ? (
        <Button
          variant="outline"
          size="sm"
          className="self-start"
          disabled={starts.isFetchingNextPage}
          onClick={() => void starts.fetchNextPage()}
        >
          Show older ones
        </Button>
      ) : null}
    </div>
  )
}
