import { PlusIcon, XIcon } from "lucide-react"

import type {
  TableMapping,
  TableOut,
  TableThing,
  TableValueFrom,
} from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Switch } from "@/components/ui/switch"
import { schemaLabel, schemaToken } from "@/features/graph/model"
import { cn } from "@/lib/utils"
import { Labelled, Select } from "./field"
import {
  addThing,
  addValue,
  canGather,
  changeThing,
  changeType,
  columnsOf,
  removeThing,
  setGather,
  setValue,
  thingsFor,
  type Model,
} from "./model"

type Change = (next: TableMapping) => void

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1)

export function ThingDot({ schema }: { schema: string }) {
  return (
    <span
      aria-hidden="true"
      className="size-2.5 shrink-0 rounded-full"
      style={{ background: `var(${schemaToken(schema)})` }}
    />
  )
}

/** What each row speaks of: the things, then the links between them. */
export function Things({
  table,
  mapping,
  model,
  errors,
  onChange,
}: {
  table: TableOut
  mapping: TableMapping
  model: Model
  /** What the API refused, by the thing's place. */
  errors: Map<number, string[]>
  onChange: Change
}) {
  const all = mapping.things.map((thing, at) => ({ thing, at }))
  const isLink = (schema: string) => model.ends(schema) !== null
  const things = all.filter(({ thing }) => !isLink(thing.schema))
  const links = all.filter(({ thing }) => isLink(thing.schema))
  const card = ({ thing, at }: (typeof all)[number]) => (
    <ThingCard
      key={at}
      thing={thing}
      table={table}
      mapping={mapping}
      model={model}
      errors={errors.get(at) ?? []}
      onChange={onChange}
    />
  )
  return (
    <section
      aria-label="What each row is about"
      className="flex flex-col gap-3"
    >
      <h3 className="text-base font-semibold">Each row is about</h3>
      {things.length === 0 ? (
        <p className="text-muted-foreground">
          Say what one row names, for example a person or a company. Then say
          which column holds what.
        </p>
      ) : null}
      {things.map(card)}
      <AddThing
        links={false}
        label="Add a thing…"
        mapping={mapping}
        model={model}
        onChange={onChange}
      />
      {things.length > 0 ? (
        <>
          <h3 className="pt-1 text-base font-semibold">Linked by</h3>
          {links.map(card)}
          <AddThing
            links
            label="Add a link…"
            mapping={mapping}
            model={model}
            onChange={onChange}
          />
        </>
      ) : null}
    </section>
  )
}

function TypeOptions({ model, links }: { model: Model; links: boolean }) {
  return model.choices(links).map((group) => (
    <optgroup key={group.label} label={group.label}>
      {group.types.map((type) => (
        <option key={type} value={type}>
          {schemaLabel(type)}
        </option>
      ))}
    </optgroup>
  ))
}

function AddThing({
  links,
  label,
  mapping,
  model,
  onChange,
}: {
  links: boolean
  label: string
  mapping: TableMapping
  model: Model
  onChange: Change
}) {
  return (
    <Select
      aria-label={links ? "Add a link" : "Add a thing"}
      value=""
      className="self-start"
      onChange={(e) => {
        if (e.target.value) onChange(addThing(mapping, e.target.value, model))
      }}
    >
      <option value="">{label}</option>
      <TypeOptions model={model} links={links} />
    </Select>
  )
}

