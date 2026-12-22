import type * as React from "react"
import { ArrowDownIcon, ArrowUpIcon } from "lucide-react"

import type {
  ExploreCell,
  ExploreItem,
  ExploreSort,
  ExploreTest,
} from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { schemaLabel, schemaToken } from "@/features/graph/model"
import type { Density } from "@/hooks/use-density"
import { cn } from "@/lib/utils"
import {
  nextSort,
  sortsBy,
  typeTest,
  valueTest,
  valueText,
  type Words,
} from "./model"

// GRAPH-011: the entities of a set, one a row. Every value is a button that narrows the table to
// what has it too; the name opens the entity beside the table.
export function ResultsTable({
  items,
  columns,
  sort,
  showCase,
  nameOf,
  words,
  density,
  stale,
  selected,
  picked,
  onOpen,
  onPick,
  onFilter,
  onSort,
}: {
  items: ExploreItem[]
  columns: string[]
  sort: ExploreSort[] | undefined
  showCase: boolean
  nameOf: (item: ExploreItem) => string
  words: Words
  density: Density
  /** These are the rows of the search before. */
  stale: boolean
  selected: string | null
  picked: ReadonlyMap<string, ExploreItem>
  onOpen: (item: ExploreItem) => void
  onPick: (items: ExploreItem[], on: boolean) => void
  onFilter: (test: ExploreTest) => void
  onSort: (sort: ExploreSort[] | undefined) => void
}) {
  const dense = density === "console"
  const allPicked = items.length > 0 && items.every((i) => picked.has(i.id))
  const cell = cn("px-3 align-top", dense ? "py-1" : "py-2.5")
  const head = (by: ExploreSort["by"], label: string) => (
    <SortHead by={by} sort={sort} onSort={onSort}>
      {label}
    </SortHead>
  )
  return (
    <div className="overflow-x-auto">
      <table
        aria-label="Entities"
        aria-busy={stale}
        className={cn(
          "w-full text-left",
          dense ? "text-sm" : "text-base",
          stale && "opacity-60"
        )}
      >
        <thead className="border-b text-sm text-muted-foreground">
          <tr>
            <th className="w-8 py-2 pr-0 pl-4">
              <input
                type="checkbox"
                aria-label="Choose all rows shown"
                className="size-4 accent-primary"
                checked={allPicked}
                ref={(el) => {
                  if (el)
                    el.indeterminate =
                      !allPicked && items.some((i) => picked.has(i.id))
                }}
                onChange={() => onPick(items, !allPicked)}
              />
            </th>
            {head({ field: "caption" }, "Name")}
            {head({ field: "type" }, "Type")}
            {columns.map((prop) => (
              <SortHead key={prop} by={{ prop }} sort={sort} onSort={onSort}>
                {words.prop(prop)}
              </SortHead>
            ))}
            {showCase ? head({ field: "case" }, "Case") : null}
            <th className="px-3 py-2 font-normal">Source</th>
            {head({ field: "last_seen" }, "Last seen")}
          </tr>
        </thead>
        <tbody>
          {items.map((item) => (
            <tr
              key={item.id}
              aria-selected={item.id === selected}
              className={cn(
                "border-b last:border-b-0",
                item.id === selected &&
                  "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
              )}
            >
              <td className={cn(cell, "pr-0 pl-4")}>
                <input
                  type="checkbox"
                  aria-label={`Choose ${nameOf(item)}`}
                  className="mt-0.5 size-4 accent-primary"
                  checked={picked.has(item.id)}
                  onChange={(e) => onPick([item], e.target.checked)}
                />
              </td>
              <td className={cn(cell, "min-w-56")}>
                <button
                  type="button"
                  onClick={() => onOpen(item)}
                  className="line-clamp-2 text-left font-semibold break-words hover:underline"
                >
                  {nameOf(item)}
                </button>
                {item.marks.length ? (
                  <span className="flex flex-wrap gap-x-2">
                    {item.marks.map((mark) => (
                      <button
                        key={mark}
                        type="button"
                        title="Show only these"
                        onClick={() => onFilter({ mark: [mark] })}
                        className="rounded-sm"
                      >
                        <StateMark state={mark} />
                      </button>
                    ))}
                  </span>
                ) : null}
              </td>
              <td className={cn(cell, "whitespace-nowrap")}>
                <ValueButton onClick={() => onFilter(typeTest(item.schema))}>
                  <span
                    aria-hidden="true"
                    className="mr-1.5 inline-block size-2 rounded-full"
                    style={{ background: `var(${schemaToken(item.schema)})` }}
                  />
                  {schemaLabel(item.schema)}
                </ValueButton>
              </td>
              {columns.map((prop) => (
                <td key={prop} className={cn(cell, "max-w-72 min-w-28")}>
                  <Values
                    prop={prop}
                    cell={item.values[prop]}
                    most={dense ? 1 : 3}
                    words={words}
                    onFilter={onFilter}
                  />
                </td>
              ))}
              {showCase ? (
                <td className={cn(cell, "min-w-32")}>
                  <ValueButton
                    onClick={() => onFilter({ case: [item.case.id] })}
                  >
                    {item.case.title}
                  </ValueButton>
                </td>
              ) : null}
              <td className={cn(cell, "min-w-32")}>
                <span className="flex flex-col items-start">
                  {item.sources.slice(0, dense ? 1 : 3).map((source) => (
                    <ValueButton
                      key={source}
                      onClick={() => onFilter({ value: { sources: [source] } })}
                    >
                      {words.source(source)}
                    </ValueButton>
                  ))}
                  <More n={item.sources.length - (dense ? 1 : 3)} />
                </span>
              </td>
              <td className={cn(cell, "whitespace-nowrap text-text-secondary")}>
                <Time value={item.last_seen} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  )
}

function SortHead({
  by,
  sort,
  onSort,
  children,
}: {
  by: ExploreSort["by"]
  sort: ExploreSort[] | undefined
  onSort: (sort: ExploreSort[] | undefined) => void
  children: React.ReactNode
}) {
  const now = sortsBy(sort, by)
  return (
    <th aria-sort={now} className="px-3 py-2 font-normal whitespace-nowrap">
      <button
        type="button"
        onClick={() => onSort(nextSort(sort, by))}
        className={cn(
          "inline-flex items-center gap-1 rounded-sm hover:text-foreground",
          now && "font-semibold text-foreground"
        )}
      >
        {children}
        {now === "ascending" ? (
          <ArrowUpIcon className="size-3.5" />
        ) : now ? (
          <ArrowDownIcon className="size-3.5" />
        ) : null}
      </button>
    </th>
  )
}

function ValueButton({
  onClick,
  children,
}: {
  onClick: () => void
  children: React.ReactNode
}) {
  return (
    <button
      type="button"
      title="Show only these"
      onClick={onClick}
      className="line-clamp-2 max-w-full rounded-sm text-left break-words text-text-secondary hover:text-accent-foreground hover:underline"
    >
      {children}
    </button>
  )
}

const More = ({ n }: { n: number }) =>
  n > 0 ? (
    <span className="text-xs text-muted-foreground">+{n} more</span>
  ) : null

function Values({
  prop,
  cell,
  most,
  words,
  onFilter,
}: {
  prop: string
  cell: ExploreCell | undefined
  most: number
  words: Words
  onFilter: (test: ExploreTest) => void
}) {
  if (!cell?.values.length) return null
  return (
    <span className="flex min-w-0 flex-col items-start">
      {cell.values.slice(0, most).map((value) => (
        <ValueButton
          key={value.value}
          onClick={() => onFilter(valueTest(prop, value))}
        >
          {value.entity
            ? value.entity.caption || schemaLabel(value.entity.schema)
            : valueText(words.kind(prop), value.value)}
        </ValueButton>
      ))}
      <More n={cell.total - most} />
    </span>
  )
}
