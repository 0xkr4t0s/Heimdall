import { createFileRoute } from "@tanstack/react-router"

import { AcrossPage } from "@/features/across/across-page"
import { readAt } from "@/features/across/model"

type AcrossSearch = { at?: string }

// GRAPH-013: one thing in every case that knows it, so it belongs to none of them.
export const Route = createFileRoute("/_app/entities/$entityId")({
  staticData: { title: "Across cases" },
  // ?at= a day or a time to look back to.
  validateSearch: (search: Record<string, unknown>): AcrossSearch => {
    const at = readAt(search.at)
    return at ? { at } : {}
  },
  component: function Entity() {
    const { entityId } = Route.useParams()
    const { at } = Route.useSearch()
    const navigate = Route.useNavigate()
    return (
      <AcrossPage
        key={entityId}
        entityId={entityId}
        at={at}
        onAtChange={(next) =>
          void navigate({ search: next ? { at: next } : {} })
        }
      />
    )
  },
})
