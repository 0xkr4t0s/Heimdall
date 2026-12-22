import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { listSetsOptions } from "@/api/gen/@tanstack/react-query.gen"
import type {
  ExploreMark,
  ExploreSet,
  ExploreTest,
  ExploreValueTest,
} from "@/api/gen/types.gen"
import { MARK_LABEL } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { schemaLabel } from "@/features/graph/model"
import { usePresentProps } from "./facets"
import { ALL_MARKS, relationsOf, type Words } from "./model"
import { Choice } from "./parts"
import { useVocabulary } from "./use-words"

type What = "value" | "type" | "source" | "seen" | "mark" | "linked" | "in"
const WHATS: { value: What; label: string }[] = [
  { value: "value", label: "A value" },
  { value: "type", label: "Type" },
  { value: "source", label: "Source" },
  { value: "seen", label: "When Heimdall saw it" },
  { value: "mark", label: "Mark" },
  { value: "linked", label: "Links" },
  { value: "in", label: "A saved set" },
]

type Draft = {
  what: What
  prop: string
  how: "contains" | "is" | "starts_with" | "range" | "has"
  text: string
  from: string
  to: string
  maybe: boolean
  source: string
  type: string
  seen: "first_seen" | "last_seen"
  mark: ExploreMark
  by: string
  to_set: string
  at_least: string
  set: string
  out: boolean
}

const START: Draft = {
  what: "value",
  prop: "",
  how: "contains",
  text: "",
  from: "",
  to: "",
  maybe: false,
  source: "",
  type: "",
  seen: "first_seen",
  mark: "not_checked",
  by: "",
  to_set: "",
  at_least: "1",
  set: "",
  out: false,
}

/** What the form says, or null while something is missing. */
export function draftTest(
  d: Draft,
  kind: (prop: string) => string | undefined
): ExploreTest | null {
  const range = () => ({
    ...(d.from.trim() ? { from: d.from.trim() } : {}),
    ...(d.to.trim() ? { to: d.to.trim() } : {}),
  })
  const test = ((): ExploreTest | null => {
    switch (d.what) {
      case "type":
        return d.type ? { type: { is: [d.type] } } : null
      case "source":
        return d.source ? { value: { sources: [d.source] } } : null
      case "seen": {
        const span = range()
        return Object.keys(span).length ? { value: { [d.seen]: span } } : null
      }
      case "mark":
        return { mark: [d.mark] }
      case "in":
        return d.set ? { in: { saved: d.set } } : null
      case "linked": {
        const n = Number(d.at_least)
        if (!Number.isInteger(n) || n < 1) return null
        return {
          linked: {
            ...(d.to_set ? { to: { saved: d.to_set } } : {}),
            ...(d.by ? { by: [d.by] } : {}),
            ...(n > 1 ? { at_least: n } : {}),
          },
        }
      }
      case "value": {
        const value: ExploreValueTest = {
          ...(d.prop ? { props: [d.prop] } : {}),
          ...(d.source ? { sources: [d.source] } : {}),
        }
        const text = d.text.trim()
        if (d.how === "has") return d.prop ? { value } : null
        if (d.how === "range") {
          if (!d.prop) return null
          const span = range()
          if (!Object.keys(span).length) return null
          if (kind(d.prop) === "date")
            return {
              value: { ...value, ...span, ...(d.maybe ? { maybe: true } : {}) },
            }
          const numbers = Object.fromEntries(
            Object.entries(span).map(([end, n]) => [end, Number(n)])
          )
          return Object.values(numbers).every(Number.isFinite)
            ? { value: { ...value, ...numbers } }
            : null
        }
        if (!text) return null
        return {
          value: {
            ...value,
            ...(d.how === "is" ? { is: [text] } : { [d.how]: text }),
          },
        }
      }
    }
  })()
  return test && d.out ? { not: test } : test
}

