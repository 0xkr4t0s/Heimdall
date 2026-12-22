import * as React from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { NotebookPenIcon } from "lucide-react"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  listDossiersOptions,
  listDossiersQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import { createDossier, getDossier, saveDossier } from "@/api/gen/sdk.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Choice } from "@/features/explore/parts"
import { openDraft } from "./draft"
import { KIND_LABEL, withId, type Block, type NewBlock } from "./model"

const NEW = ""
/** Someone else can save in between: another tab, or the editor itself. */
const TRIES = 3

/** Puts a block at the end of a dossier. */
export async function putAtEnd(dossierId: string, block: Block) {
  const draft = openDraft(dossierId)
  if (draft) {
    // The editor has changes that aren't saved yet; a save of our own would be in its way.
    if (await draft.flush()) {
      draft.change((doc) => ({ ...doc, blocks: [...doc.blocks, block] }))
      if (await draft.flush()) return
      // Left in, it would be there twice after another try.
      draft.change((doc) => ({
        ...doc,
        blocks: doc.blocks.filter((b) => b.id !== block.id),
      }))
    }
    throw new Error("The dossier has changes that couldn't be saved. Open it.")
  }
  for (let n = 1; ; n += 1) {
    const { data } = await getDossier({
      path: { dossier_id: dossierId },
      throwOnError: true,
    })
    try {
      await saveDossier({
        path: { dossier_id: dossierId },
        body: {
          revision: data.revision,
          title: data.title,
          blocks: [...data.blocks, block],
        },
        throwOnError: true,
      })
      return
    } catch (e) {
      if (n === TRIES || !(e instanceof ApiError && e.status === 409)) throw e
    }
  }
}

/** A button that puts what a screen shows into a dossier of the case, new or there already. */
export function AddToDossier({
  caseId,
  block,
  disabled,
  title,
  note,
}: {
  caseId: string
  block: NewBlock
  disabled?: boolean
  title?: string
  /** What the dossier will show differently from the screen. */
  note?: string
}) {
  const [open, setOpen] = React.useState(false)
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const archived = kase.data?.status === "archived"
  return (
    <>
      <Button
        variant="outline"
        size="sm"
        disabled={disabled || archived}
        title={archived ? "Reopen the case to change a dossier" : title}
        onClick={() => setOpen(true)}
      >
        <NotebookPenIcon />
        Add to dossier
      </Button>
      {open ? (
        <AddDialog
          caseId={caseId}
          block={block}
          note={note}
          onClose={() => setOpen(false)}
        />
      ) : null}
    </>
  )
}

function AddDialog({
  caseId,
  block,
  note,
  onClose,
}: {
  caseId: string
  block: NewBlock
  note?: string
  onClose: () => void
}) {
  const id = React.useId()
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const dossiers = useQuery(listDossiersOptions({ path: { case_id: caseId } }))
  /** Until one is chosen, the one written in last. */
  const [chosen, setChosen] = React.useState<string>()
  const [title, setTitle] = React.useState("")
  const [heading, setHeading] = React.useState("")
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState<string | null>(null)
  const all = dossiers.data ?? []
  const into = chosen ?? all[0]?.id ?? NEW
  const what = KIND_LABEL[block.kind].toLowerCase()
  const titled = !["entity", "evidence", "text"].includes(block.kind)

  const add = async () => {
    setBusy(true)
    setError(null)
    const made = withId({
      ...block,
      ...(titled && heading.trim() ? { heading: heading.trim() } : {}),
    } as NewBlock)
    try {
      let dossierId = into
      let name = all.find((d) => d.id === into)?.title ?? title.trim()
      if (into === NEW) {
        const { data } = await createDossier({
          path: { case_id: caseId },
          body: { title: title.trim(), blocks: [made] },
          throwOnError: true,
        })
        dossierId = data.id
        name = data.title
      } else await putAtEnd(into, made)
      toast.success(`Added to “${name}”`, {
        action: {
          label: "Open",
          onClick: () =>
            void navigate({
              to: "/cases/$caseId/dossiers/$dossierId",
              params: { caseId, dossierId },
            }),
        },
      })
      onClose()
    } catch (e) {
      const errors = e instanceof ApiError ? e.problem.errors : undefined
      setError(errors?.length ? errors[0].msg : errorMessage(e))
      setBusy(false)
    }
    void queryClient.invalidateQueries({
      queryKey: listDossiersQueryKey({ path: { case_id: caseId } }),
    })
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-md">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (!busy && (into !== NEW || title.trim())) void add()
          }}
        >
          <DialogHeader>
            <DialogTitle>Add to dossier</DialogTitle>
            <DialogDescription>
              Goes in at the end, as{" "}
              {what === "entity" || what === "evidence" ? "" : "a "}
              {what} that stays up to date.
              {note ? ` ${note}` : null}
            </DialogDescription>
          </DialogHeader>
          {dossiers.isPending ? (
            <Skeleton className="h-14 w-full" />
          ) : (
            <Choice
              label="Dossier"
              value={into}
              options={[
                ...all.map((d) => ({ value: d.id, label: d.title })),
                { value: NEW, label: "A new dossier" },
              ]}
              onChange={setChosen}
            />
          )}
          {into === NEW && !dossiers.isPending ? (
            <Field>
              <FieldLabel htmlFor={`${id}-title`}>Title</FieldLabel>
              <Input
                id={`${id}-title`}
                dir="auto"
                maxLength={300}
                value={title}
                onChange={(e) => setTitle(e.target.value)}
              />
            </Field>
          ) : null}
          {titled ? (
            <Field>
              <FieldLabel htmlFor={`${id}-heading`}>
                Heading above it (optional)
              </FieldLabel>
              <Input
                id={`${id}-heading`}
                dir="auto"
                maxLength={300}
                value={heading}
                onChange={(e) => setHeading(e.target.value)}
              />
            </Field>
          ) : null}
          {error ? (
            <p role="alert" className="text-destructive">
              {error}
            </p>
          ) : null}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              Cancel
            </Button>
            <Button
              type="submit"
              disabled={
                busy || dossiers.isPending || (into === NEW && !title.trim())
              }
            >
              Add
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
