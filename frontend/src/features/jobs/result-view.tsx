import * as React from "react"

import type { ResultOut } from "@/api/gen/types.gen"
import { VIEWS } from "./results/kinds"
import { AsJson, Fields, ResultTable, count } from "./results/parts"

// UI-012: every result as a table or a card, its JSON one click away. The views are in `results/`,
// by area; `results/kinds.ts` says which kind of result has which.

/** An older run can have stored a result its view no longer fits. It then shows by field name. */
class Readable extends React.Component<
  { otherwise: React.ReactNode; children: React.ReactNode },
  { failed: boolean }
> {
  state = { failed: false }

  static getDerivedStateFromError() {
    return { failed: true }
  }

  render() {
    return this.state.failed ? this.props.otherwise : this.props.children
  }
}

const FRAME = "flex flex-col gap-2 rounded-md bg-muted/60 px-3 py-2 text-sm"

/** The results of one kind: the rows of a table, or a card each. */
function Kind({
  kind,
  results,
  caseId,
}: {
  kind: string
  results: ResultOut[]
  caseId: string
}) {
  const view = Object.hasOwn(VIEWS, kind) ? VIEWS[kind] : undefined
  const cards = (show: (data: unknown) => React.ReactNode) => (
    <ol className="flex flex-col gap-1.5">
      {results.map((r) => (
        <li key={r.id} className={FRAME}>
          <Readable otherwise={<Fields data={r.payload} />}>
            {show(r.payload)}
          </Readable>
          <AsJson value={r.payload} />
        </li>
      ))}
    </ol>
  )
  const plain = cards((data) => <Fields data={data} />)
  if (!view) return plain
  if (view.as === "card") {
    const Show = view.show as (data: unknown, caseId: string) => React.ReactNode
    return cards((data) => <Shown show={() => Show(data, caseId)} />)
  }
  return (
    <Readable otherwise={plain}>
      <section className={FRAME}>
        <h4 className="font-medium">
          {count(results.length, view.one, view.many)}
        </h4>
        <ResultTable
          view={view}
          rows={results.map((r) => ({ id: r.id, data: r.payload }))}
          caseId={caseId}
        />
        <AsJson
          value={
            results.length === 1
              ? results[0].payload
              : results.map((r) => r.payload)
          }
        />
      </section>
    </Readable>
  )
}

/** Runs a view inside `Readable`, which only catches what its children throw. */
function Shown({ show }: { show: () => React.ReactNode }) {
  return show()
}

/** A job's results, those of one kind together, in the order the kinds first came. */
export function ResultList({
  results,
  caseId,
}: {
  results: ResultOut[]
  caseId: string
}) {
  const kinds = new Map<string, ResultOut[]>()
  for (const r of results) {
    const some = kinds.get(r.kind)
    if (some) some.push(r)
    else kinds.set(r.kind, [r])
  }
  return (
    <div className="flex flex-col gap-2.5">
      {[...kinds].map(([kind, some]) => (
        <Kind key={kind} kind={kind} results={some} caseId={caseId} />
      ))}
    </div>
  )
}
