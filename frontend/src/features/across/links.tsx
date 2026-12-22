import type { Across, AcrossEdge } from "@/api/gen/types.gen"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { useVocabulary } from "@/features/explore/use-words"
import { schemaLabel } from "@/features/graph/model"
import { linkGroups, type LinkGroup } from "./model"
import { CaseLink, EntityLink, EvidenceLinks, Section, useSome } from "./parts"

const ROWS_SHOWN = 8

export function Links({ page, at }: { page: Across; at: string | undefined }) {
  return (
    <Section title="Linked to" count={page.linked.length}>
      {page.linked.length ? (
        <LinkList
          edges={page.linked}
          self={new Set(page.entities.map((e) => e.id))}
          at={at}
        />
      ) : (
        <p className="text-muted-foreground">
          {at
            ? "It was linked to nothing by then."
            : "Not linked to anything yet. Tools add links as they find them."}
        </p>
      )}
    </Section>
  )
}

export function LinkList({
  edges,
  self,
  at,
}: {
  edges: AcrossEdge[]
  self: ReadonlySet<string>
  at: string | undefined
}) {
  const vocabulary = useVocabulary()
  return (
    <div className="flex flex-col gap-4">
      {linkGroups(edges, self, vocabulary.data).map((g) => (
        <Group key={g.label} group={g} at={at} />
      ))}
    </div>
  )
}

function Group({ group, at }: { group: LinkGroup; at: string | undefined }) {
  const sourceTitle = useSourceTitle()
  const { shown, more } = useSome(group.rows, ROWS_SHOWN)
  return (
    <div className="flex flex-col gap-1.5">
      <h3 className="text-base text-muted-foreground">
        {group.label}{" "}
        <span className="tabular-nums">
          {group.rows.length > 1 ? group.rows.length : ""}
        </span>
      </h3>
      <ul className="flex flex-col gap-2">
        {shown.map((row) => (
          <li key={row.key} className="flex min-w-0 flex-col gap-0.5">
            <span>
              <EntityLink entity={row.other} at={at} />{" "}
              <span className="text-sm text-muted-foreground">
                {schemaLabel(row.other.schema)}
              </span>
            </span>
            <span className="flex flex-wrap gap-x-3 text-sm text-muted-foreground">
              <CaseLink kase={row.case} entityId={row.other.id} />
              <span>{row.sources.map(sourceTitle).join(", ")}</span>
              <EvidenceLinks caseId={row.case.id} evidence={row.evidence} />
            </span>
          </li>
        ))}
      </ul>
      {more}
    </div>
  )
}
