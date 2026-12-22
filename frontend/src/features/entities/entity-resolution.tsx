import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  listEntitiesOptions,
  listMergesOptions,
  mergeEntitiesMutation,
  splitEntityMutation,
  undoMergeMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EntityDetail, MergeOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useSourceTitle } from "@/features/adapters/tool-titles"

import { invalidateGraph } from "./invalidate"

const block = "flex flex-col gap-2"
const heading = "text-sm font-semibold text-muted-foreground"

/**
 * Merge, split and undo for one entity (GRAPH-004), for the entity side panel. `onOpen` is called
 * with an entity the operator should look at next: the kept one, or the one split off.
 */
export function EntityResolution({
  entity,
  onOpen,
}: {
  entity: EntityDetail
  onOpen?: (entityId: string) => void
}) {
  if (entity.merged_into) {
    return (
      <p className="text-sm text-muted-foreground">
        Merged into another entity.{" "}
        {onOpen ? (
          <button
            type="button"
            className="text-accent-foreground hover:underline"
            onClick={() => onOpen(entity.merged_into!)}
          >
            Open it
          </button>
        ) : null}
      </p>
    )
  }
  return (
    <div className="flex flex-col gap-5">
      <MergeHistory entityId={entity.id} />
      <MergeWith entity={entity} onOpen={onOpen} />
      <Split entity={entity} onOpen={onOpen} />
    </div>
  )
}

function MergeHistory({ entityId }: { entityId: string }) {
  const merges = useQuery(listMergesOptions({ path: { entity_id: entityId } }))
  const items = merges.data?.items ?? []
  if (!items.length) return null
  return (
    <section className={block} aria-label="Merges">
      <h3 className={heading}>Merged here</h3>
      <ul className="flex flex-col">
        {items.map((m) => (
          <MergeRow key={m.id} merge={m} />
        ))}
      </ul>
    </section>
  )
}

function MergeRow({ merge: m }: { merge: MergeOut }) {
  const queryClient = useQueryClient()
  const undo = useMutation({
    ...undoMergeMutation(),
    onSuccess: () => {
      toast.success(`Undid the merge of ${m.merged.caption}`)
      return invalidateGraph(queryClient)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <li className="flex items-center gap-3 border-t py-2 text-base first:border-t-0">
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate font-medium">{m.merged.caption}</span>
        <span className="text-sm text-muted-foreground">
          {m.actor === "system" ? "Automatically: " : ""}
          {m.reason} · <Time value={m.ts} />
        </span>
      </div>
      {m.undone_at ? (
        <span className="text-sm text-muted-foreground">
          Undone <Time value={m.undone_at} />
        </span>
      ) : (
        <Button
          size="sm"
          variant="outline"
          disabled={undo.isPending}
          aria-label={`Undo merge of ${m.merged.caption}`}
          onClick={() => undo.mutate({ path: { merge_id: m.id } })}
        >
          Undo
        </Button>
      )}
    </li>
  )
}

function MergeWith({
  entity,
  onOpen,
}: {
  entity: EntityDetail
  onOpen?: (entityId: string) => void
}) {
  const queryClient = useQueryClient()
  const [q, setQ] = React.useState("")
  const term = q.trim()
  const found = useQuery({
    ...listEntitiesOptions({
      path: { case_id: entity.case_id },
      query: { q: term, limit: 8 },
    }),
    enabled: term.length >= 2,
  })
  const merge = useMutation({
    ...mergeEntitiesMutation(),
    onSuccess: (kept) => {
      toast.success(`Merged into ${kept.caption}`)
      setQ("")
      onOpen?.(kept.id)
      return invalidateGraph(queryClient)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const others = (found.data?.items ?? []).filter((e) => e.id !== entity.id)
  return (
    <section className={block} aria-label="Merge with another entity">
      <h3 className={heading}>Merge with</h3>
      <Input
        aria-label="Find an entity to merge"
        placeholder="Find an entity in this case"
        value={q}
        onChange={(e) => setQ(e.target.value)}
      />
      {term.length >= 2 && found.data ? (
        others.length ? (
          <ul className="flex flex-col">
            {others.map((e) => (
              <li
                key={e.id}
                className="flex items-center gap-3 border-t py-1.5 text-base first:border-t-0"
              >
                <span className="min-w-0 flex-1 truncate">
                  {e.caption}{" "}
                  <span className="text-muted-foreground">{e.schema}</span>
                </span>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={merge.isPending}
                  aria-label={`Merge ${e.caption} into this entity`}
                  onClick={() =>
                    merge.mutate({ body: { keep: entity.id, merge: [e.id] } })
                  }
                >
                  Merge
                </Button>
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-sm text-muted-foreground">
            No other entity matches.
          </p>
        )
      ) : null}
    </section>
  )
}

function Split({
  entity,
  onOpen,
}: {
  entity: EntityDetail
  onOpen?: (entityId: string) => void
}) {
  const queryClient = useQueryClient()
  const sourceTitle = useSourceTitle()
  const [chosen, setChosen] = React.useState<Set<number>>(new Set())
  const live = entity.statements.filter((st) => !st.retracted_at)
  const split = useMutation({
    ...splitEntityMutation(),
    onSuccess: (created) => {
      toast.success(`Split off ${created.caption}`)
      setChosen(new Set())
      onOpen?.(created.id)
      return invalidateGraph(queryClient)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  if (live.length < 2) return null
  const toggle = (id: number) =>
    setChosen((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  const valid = chosen.size > 0 && chosen.size < live.length
  return (
    <section className={block} aria-label="Split">
      <h3 className={heading}>Split</h3>
      <p className="text-sm text-muted-foreground">
        Pick the statements that belong to something else. They move to a new
        entity; the originals stay on record as retracted.
      </p>
      <ul className="flex flex-col">
        {live.map((st) => (
          <li
            key={st.id}
            className="border-t py-1.5 text-base first:border-t-0"
          >
            <label className="flex items-center gap-2.5">
              <input
                type="checkbox"
                className="size-4 accent-primary"
                checked={chosen.has(st.id)}
                onChange={() => toggle(st.id)}
              />
              <span className="text-muted-foreground">{st.prop}</span>
              <span className="min-w-0 flex-1 truncate">{st.value}</span>
              <span className="text-sm text-muted-foreground">
                {sourceTitle(st.adapter ?? st.origin)}
              </span>
            </label>
          </li>
        ))}
      </ul>
      <Button
        size="sm"
        variant="outline"
        className="self-start"
        disabled={!valid || split.isPending}
        onClick={() =>
          split.mutate({
            path: { entity_id: entity.id },
            body: { statement_ids: [...chosen] },
          })
        }
      >
        Split into new entity
      </Button>
    </section>
  )
}
