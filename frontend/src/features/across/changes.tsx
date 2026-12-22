import type * as React from "react"

import type {
  Across,
  AcrossChange,
  AcrossChanges,
  AcrossMoved,
} from "@/api/gen/types.gen"
import { useVocabulary } from "@/features/explore/use-words"
import { atText, captionOf, casesOf } from "./model"
import { LinkList } from "./links"
import { NoteList } from "./notes"
import { SaidBy, Section, useSome } from "./parts"
import { ValueOf } from "./values"

const SHOWN = 8

// From the date shown until now. What came and went in between isn't in it.
export function ChangesSince({
  page,
  changes,
  at,
}: {
  page: Across
  changes: AcrossChanges
  at: string
}) {
  const vocabulary = useVocabulary()
  const type = (prop: string) =>
    vocabulary.data?.properties.find((p) => p.name === prop)?.kind
  const cases = casesOf(page)
  for (const m of [...changes.joined, ...changes.left])
    cases.set(m.entity.case.id, m.entity.case)
  const values = (is: (c: AcrossChange) => boolean) => changes.values.filter(is)
  const came = values((c) => c.is && !c.was)
  const went = values((c) => c.was && !c.is)
  const both = values((c) => c.is && c.was)
  // Now its links can also be those of what joined it.
  const self = new Set([
    ...page.entities.map((e) => e.id),
    ...changes.joined.flatMap((m) => [m.id, m.entity.id]),
  ])
  const none =
    !changes.joined.length &&
    !changes.left.length &&
    !changes.values.length &&
    !changes.linked.length &&
    !changes.unlinked.length &&
    !changes.notes.length
  const change = (c: AcrossChange) => (
    <>
      <span className="flex flex-wrap items-baseline gap-x-2">
        <span className="text-muted-foreground">{c.label}</span>
        <ValueOf value={c} type={type(c.property)} at={undefined} />
      </span>
      {c.came.length ? <SaidBy said={c.came} cases={cases} /> : null}
      {c.went.length ? <SaidBy said={c.went} cases={cases} /> : null}
    </>
  )
  const moved = (m: AcrossMoved) => (
    <span>
      <span className="font-medium">{captionOf(m.entity)}</span>{" "}
      <span className="text-sm text-muted-foreground">
        in {m.entity.case.title}
        {m.id === m.entity.id ? "" : ", merged into it"}
      </span>
    </span>
  )
  return (
    <Section title={`What changed since ${atText(at)}`}>
      {none ? (
        <p className="text-muted-foreground">
          Nothing. What is known now was known then.
        </p>
      ) : (
        <div className="flex flex-col gap-4">
          <List title="Became part of it" items={changes.joined} row={moved} />
          <List title="No longer part of it" items={changes.left} row={moved} />
          <List title="New values" items={came} row={change} />
          <List title="No longer said" items={went} row={change} />
          <List title="Said by more or by fewer" items={both} row={change} />
          {changes.linked.length ? (
            <Part title="New links" count={changes.linked.length}>
              <LinkList edges={changes.linked} self={self} at={undefined} />
            </Part>
          ) : null}
          {changes.unlinked.length ? (
            <Part title="Links that are gone" count={changes.unlinked.length}>
              <LinkList edges={changes.unlinked} self={self} at={at} />
            </Part>
          ) : null}
          {changes.notes.length ? (
            <Part title="Notes written or edited" count={changes.notes.length}>
              <NoteList notes={changes.notes} cases={cases} />
            </Part>
          ) : null}
        </div>
      )}
    </Section>
  )
}

function Part({
  title,
  count,
  children,
}: {
  title: string
  count: number
  children: React.ReactNode
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <h3 className="text-base font-semibold">
        {title}{" "}
        <span className="font-normal text-muted-foreground tabular-nums">
          {count}
        </span>
      </h3>
      {children}
    </div>
  )
}

function List<T>({
  title,
  items,
  row,
}: {
  title: string
  items: T[]
  row: (item: T) => React.ReactNode
}) {
  const { shown, more } = useSome(items, SHOWN)
  if (!items.length) return null
  return (
    <Part title={title} count={items.length}>
      <ul className="flex flex-col gap-2">
        {shown.map((item, i) => (
          <li key={i} className="flex min-w-0 flex-col gap-0.5">
            {row(item)}
          </li>
        ))}
      </ul>
      {more}
    </Part>
  )
}
