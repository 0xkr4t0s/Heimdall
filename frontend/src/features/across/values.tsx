import { TriangleAlertIcon } from "lucide-react"

import type {
  Across,
  AcrossCase,
  AcrossProperty,
  AcrossValue,
} from "@/api/gen/types.gen"
import { valueText } from "@/features/explore/model"
import { casesOf, valuesOf } from "./model"
import { EntityLink, SaidBy, Section, useSome } from "./parts"

const VALUES_SHOWN = 5

type Shared = { at: string | undefined; cases: Map<string, AcrossCase> }

// Every value with the cases and sources that say it. Those that can't all be right come first,
// side by side.
export function Values({ page, at }: { page: Across; at: string | undefined }) {
  const properties = valuesOf(page)
  const shared = { at, cases: casesOf(page) }
  return (
    <Section title={at ? "What was known" : "What is known"}>
      {properties.length ? (
        <dl className="flex flex-col divide-y">
          {properties.map((p) => (
            <Property key={p.name} property={p} {...shared} />
          ))}
        </dl>
      ) : (
        <p className="text-muted-foreground">
          No values of its own, only links.
        </p>
      )}
    </Section>
  )
}

function Property({
  property: p,
  ...shared
}: { property: AcrossProperty } & Shared) {
  const { shown, more } = useSome(p.values, VALUES_SHOWN)
  const hidden = p.total - p.values.length
  return (
    <div className="grid gap-x-4 gap-y-1.5 py-3 first:pt-0 last:pb-0 sm:grid-cols-[minmax(0,1fr)_minmax(0,4fr)]">
      <dt className="flex flex-col gap-1 text-muted-foreground">
        {p.label}
        {p.disagree ? (
          <span className="flex items-center gap-1.5 text-sm font-semibold text-foreground">
            <TriangleAlertIcon aria-hidden="true" className="size-3.5" />
            The cases or sources disagree
          </span>
        ) : null}
      </dt>
      <dd className="flex min-w-0 flex-col gap-2.5">
        <ul
          className={
            p.disagree
              ? "grid gap-2.5 sm:grid-cols-[repeat(auto-fit,minmax(14rem,1fr))]"
              : "flex flex-col gap-2.5"
          }
        >
          {shown.map((v, i) => (
            <li
              // Two long values can start with the same characters.
              key={v.said[0]?.id ?? i}
              className={
                p.disagree
                  ? "flex min-w-0 flex-col gap-1 rounded-lg border p-3"
                  : "flex min-w-0 flex-col gap-0.5"
              }
            >
              <ValueOf value={v} type={p.type} at={shared.at} />
              <SaidBy said={v.said} total={v.total} cases={shared.cases} />
            </li>
          ))}
        </ul>
        {more}
        {hidden > 0 ? (
          <p className="text-sm text-muted-foreground">
            {hidden.toLocaleString("en")} more values are not listed here.
          </p>
        ) : null}
      </dd>
    </div>
  )
}

export function ValueOf({
  value: v,
  type,
  at,
}: {
  value: Pick<AcrossValue, "value" | "cut" | "entity">
  type?: string
  at: string | undefined
}) {
  return v.entity ? (
    <EntityLink entity={v.entity} at={at} />
  ) : (
    <span className="min-w-0 font-medium break-words whitespace-pre-line">
      {valueText(type, v.value)}
      {v.cut ? "…" : ""}
    </span>
  )
}
