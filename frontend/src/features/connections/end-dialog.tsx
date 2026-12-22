import * as React from "react"

import { errorMessage } from "@/api/errors"
import type { EntitySetOut, ExploreSet } from "@/api/gen/types.gen"
import { Segmented } from "@/components/segmented"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Skeleton } from "@/components/ui/skeleton"
import { entities } from "@/features/explore/model"
import { useSavedSets } from "@/features/explore/saved-sets"
import { EntityPicker } from "./entity-picker"

/** Chooses what stands at one end: an entity, a saved set, or a saved search from a start. */
export function EndDialog({
  title,
  description,
  caseId,
  exclude,
  onPick,
  onClose,
}: {
  title: string
  description: string
  caseId?: string
  exclude?: string
  onPick: (set: ExploreSet) => void
  onClose: () => void
}) {
  const [what, setWhat] = React.useState<"entity" | "set">("entity")
  const [open, setOpen] = React.useState<EntitySetOut | null>(null)
  const sets = useSavedSets(caseId)
  const items = sets.data?.items ?? []
  const pick = (set: ExploreSet) => {
    onPick(set)
    onClose()
  }
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        <div>
          <Segmented
            label="Choose"
            value={what}
            options={[
              { value: "entity", label: "An entity" },
              { value: "set", label: "A saved set" },
            ]}
            onChange={(next) => {
              setWhat(next)
              setOpen(null)
            }}
          />
        </div>
        {what === "entity" ? (
          <EntityPicker
            key="end"
            caseId={caseId}
            label="Name"
            exclude={exclude}
            onPick={(id) => pick({ ids: [id] })}
          />
        ) : open ? (
          <>
            <EntityPicker
              key={open.id}
              caseId={open.case_id ?? caseId}
              onlyCase={open.case_id !== null}
              label={`Start “${open.name}” from`}
              accepts={open.starts_from ?? undefined}
              onPick={(id) =>
                pick({
                  run: { set: { saved: open.id }, from: { ids: [id] } },
                })
              }
            />
            <Button
              variant="outline"
              className="w-fit"
              onClick={() => setOpen(null)}
            >
              Choose another set
            </Button>
          </>
        ) : sets.isPending ? (
          <Skeleton className="h-24" />
        ) : sets.isError ? (
          <p className="text-destructive">{errorMessage(sets.error)}</p>
        ) : items.length === 0 ? (
          <p className="text-muted-foreground">
            No sets saved yet. Save one in the Explorer.
          </p>
        ) : (
          <ul className="max-h-[50vh] divide-y overflow-y-auto rounded-lg border">
            {items.map((s) => (
              <li key={s.id}>
                <button
                  type="button"
                  onClick={() =>
                    s.starts_from ? setOpen(s) : pick({ saved: s.id })
                  }
                  className="flex w-full min-w-0 flex-col px-3 py-2 text-left hover:bg-muted"
                >
                  <span className="font-medium break-words">{s.name}</span>
                  <span className="text-sm text-muted-foreground">
                    {s.kind === "list"
                      ? `List of ${entities(s.size ?? 0)}`
                      : s.starts_from
                        ? "Search, asks what to start from"
                        : "Search"}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  )
}