function ThingCard({
  thing,
  table,
  mapping,
  model,
  errors,
  onChange,
}: {
  thing: TableThing
  table: TableOut
  mapping: TableMapping
  model: Model
  errors: string[]
  onChange: Change
}) {
  const name = capital(thing.key)
  const ends = model.ends(thing.schema)
  const edit = (change: (t: TableThing) => TableThing) =>
    onChange(changeThing(mapping, thing.key, change))
  const props = model.props(thing.schema)
  const order = new Map(props.map((p, i) => [p.name, i]))
  const values = Object.entries(thing.props)
    .filter(([prop]) => !ends?.includes(prop))
    .sort(([a], [b]) => (order.get(a) ?? 999) - (order.get(b) ?? 999))
  const free = props.filter(
    (p) =>
      !ends?.includes(p.name) &&
      // The dates and the count of such a link come from its rows.
      !(thing.gather && ["startDate", "endDate", "summary"].includes(p.name))
  )
  const gather = thing.gather
  return (
    <article
      aria-label={name}
      className={cn(
        "flex flex-col gap-3 rounded-xl border bg-card px-4 py-3.5",
        errors.length > 0 && "border-destructive-border"
      )}
    >
      <div className="flex items-center gap-2">
        <ThingDot schema={thing.schema} />
        <h4 className="min-w-0 flex-1 truncate font-semibold">{name}</h4>
        <Select
          aria-label={`Type of ${name}`}
          value={thing.schema}
          onChange={(e) =>
            onChange(changeType(mapping, thing.key, e.target.value, model))
          }
        >
          <TypeOptions model={model} links={ends !== null} />
        </Select>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={`Remove ${name}`}
          onClick={() => onChange(removeThing(mapping, thing.key))}
        >
          <XIcon />
        </Button>
      </div>
      {ends ? (
        <div className="grid grid-cols-2 gap-3">
          {ends.map((end) => {
            const now = thing.props[end]?.[0]
            return (
              <Labelled key={end} label={model.label(thing.schema, end)}>
                <Select
                  aria-label={`${model.label(thing.schema, end)} of ${name}`}
                  value={now && "thing" in now ? now.thing : ""}
                  onChange={(e) =>
                    edit((t) =>
                      setValue(
                        t,
                        end,
                        0,
                        e.target.value ? { thing: e.target.value } : null
                      )
                    )
                  }
                >
                  <option value="">Choose…</option>
                  {thingsFor(mapping, model, thing.schema, end, thing.key).map(
                    (t) => (
                      <option key={t.key} value={t.key}>
                        {capital(t.key)}
                      </option>
                    )
                  )}
                </Select>
              </Labelled>
            )
          })}
        </div>
      ) : null}
      {values.length ? (
        <ul className="flex flex-col gap-2">
          {values.flatMap(([prop, froms]) =>
            froms.map((from, at) => (
              <ValueRow
                key={`${prop}/${at}`}
                label={model.label(thing.schema, prop)}
                name={name}
                from={from}
                table={table}
                others={
                  model.prop(thing.schema, prop)?.kind === "entity"
                    ? thingsFor(mapping, model, thing.schema, prop, thing.key)
                    : null
                }
                onChange={(next) => edit((t) => setValue(t, prop, at, next))}
              />
            ))
          )}
        </ul>
      ) : null}
      <Select
        aria-label={`Add a property to ${name}`}
        value=""
        className="self-start text-muted-foreground"
        onChange={(e) => {
          const prop = e.target.value
          if (!prop) return
          const names = model.prop(thing.schema, prop)?.kind === "entity"
          edit((t) => addValue(t, prop, names ? { thing: "" } : { column: "" }))
        }}
      >
        <option value="">Add a property…</option>
        {[true, false].map((usual) => {
          const group = free.filter(
            (p) => model.isFeatured(thing.schema, p.name) === usual
          )
          return group.length ? (
            <optgroup key={String(usual)} label={usual ? "Usual" : "Others"}>
              {group.map((p) => (
                <option key={p.name} value={p.name}>
                  {p.label}
                </option>
              ))}
            </optgroup>
          ) : null
        })}
      </Select>
      {canGather(model, thing.schema) ? (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2 border-t pt-3 text-sm">
          <label className="flex items-center gap-2">
            <Switch
              size="sm"
              checked={Boolean(gather)}
              onCheckedChange={(on) =>
                edit((t) => setGather(t, on ? { date: null } : null))
              }
            />
            One link for all rows about the same pair
          </label>
          {gather ? (
            <label className="flex min-w-0 items-center gap-2">
              Date of a row
              <Select
                value={gather.date ?? ""}
                onChange={(e) =>
                  edit((t) => setGather(t, { date: e.target.value || null }))
                }
              >
                <option value="">None</option>
                <ColumnOptions table={table} />
              </Select>
            </label>
          ) : null}
        </div>
      ) : null}
      {ends ? null : <SameBy thing={thing} name={name} edit={edit} />}
      {errors.map((line) => (
        <p key={line} className="text-sm text-destructive">
          {line}
        </p>
      ))}
    </article>
  )
}

function ColumnOptions({ table }: { table: TableOut }) {
  return table.columns
    .filter((c) => c.filled > 0)
    .map((c) => (
      <option key={c.name} value={c.name}>
        {c.name}
      </option>
    ))
}