/** GRAPH-011: a filter that can't be clicked together: a part of a text, a range, a link. */
export function FilterDialog({
  open,
  onOpenChange,
  set,
  caseId,
  types,
  sources,
  words,
  onAdd,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  /** What the table shows now: only what occurs in it is offered. */
  set: ExploreSet
  caseId?: string
  types: string[]
  sources: string[]
  words: Words
  onAdd: (test: ExploreTest) => void
}) {
  const [d, setDraft] = React.useState(START)
  const change = (next: Partial<Draft>) =>
    setDraft((old) => ({ ...old, ...next }))
  const id = React.useId()
  const present = usePresentProps(set)
  const vocabulary = useVocabulary()
  const sets = useQuery({
    ...listSetsOptions({ query: caseId ? { case_id: caseId } : {} }),
    enabled: open,
  })
  const setItems = (sets.data?.items ?? [])
    // One that asks what to start from is no set until it is started (Saved sets does that).
    .filter((s) => !s.starts_from)
    .map((s) => ({
      value: s.id,
      label: s.name,
    }))
  const kind = d.prop ? words.kind(d.prop) : undefined
  const isDate = kind === "date"
  const hows: { value: Draft["how"]; label: string }[] =
    kind === "entity"
      ? [{ value: "has", label: "has any" }]
      : [
          { value: "contains", label: "contains" },
          { value: "is", label: "is" },
          { value: "starts_with", label: "starts with" },
          ...(d.prop
            ? [
                {
                  value: "range" as const,
                  label: isDate ? "is between (dates)" : "is between (numbers)",
                },
                { value: "has" as const, label: "has any" },
              ]
            : []),
        ]
  const how = hows.some((h) => h.value === d.how) ? d.how : hows[0].value
  const test = draftTest({ ...d, how }, words.kind)
  const relations = vocabulary.data ? relationsOf(vocabulary.data, types) : []
  const range = (type: string, hint?: string) => (
    <div className="flex flex-wrap gap-3">
      {(["from", "to"] as const).map((end) => (
        <Field key={end} className="flex-1">
          <FieldLabel htmlFor={`${id}-${end}`}>
            {end === "from" ? "From" : "To"}
          </FieldLabel>
          <Input
            id={`${id}-${end}`}
            type={type}
            step="any"
            placeholder={hint}
            value={d[end]}
            onChange={(e) => change({ [end]: e.target.value })}
          />
        </Field>
      ))}
    </div>
  )
  const saidBy = (
    <Choice
      label={d.what === "source" ? "Source" : "Said by"}
      value={d.source}
      onChange={(source) => change({ source })}
      options={[
        { value: "", label: d.what === "source" ? "Choose" : "Anyone" },
        ...sources.map((s) => ({ value: s, label: words.source(s) })),
      ]}
    />
  )

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) setDraft(START)
        onOpenChange(next)
      }}
    >
      <DialogContent className="sm:max-w-md">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (!test) return
            onAdd(test)
            setDraft(START)
            onOpenChange(false)
          }}
        >
          <DialogHeader>
            <DialogTitle>Add a filter</DialogTitle>
            <DialogDescription>
              The table keeps what passes every filter.
            </DialogDescription>
          </DialogHeader>
          <Choice
            label="Filter by"
            value={d.what}
            onChange={(what) =>
              setDraft({ ...START, what: what as What, out: d.out })
            }
            options={WHATS}
          />
          {d.what === "value" ? (
            <>
              <Choice
                label="Property"
                value={d.prop}
                onChange={(prop) => change({ prop, from: "", to: "" })}
                options={[
                  { value: "", label: "Any" },
                  ...present.map((p) => ({
                    value: p.name,
                    label: `${words.prop(p.name)} (${p.n.toLocaleString("en")})`,
                  })),
                ]}
              />
              <Choice
                label="Condition"
                value={how}
                onChange={(next) => change({ how: next as Draft["how"] })}
                options={hows}
              />
              {how === "range" ? (
                <>
                  {range(
                    isDate ? "text" : "number",
                    isDate ? "1980, 1980-05 or 1980-05-17" : undefined
                  )}
                  {isDate ? (
                    <label className="flex items-center gap-2">
                      <input
                        type="checkbox"
                        className="size-4 accent-primary"
                        checked={d.maybe}
                        onChange={(e) => change({ maybe: e.target.checked })}
                      />
                      Also dates known only roughly that could fit
                    </label>
                  ) : null}
                </>
              ) : how === "has" ? null : (
                <Field>
                  <FieldLabel htmlFor={`${id}-text`}>Text</FieldLabel>
                  <Input
                    id={`${id}-text`}
                    maxLength={1000}
                    value={d.text}
                    onChange={(e) => change({ text: e.target.value })}
                  />
                </Field>
              )}
              {saidBy}
            </>
          ) : d.what === "type" ? (
            <Choice
              label="Type"
              value={d.type}
              onChange={(type) => change({ type })}
              options={[
                { value: "", label: "Choose" },
                ...typeOptions(vocabulary.data?.types ?? [], types),
              ]}
            />
          ) : d.what === "source" ? (
            saidBy
          ) : d.what === "seen" ? (
            <>
              <Choice
                label="Which time"
                value={d.seen}
                onChange={(seen) => change({ seen: seen as Draft["seen"] })}
                options={[
                  { value: "first_seen", label: "First seen" },
                  { value: "last_seen", label: "Last seen" },
                ]}
              />
              {range("date")}
              <FieldDescription>
                True when any one value was seen then. Days are in UTC.
              </FieldDescription>
            </>
          ) : d.what === "mark" ? (
            <Choice
              label="Mark"
              value={d.mark}
              onChange={(mark) => change({ mark: mark as ExploreMark })}
              options={ALL_MARKS.map((m) => ({
                value: m,
                label: MARK_LABEL[m],
              }))}
            />
          ) : d.what === "linked" ? (
            <>
              <Choice
                label="Linked to"
                value={d.to_set}
                onChange={(to_set) => change({ to_set })}
                options={[
                  { value: "", label: "Anything" },
                  ...setItems.map((s) => ({
                    ...s,
                    label: `The set “${s.label}”`,
                  })),
                ]}
              />
              <Choice
                label="By"
                value={d.by}
                onChange={(by) => change({ by })}
                options={[
                  { value: "", label: "Any link" },
                  ...relations.map((r) => ({ value: r.by, label: r.label })),
                ]}
              />
              <Field>
                <FieldLabel htmlFor={`${id}-least`}>
                  To at least this many
                </FieldLabel>
                <Input
                  id={`${id}-least`}
                  type="number"
                  min={1}
                  value={d.at_least}
                  onChange={(e) => change({ at_least: e.target.value })}
                />
              </Field>
            </>
          ) : (
            <>
              <Choice
                label="Set"
                value={d.set}
                onChange={(next) => change({ set: next })}
                options={[{ value: "", label: "Choose" }, ...setItems]}
              />
              {sets.data && !setItems.length ? (
                <FieldDescription>
                  No sets saved yet. Save one with Save set.
                </FieldDescription>
              ) : null}
            </>
          )}
          <label className="flex items-center gap-2">
            <input
              type="checkbox"
              className="size-4 accent-primary"
              checked={d.out}
              onChange={(e) => change({ out: e.target.checked })}
            />
            Leave these out instead
          </label>
          <DialogFooter>
            <Button type="submit" disabled={!test}>
              Add filter
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

/** The types that occur, and the wider ones that cover them. */
function typeOptions(
  all: { name: string; kind_of: string[] }[],
  present: string[]
) {
  const names = new Set(present)
  for (const type of all)
    if (present.includes(type.name)) type.kind_of.forEach((k) => names.add(k))
  // Everything is a Thing.
  for (const top of ["Thing", "Interval"]) names.delete(top)
  return [...names]
    .map((name) => ({ value: name, label: schemaLabel(name) }))
    .sort((a, b) => a.label.localeCompare(b.label))
}
