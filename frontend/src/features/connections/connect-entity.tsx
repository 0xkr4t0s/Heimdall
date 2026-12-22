import { Link, useNavigate } from "@tanstack/react-router"
import { RouteIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { useSavedSets } from "@/features/explore/saved-sets"
import { startedFrom, takesStart } from "@/features/explore/starts"
import { useVocabulary } from "@/features/explore/use-words"

// GRAPH-012, for the entity panel: how this entity is connected to another, and the saved searches
// that can start from it.

export function ConnectEntity({
  caseId,
  entityId,
  schema,
  onConnect,
}: {
  caseId: string
  entityId: string
  schema: string
  /** Where the other end can be picked on screen; else the Connections screen asks for it. */
  onConnect?: () => void
}) {
  const navigate = useNavigate()
  const vocabulary = useVocabulary()
  // A relationship is a link, never an end.
  if (vocabulary.data?.types.find((t) => t.name === schema)?.link) return null
  return (
    <Button
      variant="outline"
      size="sm"
      onClick={
        onConnect ??
        (() =>
          void navigate({
            to: "/cases/$caseId/graph/connections",
            params: { caseId },
            search: { from: { ids: [entityId] } },
          }))
      }
    >
      <RouteIcon />
      Connected to…
    </Button>
  )
}

export function SearchesFromHere({
  caseId,
  entityId,
  schema,
}: {
  caseId: string
  entityId: string
  schema: string
}) {
  const vocabulary = useVocabulary()
  const sets = useSavedSets(caseId)
  const items = (sets.data?.items ?? []).filter((s) =>
    takesStart(s, schema, vocabulary.data)
  )
  if (!items.length) return null
  return (
    <section className="flex flex-col gap-2" aria-label="Searches from here">
      <h3 className="text-base font-semibold">Searches from here</h3>
      <ul className="flex flex-col gap-1 text-base">
        {items.map((s) => (
          <li key={s.id} className="flex flex-col">
            <Link
              to="/cases/$caseId/explore"
              params={{ caseId }}
              search={startedFrom(s, [entityId])}
              className="w-fit text-accent-foreground hover:underline"
            >
              {s.name}
            </Link>
            {s.note ? (
              <span className="text-sm break-words text-muted-foreground">
                {s.note}
              </span>
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  )
}
