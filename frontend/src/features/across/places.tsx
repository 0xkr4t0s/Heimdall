import { useInfiniteQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { errorText, exploreOptions } from "@/features/explore/queries"
import { MAP_COLUMNS, placedSet } from "@/features/explore/model"
import { SetMap } from "@/features/explore/set-map"
import { Skeleton } from "@/components/ui/skeleton"
import { Section } from "./parts"

// Where it and what it is linked to are, as far as they have coordinates of their own.
export function Places({ ids, at }: { ids: string[]; at: string | undefined }) {
  const navigate = useNavigate()
  const set = placedSet({ where: [{ in: { ids } }] })
  // What the map asks for too, so it is read once.
  const found = useInfiniteQuery(
    exploreOptions({ set, columns: MAP_COLUMNS, limit: 500 })
  )
  const total = found.data?.pages[0]?.total ?? 0
  return (
    <Section title="Places">
      {found.isError ? (
        <p className="text-destructive">{errorText(found.error)}</p>
      ) : found.isPending ? (
        <Skeleton className="h-24" />
      ) : total === 0 ? (
        <p className="text-muted-foreground">
          Neither it nor anything it is linked to has coordinates.
        </p>
      ) : (
        <>
          {at ? (
            <p className="text-sm text-muted-foreground">
              What it was linked to then, at the coordinates known today.
            </p>
          ) : null}
          <div className="overflow-hidden rounded-lg border">
            <SetMap
              set={set}
              total={ids.length}
              selected={null}
              className="h-80"
              onOpen={(item) =>
                void navigate({
                  to: "/entities/$entityId",
                  params: { entityId: item.id },
                  search: at ? { at } : {},
                })
              }
            />
          </div>
        </>
      )}
    </Section>
  )
}
