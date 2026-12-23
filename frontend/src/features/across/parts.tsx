import * as React from "react"
import { Link } from "@tanstack/react-router"

import type {
  AcrossCase,
  AcrossEntity,
  AcrossStatement,
} from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { shortHash } from "@/lib/format"
import { captionOf, sayings } from "./model"

const EVIDENCE_SHOWN = 3

export function Section({
  title,
  count,
  actions,
  children,
}: {
  title: string
  count?: number
  actions?: React.ReactNode
  children: React.ReactNode
}) {
  const id = React.useId()
  return (
    <section
      aria-labelledby={id}
      className="flex min-w-0 flex-col gap-3 rounded-xl border bg-card p-5"
    >
      <div className="flex flex-wrap items-center gap-2">
        <h2 id={id} className="text-lg font-semibold">
          {title}
        </h2>
        {count !== undefined ? (
          <span className="text-base text-muted-foreground tabular-nums">
            {count.toLocaleString("en")}
          </span>
        ) : null}
        {actions ? <div className="ml-auto flex gap-2">{actions}</div> : null}
      </div>
      {children}
    </section>
  )
}

/** The first items of a list, and a button for the rest. */
export function useSome<T>(items: T[], most: number) {
  const [all, setAll] = React.useState(false)
  const rest = items.length - most
  return {
    shown: all ? items : items.slice(0, most),
    more:
      rest > 0 ? (
        <Button
          variant="outline"
          size="xs"
          className="self-start"
          onClick={() => setAll((now) => !now)}
        >
          {all ? "Show fewer" : `Show ${rest.toLocaleString("en")} more`}
        </Button>
      ) : null,
  }
}

/** Another entity's own page, on the same date. */
export function EntityLink({
  entity,
  at,
}: {
  entity: AcrossEntity
  at: string | undefined
}) {
  return (
    <Link
      to="/entities/$entityId"
      params={{ entityId: entity.id }}
      search={at ? { at } : {}}
      className="font-medium break-words text-accent-foreground hover:underline"
    >
      {captionOf(entity)}
    </Link>
  )
}

/** A case, at the entity's place in its graph. */
export function CaseLink({
  kase,
  entityId,
}: {
  kase: AcrossCase
  entityId: string
}) {
  return (
    <Link
      to="/cases/$caseId/graph"
      params={{ caseId: kase.id }}
      search={{ root: entityId }}
      title="Show in the case's graph"
      className="font-medium text-text-secondary hover:underline"
    >
      {kase.title}
    </Link>
  )
}

export function EvidenceLinks({
  caseId,
  evidence,
}: {
  caseId: string
  evidence: string[]
}) {
  return (
    <>
      {evidence.slice(0, EVIDENCE_SHOWN).map((sha) => (
        <EvidenceLink
          key={sha}
          caseId={caseId}
          sha256={sha}
          className="font-mono text-accent-foreground hover:underline"
        >
          evidence {shortHash(sha)}
        </EvidenceLink>
      ))}
      {evidence.length > EVIDENCE_SHOWN ? (
        <span>and {evidence.length - EVIDENCE_SHOWN} more files</span>
      ) : null}
    </>
  )
}

/** Who says a value: a line for each case that has it. */
export function SaidBy({
  said,
  total,
  cases,
}: {
  said: AcrossStatement[]
  total?: number
  cases: Map<string, AcrossCase>
}) {
  const sourceTitle = useSourceTitle()
  const hidden = (total ?? said.length) - said.length
  return (
    <ul className="flex flex-col gap-0.5 text-sm text-muted-foreground">
      {sayings(said).map((s) => (
        <li key={s.entityId} className="flex flex-wrap gap-x-3">
          <CaseLink
            kase={
              cases.get(s.caseId) ?? { id: s.caseId, title: "Another case" }
            }
            entityId={s.entityId}
          />
          <span>{s.sources.map(sourceTitle).join(", ")}</span>
          {s.confidence < 1 ? (
            <span>confidence {Math.round(s.confidence * 100)}%</span>
          ) : null}
          <span>
            since <Time value={s.since} />
          </span>
          {s.retractedAt ? (
            <span>
              taken back <Time value={s.retractedAt} />
            </span>
          ) : null}
          <EvidenceLinks caseId={s.caseId} evidence={s.evidence} />
        </li>
      ))}
      {hidden > 0 ? (
        <li>and {hidden.toLocaleString("en")} more statements</li>
      ) : null}
    </ul>
  )
}
