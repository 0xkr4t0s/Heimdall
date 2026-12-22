import * as React from "react"

import { Input } from "@/components/ui/input"

export type PickItem = { id: string; label: string; detail: string }

/** Ticks some of a list. `filter` narrows what is shown; what is ticked stays ticked. */
export function PickList({
  label,
  items,
  picked,
  onChange,
  empty,
  more,
}: {
  label: string
  items: PickItem[]
  picked: ReadonlySet<string>
  onChange: (picked: ReadonlySet<string>) => void
  empty: string
  /** Shown under the list, e.g. a button that loads the next page. */
  more?: React.ReactNode
}) {
  const [filter, setFilter] = React.useState("")
  const words = filter.toLowerCase().split(/\s+/).filter(Boolean)
  const shown = items.filter((item) => {
    const text = `${item.label} ${item.detail}`.toLowerCase()
    return words.every((word) => text.includes(word))
  })
  const toggle = (id: string) => {
    const next = new Set(picked)
    if (!next.delete(id)) next.add(id)
    onChange(next)
  }
  if (items.length === 0)
    return <p className="text-sm text-muted-foreground">{empty}</p>
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-3">
        <Input
          type="search"
          aria-label={`Filter ${label.toLowerCase()}`}
          placeholder="Filter"
          className="h-8 max-w-64"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          // Enter here would submit the form around it.
          onKeyDown={(e) => {
            if (e.key === "Enter") e.preventDefault()
          }}
        />
        <span className="text-[13px] text-muted-foreground" role="status">
          {picked.size} chosen
        </span>
      </div>
      <ul
        aria-label={label}
        className="max-h-64 divide-y overflow-y-auto rounded-lg border"
      >
        {shown.map((item) => (
          <li key={item.id}>
            <label className="flex cursor-pointer items-center gap-3 px-3 py-2 text-sm hover:bg-muted/50">
              <input
                type="checkbox"
                className="size-4 shrink-0 accent-primary"
                checked={picked.has(item.id)}
                onChange={() => toggle(item.id)}
              />
              <span className="min-w-0 flex-1 truncate">{item.label}</span>
              <span className="shrink-0 text-[13px] text-muted-foreground">
                {item.detail}
              </span>
            </label>
          </li>
        ))}
        {shown.length === 0 ? (
          <li className="px-3 py-2 text-sm text-muted-foreground">
            Nothing matches the filter.
          </li>
        ) : null}
      </ul>
      {more}
    </div>
  )
}
