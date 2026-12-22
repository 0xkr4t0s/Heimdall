import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { ChevronDownIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createSetMutation,
  deleteSetMutation,
  listCasesOptions,
  listSetsOptions,
  updateSetMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { EntitySetOut, ExploreSet, ExploreSort } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Textarea } from "@/components/ui/textarea"
import { entities } from "./model"
import { Choice } from "./parts"

const MAX_LISTED = 10_000

/** After a set changes: the list of them, and every search that could be made from it. */
function useRefreshSets() {
  const queryClient = useQueryClient()
  return () =>
    queryClient.invalidateQueries({
      predicate: (q) =>
        ["listSets", "explore", "exploreCounts"].includes(
          (q.queryKey[0] as { _id?: string } | undefined)?._id ?? ""
        ),
    })
}

export function useSavedSets(caseId?: string, enabled = true) {
  return useQuery({
    ...listSetsOptions({ query: caseId ? { case_id: caseId } : {} }),
    enabled,
  })
}

// GRAPH-011: a set is kept as its search, asked again each time, or as the entities it has now.
export function SaveSetDialog({
  open,
  onOpenChange,
  set,
  everywhere,
  picked,
  total,
  columns,
  sort,
  caseId,
  onSaved,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  set: ExploreSet
  /** The same search without the limit to this case. */
  everywhere: ExploreSet
  /** The entities chosen by hand, which can only be a list. */
  picked: string[]
  total: number
  columns: string[] | undefined
  sort: ExploreSort[] | undefined
  caseId?: string
  onSaved: (saved: EntitySetOut) => void
}) {
  const id = React.useId()
  const [name, setName] = React.useState("")
  const [note, setNote] = React.useState("")
  const [kind, setKind] = React.useState("query")
  const [reach, setReach] = React.useState("case")
  const refresh = useRefreshSets()
  const fixed = picked.length > 0 || kind === "list"
  const n = picked.length || total
  const inCase = caseId !== undefined && (fixed || reach === "case")
  const save = useMutation({
    ...createSetMutation(),
    onSuccess: (saved) => {
      toast.success(`Saved “${saved.name}”`)
      void refresh()
      onOpenChange(false)
      setName("")
      setNote("")
      onSaved(saved)
    },
  })
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        save.reset()
        onOpenChange(next)
      }}
    >
      <DialogContent className="sm:max-w-md">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (!name.trim()) return
            save.mutate({
              body: {
                name: name.trim(),
                ...(note.trim() ? { note: note.trim() } : {}),
                set: picked.length
                  ? { ids: picked }
                  : inCase || !caseId
                    ? set
                    : everywhere,
                ...(fixed && !picked.length ? { fixed: true } : {}),
                ...(inCase ? { case_id: caseId } : {}),
                ...(columns ? { columns } : {}),
                ...(sort ? { sort } : {}),
              },
            })
          }}
        >
          <DialogHeader>
            <DialogTitle>Save set</DialogTitle>
            <DialogDescription>
              {picked.length
                ? `Keeps the ${entities(n)} you chose as a list.`
                : "Keeps this search with its columns and order."}
            </DialogDescription>
          </DialogHeader>
          <Field>
            <FieldLabel htmlFor={`${id}-name`}>Name</FieldLabel>
            <Input
              id={`${id}-name`}
              value={name}
              onChange={(e) => setName(e.target.value)}
              required
              maxLength={200}
              autoFocus
            />
          </Field>
          <Field>
            <FieldLabel htmlFor={`${id}-note`}>Note (optional)</FieldLabel>
            <Textarea
              id={`${id}-note`}
              rows={2}
              maxLength={2000}
              value={note}
              onChange={(e) => setNote(e.target.value)}
            />
          </Field>
          {picked.length ? null : (
            <Choice
              label="Keep"
              value={kind}
              onChange={setKind}
              options={[
                {
                  value: "query",
                  label: "The search: new matches join by themselves",
                },
                ...(n > 0 && n <= MAX_LISTED
                  ? [
                      {
                        value: "list",
                        label: `The ${entities(n)} it has now, as a list`,
                      },
                    ]
                  : []),
              ]}
            />
          )}
          {caseId && !fixed ? (
            <Choice
              label="Search in"
              value={reach}
              onChange={setReach}
              options={[
                { value: "case", label: "This case" },
                { value: "all", label: "Every case" },
              ]}
            />
          ) : null}
          {save.isError ? (
            <p className="text-destructive">{errorMessage(save.error)}</p>
          ) : null}
          <DialogFooter>
            <Button type="submit" disabled={!name.trim() || save.isPending}>
              Save set
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function SavedSetsDialog({
  open,
  onOpenChange,
  caseId,
  current,
  onOpen,
  onDeleted,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  caseId?: string
  current: string | undefined
  onOpen: (saved: EntitySetOut) => void
  onDeleted: (id: string) => void
}) {
  const sets = useSavedSets(caseId, open)
  const cases = useQuery(listCasesOptions())
  const refresh = useRefreshSets()
  const [doomed, setDoomed] = React.useState<EntitySetOut | null>(null)
  const remove = useMutation({
    ...deleteSetMutation(),
    onSuccess: (_, { path }) => {
      toast.success("Set deleted. Its entities stay.")
      setDoomed(null)
      onDeleted(path.set_id)
      void refresh()
    },
    onError: (e) => {
      setDoomed(null)
      toast.error(errorMessage(e))
    },
  })
  const items = sets.data?.items ?? []
  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>Saved sets</DialogTitle>
          </DialogHeader>
          {sets.isPending ? (
            <Skeleton className="h-24" />
          ) : sets.isError ? (
            <p className="text-destructive">{errorMessage(sets.error)}</p>
          ) : items.length === 0 ? (
            <p className="text-muted-foreground">
              None yet. Search for something, then choose Save set.
            </p>
          ) : (
            <ul className="max-h-[60vh] divide-y overflow-y-auto rounded-lg border">
              {items.map((s) => (
                <li key={s.id} className="flex items-center gap-2 px-3 py-2">
                  <button
                    type="button"
                    aria-current={s.id === current || undefined}
                    onClick={() => {
                      onOpen(s)
                      onOpenChange(false)
                    }}
                    className="group flex min-w-0 flex-1 flex-col text-left"
                  >
                    <span className="font-medium break-words group-hover:underline">
                      {s.name}
                    </span>
                    <span className="text-sm text-muted-foreground">
                      {s.kind === "list"
                        ? `List of ${entities(s.size ?? 0)}`
                        : "Search"}
                      {", "}
                      {s.case_id
                        ? (cases.data?.items.find((c) => c.id === s.case_id)
                            ?.title ?? "one case")
                        : "every case"}
                      {", changed "}
                      <Time value={s.updated_at} />
                    </span>
                    {s.note ? (
                      <span className="text-sm break-words text-text-secondary">
                        {s.note}
                      </span>
                    ) : null}
                  </button>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Delete set ${s.name}`}
                    onClick={() => setDoomed(s)}
                  >
                    <Trash2Icon />
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        open={doomed !== null}
        onOpenChange={(next) => {
          if (!next) setDoomed(null)
        }}
        title={`Delete the set “${doomed?.name ?? ""}”?`}
        description="Its entities stay in their cases. The set can't be brought back."
        confirmLabel="Delete set"
        pending={remove.isPending}
        onConfirm={() => {
          if (doomed) remove.mutate({ path: { set_id: doomed.id } })
        }}
      />
    </>
  )
}

/** Save, and what else can be done with a set that is already saved. */
export function SaveMenu({
  saved,
  open,
  changed,
  set,
  columns,
  sort,
  picked,
  disabled,
  onSaveNew,
}: {
  saved: EntitySetOut[]
  /** The set the table was opened from. */
  open: EntitySetOut | undefined
  changed: boolean
  set: ExploreSet
  columns: string[] | undefined
  sort: ExploreSort[] | undefined
  picked: string[]
  disabled: boolean
  onSaveNew: () => void
}) {
  const refresh = useRefreshSets()
  const update = useMutation({
    ...updateSetMutation(),
    onSuccess: (s) => {
      toast.success(
        s.kind === "list"
          ? `“${s.name}” now has ${entities(s.size ?? 0)}`
          : `Saved “${s.name}”`
      )
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const lists = picked.length
    ? saved.filter((s) => s.kind === "list" && s.id !== open?.id).slice(0, 8)
    : []
  const path = open ? { set_id: open.id } : undefined
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="outline"
            size="sm"
            disabled={disabled || update.isPending}
          >
            Save set
            <ChevronDownIcon />
          </Button>
        }
      />
      <DropdownMenuContent align="end" className="min-w-64">
        <DropdownMenuItem onClick={onSaveNew}>
          {picked.length
            ? `Save the ${picked.length} chosen as a new set…`
            : "Save as a new set…"}
        </DropdownMenuItem>
        {path && open?.kind === "query" && changed && !picked.length ? (
          <DropdownMenuItem
            onClick={() =>
              update.mutate({
                path,
                body: { set, columns: columns ?? [], sort: sort ?? [] },
              })
            }
          >
            Save the changes to “{open.name}”
          </DropdownMenuItem>
        ) : null}
        {path && open?.kind === "list" && picked.length ? (
          <DropdownMenuItem
            onClick={() => update.mutate({ path, body: { remove: picked } })}
          >
            Take the {picked.length} chosen out of “{open.name}”
          </DropdownMenuItem>
        ) : null}
        {lists.map((s) => (
          <DropdownMenuItem
            key={s.id}
            onClick={() =>
              update.mutate({ path: { set_id: s.id }, body: { add: picked } })
            }
          >
            Add the {picked.length} chosen to “{s.name}”
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
