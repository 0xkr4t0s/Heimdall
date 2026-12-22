import { useQuery } from "@tanstack/react-query"

import type { ExploreSet } from "@/api/gen/types.gen"
import { setText } from "@/features/explore/model"
import { Choice } from "@/features/explore/parts"
import { exploreCountsOptions } from "@/features/explore/queries"
import { useSavedSets } from "@/features/explore/saved-sets"
import { useWords } from "@/features/explore/use-words"
import { schemaLabel } from "@/features/graph/model"
import { EntitySearch } from "./entity-search"
import { setFrom, type SetChoice } from "./set-choice"

const LABEL: Record<SetChoice["from"], string> = {
  type: "All of one type",
  chosen: "Entities I choose",
  saved: "A saved set",
  search: "The search it has now",
  none: "Each other",
}

/** Which entities a block is about. */
export function SetPick({
  caseId,
  label,
  offer,
  value,
  was,
  onChange,
}: {
  caseId: string
  label: string
  offer: SetChoice["from"][]
  value: SetChoice
  /** What the block has now, which can be a search made in the Explorer. */
  was: ExploreSet | undefined
  onChange: (value: SetChoice) => void
}) {
  const types = useQuery({
    ...exploreCountsOptions({
      set: setFrom({ ...value, from: "type", type: "" }, caseId, undefined)!,
      by: [{ by: { field: "type" } }],
      limit: 200,
    }),
    enabled: offer.includes("type"),
  })
  const saved = useSavedSets(caseId, offer.includes("saved"))
  // One with an open start has nothing in it until it is given one.
  const sets = saved.data?.items.filter((s) => s.starts_from === null) ?? []
  const words = useWords(was ? [{ in: was }] : [], caseId)
  const keeps =
    was !== undefined &&
    (value.from === "search" || !("ids" in was || "saved" in was))
  const from: SetChoice["from"][] = offer.filter((o) => o !== "search")
  if (keeps) from.push("search")

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <Choice
        label={label}
        value={value.from}
        options={from.map((o) => ({ value: o, label: LABEL[o] }))}
        onChange={(next) =>
          onChange({ ...value, from: next as SetChoice["from"] })
        }
      />
      {value.from === "type" ? (
        <Choice
          label="Type"
          value={value.type}
          options={[
            { value: "", label: "All types" },
            ...[
              ...new Set([
                ...(types.data?.counts[0]?.buckets ?? []).map((b) => b.value),
                ...(value.type ? [value.type] : []),
              ]),
            ].map((type) => ({ value: type, label: schemaLabel(type) })),
          ]}
          onChange={(type) => onChange({ ...value, type })}
        />
      ) : value.from === "saved" ? (
        saved.isSuccess && sets.length === 0 ? (
          <p className="text-muted-foreground">
            No sets are saved yet. The Explorer saves a search as one.
          </p>
        ) : (
          <Choice
            label="Set"
            value={value.saved}
            options={[
              { value: "", label: "Choose a set" },
              ...sets.map((s) => ({ value: s.id, label: s.name })),
            ]}
            onChange={(id) => onChange({ ...value, saved: id })}
          />
        )
      ) : value.from === "chosen" ? (
        <EntitySearch
          caseId={caseId}
          label="Entities"
          many
          ids={value.ids}
          onChange={(ids) => onChange({ ...value, ids })}
        />
      ) : value.from === "search" ? (
        <p className="break-words text-muted-foreground">
          {setText(was, words)}
        </p>
      ) : null}
    </div>
  )
}
