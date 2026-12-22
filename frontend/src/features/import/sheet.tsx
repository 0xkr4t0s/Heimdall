import * as React from "react"

import type { TableColumn, TableMapping, TableOut } from "@/api/gen/types.gen"
import { MarkShape } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { Labelled, Select } from "./field"
import {
  addValue,
  changeThing,
  count,
  countries,
  LOOKS,
  setColumnRead,
  usesOf,
  type Model,
  type Question,
} from "./model"
import { ThingDot } from "./things"

const DATES = {
  dmy: "Day, month, year",
  mdy: "Month, day, year",
  ymd: "Year, month, day",
  unix: "Seconds since 1970",
} as const

const MARKS: [string, string][] = [
  [";", "Semicolon ;"],
  [",", "Comma ,"],
  ["|", "Bar |"],
  ["/", "Slash /"],
  ["\n", "New line"],
]

/** The file's first rows. Each column says what it is used for, and opens its settings. */
export function SheetView({
  table,
  mapping,
  model,
  questions,
  onChange,
}: {
  table: TableOut
  mapping: TableMapping
  model: Model
  questions: Question[]
  onChange: (next: TableMapping) => void
}) {
  const [picked, setPicked] = React.useState<string | null>(null)
  const uses = usesOf(mapping)
  const schemaOf = new Map(mapping.things.map((t) => [t.key, t.schema]))
  const current = table.columns.find((c) => c.name === picked)
  const asked = new Set(questions.map((q) => q.column))
  const labelOf = (use: { thing: string; prop: string }) => {
    const schema = schemaOf.get(use.thing) ?? ""
    return `${use.thing}: ${model.label(schema, use.prop).toLowerCase()}`
  }
  return (
    <section
      aria-label="The sheet"
      className="flex min-w-0 flex-col overflow-hidden rounded-xl border bg-card"
    >
      <div
        className="overflow-auto"
        style={{ maxHeight: 460 }}
        tabIndex={0}
        role="region"
        aria-label="First rows of the sheet"
      >
        <table className="min-w-full border-collapse text-left text-sm">
          <thead className="sticky top-0 z-10 bg-card">
            <tr>
              <th className="border-b px-3 py-2 text-right text-xs font-normal text-muted-foreground">
                Row
              </th>
              {table.columns.map((column) => {
                const used = uses.get(column.name) ?? []
                const on = column.name === picked
                return (
                  <th
                    key={column.name}
                    scope="col"
                    className={cn(
                      "max-w-60 min-w-28 border-b border-l p-0 align-top font-normal",
                      on && "bg-selection"
                    )}
                  >
                    <button
                      type="button"
                      aria-expanded={on}
                      onClick={() => setPicked(on ? null : column.name)}
                      className="flex w-full flex-col gap-0.5 px-3 py-2 text-left"
                    >
                      <span className="flex items-center gap-1.5 font-semibold">
                        <span className="truncate">{column.name}</span>
                        {asked.has(column.name) ? (
                          <MarkShape state="needs_you" />
                        ) : null}
                      </span>
                      {used.length ? (
                        used.map((use) => (
                          <span
                            key={`${use.thing}/${use.prop}`}
                            className="flex items-center gap-1.5 text-xs"
                          >
                            <ThingDot schema={schemaOf.get(use.thing) ?? ""} />
                            <span className="truncate">{labelOf(use)}</span>
                          </span>
                        ))
                      ) : (
                        <span className="text-xs text-muted-foreground">
                          {column.filled ? "Not used" : "Empty"}
                        </span>
                      )}
                    </button>
                  </th>
                )
              })}
            </tr>
          </thead>
          <tbody>
            {table.first_rows.map((row) => (
              <tr key={row.line} className="border-b last:border-b-0">
                <td className="px-3 py-1.5 text-right text-xs text-muted-foreground tabular-nums">
                  {row.line}
                </td>
                {table.columns.map((column, at) => (
                  <td
                    key={column.name}
                    title={row.cells[at] ?? undefined}
                    className={cn(
                      "max-w-60 truncate border-l px-3 py-1.5",
                      column.name === picked && "bg-selection",
                      !uses.has(column.name) && "text-muted-foreground"
                    )}
                  >
                    {row.cells[at]}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {current ? (
        <ColumnPanel
          key={current.name}
          column={current}
          mapping={mapping}
          model={model}
          onChange={onChange}
          onClose={() => setPicked(null)}
        />
      ) : (
        <p className="border-t px-4 py-2.5 text-sm text-muted-foreground">
          {table.first_rows.length < table.rows
            ? `The first ${table.first_rows.length} of ${count(table.rows, "row")}.`
            : `All ${count(table.rows, "row")}.`}{" "}
          Click a column to use it or to say how it is written.
        </p>
      )}
    </section>
  )
}

export function CountrySelect({
  label,
  value,
  onChange,
}: {
  label: string
  value: string
  onChange: (code: string | null) => void
}) {
  const all = React.useMemo(() => countries(), [])
  return (
    <Select
      aria-label={label}
      value={value}
      onChange={(e) => onChange(e.target.value || null)}
    >
      <option value="">Not said</option>
      {all.map((c) => (
        <option key={c.code} value={c.code}>
          {c.name}
        </option>
      ))}
    </Select>
  )
}

/** One column: what it holds, what to use it for, and how it is written. */
function ColumnPanel({
  column,
  mapping,
  model,
  onChange,
  onClose,
}: {
  column: TableColumn
  mapping: TableMapping
  model: Model
  onChange: (next: TableMapping) => void
  onClose: () => void
}) {
  const said = mapping.columns?.[column.name] ?? {}
  const read = (change: Parameters<typeof setColumnRead>[2]) =>
    onChange(setColumnRead(mapping, column.name, change))
  const uses = usesOf(mapping).get(column.name) ?? []
  const kinds = new Set(
    uses.map(
      (u) =>
        model.prop(
          mapping.things.find((t) => t.key === u.thing)?.schema ?? "",
          u.prop
        )?.kind
    )
  )
  const isDate =
    column.looks === "date" ||
    kinds.has("date") ||
    uses.some((u) => u.prop === "date")
  const isNumber = column.looks === "number" || kinds.has("number")
  const isPhone = column.looks === "phone" || kinds.has("phone")
  const marks =
    said.split && !MARKS.some(([m]) => m === said.split)
      ? [...MARKS, [said.split, said.split] as [string, string]]
      : MARKS
  return (
    <div
      role="group"
      aria-label={`Column ${column.name}`}
      className="flex flex-col gap-3 border-t px-4 py-3"
    >
      <div className="flex items-start gap-3">
        <p className="min-w-0 flex-1 text-sm">
          <span className="font-semibold">{column.name}</span>{" "}
          <span className="text-muted-foreground">
            {LOOKS[column.looks]}, in {count(column.filled, "row")}
            {column.examples.length
              ? `. For example ${column.examples.slice(0, 3).join(" · ")}`
              : ""}
          </span>
        </p>
        <Button variant="ghost" size="sm" onClick={onClose}>
          Close
        </Button>
      </div>
      <div className="flex flex-wrap items-end gap-3">
        {mapping.things.length ? (
          <Labelled label="Use it for">
            <Select
              value=""
              className="max-w-56"
              onChange={(e) => {
                const [key, prop] = e.target.value.split("\u0000")
                if (key && prop)
                  onChange(
                    changeThing(mapping, key, (t) =>
                      addValue(t, prop, { column: column.name })
                    )
                  )
              }}
            >
              <option value="">
                {uses.length ? "Something more…" : "Choose…"}
              </option>
              {mapping.things.map((thing) => (
                <optgroup key={thing.key} label={thing.key}>
                  {model
                    .props(thing.schema)
                    .filter((p) => p.kind !== "entity")
                    .map((p) => (
                      <option
                        key={p.name}
                        value={`${thing.key}\u0000${p.name}`}
                      >
                        {p.label}
                      </option>
                    ))}
                </optgroup>
              ))}
            </Select>
          </Labelled>
        ) : null}
        {isDate ? (
          <Labelled label="Dates are written">
            <Select
              value={said.dates ?? ""}
              onChange={(e) =>
                read({
                  dates: (e.target.value || null) as keyof typeof DATES | null,
                })
              }
            >
              <option value="">
                {column.dates ? `${DATES[column.dates]} (found)` : "Not said"}
              </option>
              {Object.entries(DATES).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
          </Labelled>
        ) : null}
        {isNumber ? (
          <Labelled label="Before the decimals">
            <Select
              value={said.decimal ?? ""}
              onChange={(e) =>
                read({ decimal: (e.target.value || null) as "." | "," | null })
              }
            >
              <option value="">
                {column.decimal
                  ? `${column.decimal === "." ? "Point" : "Comma"} (found)`
                  : "Not said"}
              </option>
              <option value=".">Point</option>
              <option value=",">Comma</option>
            </Select>
          </Labelled>
        ) : null}
        {isPhone ? (
          <Labelled label="Numbers without a country code are from">
            <CountrySelect
              label="Country of the numbers"
              value={said.phone_country ?? ""}
              onChange={(phone_country) => read({ phone_country })}
            />
          </Labelled>
        ) : null}
        <Labelled label="Several values in a cell">
          <Select
            value={said.split ?? ""}
            onChange={(e) => read({ split: e.target.value || null })}
          >
            <option value="">No</option>
            {marks.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </Select>
        </Labelled>
      </div>
    </div>
  )
}
