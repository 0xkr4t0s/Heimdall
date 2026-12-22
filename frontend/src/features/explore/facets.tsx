import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { XIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import type {
  ExploreBucket,
  ExploreCount,
  ExploreCounted,
  ExploreSet,
  ExploreTest,
} from "@/api/gen/types.gen"
import { MARK_LABEL, type MarkState } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { schemaLabel } from "@/features/graph/model"
import { cn } from "@/lib/utils"
import { hasTest, keyOf, MAX_COUNTS, valueText, type Words } from "./model"
import { exploreCountsOptions } from "./queries"

const SHOWN = 6
const BUCKETS = 50

const ALWAYS: ExploreCount[] = [
  { by: { field: "type" } },
  { by: { field: "mark" } },
  { by: { field: "source" } },
]
const FIELD_TITLE: Record<string, string> = {
  type: "Type",
  case: "Case",
  source: "Source",
  mark: "Mark",
  prop: "Has a value of",
  first_seen: "First seen",
  last_seen: "Last seen",
}
const PERS = ["year", "month", "day"] as const

const fieldOf = (c: ExploreCount) => ("field" in c.by ? c.by.field : null)
const propOf = (c: ExploreCount) => ("prop" in c.by ? c.by.prop : null)

/** The counts beside the table: those always there, then the operator's own. */
export function useFacetCounts(
  set: ExploreSet,
  counts: ExploreCount[],
  oneCase: boolean
) {
  const always: ExploreCount[] = oneCase
    ? ALWAYS
    : [...ALWAYS, { by: { field: "case" } }]
  return useQuery(
    exploreCountsOptions({ set, by: [...always, ...counts], limit: BUCKETS })
  )
}

/** What a set has of a field, from the counts; empty while they load. */
export const bucketsOf = (
  counted: ReturnType<typeof useFacetCounts>,
  field: "type" | "source" | "case"
): ExploreBucket[] =>
  (counted.isPlaceholderData ? undefined : counted.data)?.counts.find(
    (c) => fieldOf(c.by) === field
  )?.buckets ?? []

// GRAPH-011: how many entities have each type, mark, source or value. A click on one adds the test
// that the API gives with it, so the table then shows as many as the count said.
export function Facets({
  set,
  where,
  counts,
  oneCase,
  words,
  onToggle,
  onCountsChange,
  className,
}: {
  set: ExploreSet
  where: ExploreTest[]
  /** The counts the operator added. */
  counts: ExploreCount[]
  oneCase: boolean
  words: Words
  onToggle: (test: ExploreTest) => void
  onCountsChange: (counts: ExploreCount[]) => void
  className?: string
}) {
  const counted = useFacetCounts(set, counts, oneCase)
  const offered = usePresentProps(set)
  const add = (value: string) => {
    if (!value) return
    const next: ExploreCount =
      value === "first_seen" || value === "last_seen"
        ? { by: { field: value }, per: "month" }
        : {
            by: { prop: value },
            ...(words.kind(value) === "date" ? { per: "year" as const } : {}),
          }
    onCountsChange([...counts, next])
  }
  const taken = new Set(counts.map((c) => propOf(c) ?? fieldOf(c)))

  return (
    <aside
      aria-label="Counts"
      className={cn(
        "flex min-w-0 flex-[1_1_210px] flex-col gap-5 rounded-xl border bg-card p-4 lg:max-w-64",
        className
      )}
    >
      {counted.isPending ? (
        <Skeleton className="h-48 w-full" />
      ) : counted.isError ? (
        <p className="text-sm text-destructive">
          {errorMessage(counted.error)}
        </p>
      ) : (
        counted.data.counts.map((c) => {
          // By what was asked: while a new count loads, the old answer shows.
          const own = counts.findIndex(
            (mine) => keyOf(mine.by) === keyOf(c.by.by)
          )
          return (
            <CountList
              key={keyOf(c.by.by)}
              counted={c}
              title={
                propOf(c.by)
                  ? words.prop(propOf(c.by) as string)
                  : FIELD_TITLE[fieldOf(c.by) as string]
              }
              total={counted.data.total}
              stale={counted.isPlaceholderData}
              label={(bucket) => bucketLabel(c.by, bucket, words)}
              where={where}
              onToggle={onToggle}
              onPer={
                own >= 0 && c.by.per
                  ? (per) =>
                      onCountsChange(
                        counts.map((x, n) => (n === own ? { ...x, per } : x))
                      )
                  : undefined
              }
              onRemove={
                own >= 0
                  ? () => onCountsChange(counts.filter((_, n) => n !== own))
                  : undefined
              }
            />
          )
        })
      )}
      {counts.length < MAX_COUNTS ? (
        <select
          aria-label="Count by"
          value=""
          onChange={(e) => add(e.target.value)}
          className="h-8 w-full rounded-md border border-input bg-transparent px-2 text-sm"
        >
          <option value="">Count by…</option>
          {offered.map((p) =>
            taken.has(p.name) ? null : (
              <option key={p.name} value={p.name}>
                {words.prop(p.name)}
              </option>
            )
          )}
          {(["first_seen", "last_seen"] as const).map((f) =>
            taken.has(f) ? null : (
              <option key={f} value={f}>
                {FIELD_TITLE[f]}
              </option>
            )
          )}
        </select>
      ) : null}
    </aside>
  )
}

function bucketLabel(
  count: ExploreCount,
  bucket: ExploreBucket,
  words: Words
): string {
  const field = fieldOf(count)
  if (field === "type") return schemaLabel(bucket.value)
  if (field === "mark")
    return MARK_LABEL[bucket.value as MarkState] ?? bucket.value
  if (field === "source") return words.source(bucket.value)
  if (field === "prop") return words.prop(bucket.value)
  const prop = propOf(count)
  return (
    bucket.label ||
    valueText(prop ? words.kind(prop) : undefined, bucket.value) ||
    "(empty)"
  )
}

function CountList({
  counted,
  title,
  total,
  stale,
  label,
  where,
  onToggle,
  onPer,
  onRemove,
}: {
  counted: ExploreCounted
  title: string
  total: number
  stale: boolean
  label: (bucket: ExploreBucket) => string
  where: ExploreTest[]
  onToggle: (test: ExploreTest) => void
  onPer?: (per: (typeof PERS)[number]) => void
  onRemove?: () => void
}) {
  const [all, setAll] = React.useState(false)
  const id = React.useId()
  // Nothing to choose between, and nothing chosen.
  if (counted.buckets.length === 0 && !onRemove) return null
  const shown = all ? counted.buckets : counted.buckets.slice(0, SHOWN)
  const top = counted.buckets[0]?.n ?? 1
  const without = total - counted.with
  const beyond = counted.values - counted.buckets.length
  return (
    <section aria-labelledby={id} className="flex min-w-0 flex-col gap-1">
      <div className="flex items-center gap-1">
        <h2 id={id} className="min-w-0 flex-1 truncate text-sm font-semibold">
          {title}
        </h2>
        {onPer ? (
          <select
            aria-label={`Count ${title} per`}
            value={counted.by.per}
            onChange={(e) => onPer(e.target.value as (typeof PERS)[number])}
            className="h-6 rounded-md bg-transparent text-xs text-muted-foreground"
          >
            {PERS.map((per) => (
              <option key={per} value={per}>
                per {per}
              </option>
            ))}
          </select>
        ) : null}
        {onRemove ? (
          <Button
            variant="ghost"
            size="icon-xs"
            aria-label={`Stop counting by ${title}`}
            onClick={onRemove}
          >
            <XIcon />
          </Button>
        ) : null}
      </div>
      <ul className="flex flex-col">
        {shown.map((bucket) => {
          const on = hasTest(where, bucket.test)
          const text = label(bucket)
          return (
            <li key={bucket.value}>
              <button
                type="button"
                aria-pressed={on}
                disabled={stale}
                title={text}
                onClick={() => onToggle(bucket.test)}
                className={cn(
                  "relative flex w-full items-baseline gap-2 rounded-md px-2 py-1 text-left text-sm hover:bg-muted",
                  on && "font-semibold text-accent-foreground"
                )}
              >
                <span
                  aria-hidden="true"
                  className="absolute inset-y-0.5 left-0 rounded-md bg-accent"
                  style={{ width: `${Math.max(2, (bucket.n / top) * 100)}%` }}
                />
                <span className="relative min-w-0 flex-1 truncate">{text}</span>
                <span className="relative text-muted-foreground tabular-nums">
                  {bucket.n.toLocaleString("en")}
                </span>
              </button>
            </li>
          )
        })}
      </ul>
      {counted.buckets.length === 0 ? (
        <p className="text-sm text-muted-foreground">No values here.</p>
      ) : null}
      {counted.buckets.length > SHOWN ? (
        <button
          type="button"
          onClick={() => setAll(!all)}
          className="w-fit px-2 text-sm text-accent-foreground hover:underline"
        >
          {all ? "Show fewer" : `Show ${counted.buckets.length - SHOWN} more`}
        </button>
      ) : null}
      {all && beyond > 0 ? (
        <p className="px-2 text-xs text-muted-foreground">
          and {beyond.toLocaleString("en")} rarer ones
        </p>
      ) : null}
      {onRemove && without > 0 && counted.buckets.length > 0 ? (
        <p className="px-2 text-xs text-muted-foreground">
          {without.toLocaleString("en")} without one
        </p>
      ) : null}
    </section>
  )
}

export type PresentProp = { name: string; n: number }

/** The properties that entities of a set have, the commonest first. */
export function usePresentProps(set: ExploreSet): PresentProp[] {
  const { data } = useQuery(
    exploreCountsOptions({ set, by: [{ by: { field: "prop" } }], limit: 200 })
  )
  return React.useMemo(
    () =>
      (data?.counts[0]?.buckets ?? []).map((b) => ({ name: b.value, n: b.n })),
    [data]
  )
}