/** Which columns make rows speak of the same thing. */
function SameBy({
  thing,
  name,
  edit,
}: {
  thing: TableThing
  name: string
  edit: (change: (t: TableThing) => TableThing) => void
}) {
  const by = thing.same_by ?? []
  const columns = [
    ...new Set([
      ...Object.values(thing.props).flat().flatMap(columnsOf),
      ...by,
    ]),
  ]
  if (!columns.length) return null
  return (
    <div
      role="group"
      aria-label={`Rows are about the same ${thing.key} when they share`}
      className="flex flex-wrap items-center gap-1.5 border-t pt-3 text-sm"
    >
      <span className="text-muted-foreground">
        {by.length
          ? "The same one when rows share"
          : "Each row is its own. Make it one when rows share"}
      </span>
      {columns.map((column) => {
        const on = by.includes(column)
        return (
          <button
            key={column}
            type="button"
            aria-pressed={on}
            title={`${name}: ${column}`}
            onClick={() =>
              edit((t) => ({
                ...t,
                same_by: on ? by.filter((c) => c !== column) : [...by, column],
              }))
            }
            className={cn(
              "max-w-40 truncate rounded-md border px-2 py-0.5",
              on
                ? "border-primary bg-selection font-medium"
                : "text-muted-foreground"
            )}
          >
            {column}
          </button>
        )
      })}
    </div>
  )
}

/** Values of the source select that aren't a column or a thing. */
const JOIN = "\u0000join"
const TEXT = "\u0000text"

/** One value of a property: where it comes from. */
function ValueRow({
  label,
  name,
  from,
  table,
  others,
  onChange,
}: {
  label: string
  name: string
  from: TableValueFrom
  table: TableOut
  /** The things it can name, for a property that names one. */
  others: TableThing[] | null
  onChange: (next: TableValueFrom | null) => void
}) {
  const what = `${label} of ${name}`
  const value =
    "column" in from
      ? from.column
      : "thing" in from
        ? from.thing
        : "text" in from
          ? TEXT
          : JOIN
  return (
    <li className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto] items-start gap-2">
      <span className="pt-1.5 text-sm break-words text-text-secondary">
        {label}
      </span>
      <div className="flex min-w-0 flex-col gap-1.5">
        <Select
          aria-label={what}
          value={value}
          className="w-full"
          onChange={(e) => {
            const next = e.target.value
            if (others) onChange({ thing: next })
            else if (next === TEXT) onChange({ text: "" })
            else if (next === JOIN)
              onChange({ joined: { columns: columnsOf(from), with: " " } })
            else onChange({ column: next })
          }}
        >
          <option value="">
            {others ? "Choose a thing…" : "Choose a column…"}
          </option>
          {others ? (
            others.map((t) => (
              <option key={t.key} value={t.key}>
                {capital(t.key)}
              </option>
            ))
          ) : (
            <>
              <optgroup label="Columns">
                <ColumnOptions table={table} />
              </optgroup>
              <optgroup label="Or">
                <option value={JOIN}>Several columns together</option>
                <option value={TEXT}>The same words on every row</option>
              </optgroup>
            </>
          )}
        </Select>
        {"text" in from ? (
          <Input
            aria-label={`Words for ${what}`}
            value={from.text}
            onChange={(e) => onChange({ text: e.target.value })}
          />
        ) : null}
        {"joined" in from ? (
          <Joined
            what={what}
            joined={from.joined}
            table={table}
            onChange={onChange}
          />
        ) : null}
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={`Remove ${what}`}
        onClick={() => onChange(null)}
      >
        <XIcon />
      </Button>
    </li>
  )
}

function Joined({
  what,
  joined,
  table,
  onChange,
}: {
  what: string
  joined: { columns: string[]; with?: string }
  table: TableOut
  onChange: (next: TableValueFrom) => void
}) {
  const set = (columns: string[], mark = joined.with) =>
    onChange({ joined: { columns, with: mark } })
  return (
    <div className="flex flex-wrap items-center gap-1.5 text-sm">
      {joined.columns.map((column, at) => (
        <button
          key={at}
          type="button"
          aria-label={`Take ${column} out of ${what}`}
          onClick={() => set(joined.columns.filter((_, i) => i !== at))}
          className="inline-flex max-w-40 items-center gap-1 rounded-md border px-2 py-0.5"
        >
          <span className="truncate">{column}</span>
          <XIcon className="size-3 shrink-0" />
        </button>
      ))}
      <span className="inline-flex items-center">
        <PlusIcon aria-hidden="true" className="size-3.5" />
        <Select
          aria-label={`Add a column to ${what}`}
          value=""
          className="h-7 w-24 border-0 text-sm"
          onChange={(e) => {
            if (e.target.value) set([...joined.columns, e.target.value])
          }}
        >
          <option value="">Column…</option>
          <ColumnOptions table={table} />
        </Select>
      </span>
      <label className="flex items-center gap-1.5 text-muted-foreground">
        with
        <Input
          aria-label={`What goes between the columns of ${what}`}
          value={joined.with ?? " "}
          maxLength={10}
          className="h-7 w-14 text-foreground"
          onChange={(e) => set(joined.columns, e.target.value)}
        />
        between
      </label>
    </div>
  )
}
