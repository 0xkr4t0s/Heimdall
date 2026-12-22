import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  exportDossierMutation,
  listExportsQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { DossierExportIn } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Spinner } from "@/components/ui/spinner"
import { blockProblems, type Draft } from "./draft"

type Files = NonNullable<DossierExportIn["evidence"]>

const FILES: { value: Files; label: string; help: string }[] = [
  {
    value: "shown",
    label: "Only the files the dossier shows",
    help: "Files that its values were read from are named with their hashes.",
  },
  {
    value: "cited",
    label: "Also the files its values were read from",
    help: "So that others can check them. These can hold more than you show.",
  },
]

export function ExportDialog({
  caseId,
  draft,
  open,
  onOpenChange,
}: {
  caseId: string
  draft: Draft
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const queryClient = useQueryClient()
  const name = React.useId()
  const [files, setFiles] = React.useState<Files>("shown")
  const start = useMutation(exportDossierMutation())
  const [saving, setSaving] = React.useState(false)
  const [error, setError] = React.useState<string | null>(null)
  const busy = saving || start.isPending
  const run = async () => {
    setError(null)
    setSaving(true)
    const saved = await draft.flush()
    setSaving(false)
    if (!saved) {
      setError("The last changes couldn't be saved. The page says why.")
      return
    }
    // What was exported is what is saved: a change made since is in the next one.
    const { blocks } = draft.get().doc
    try {
      await start.mutateAsync({
        path: { dossier_id: draft.id },
        body: { evidence: files },
      })
    } catch (e) {
      if (e instanceof ApiError && e.status === 422) {
        const { problems, rest } = blockProblems(e, blocks)
        draft.blame(problems)
        const n = Object.keys(problems).length
        setError(
          n === 0
            ? (rest ?? errorMessage(e))
            : n === 1
              ? "One block can't be exported as it is. It is marked on the page."
              : `${n} blocks can't be exported as they are. They are marked on the page.`
        )
      } else setError(errorMessage(e))
      return
    }
    toast.success("Making the export")
    void queryClient.invalidateQueries({
      queryKey: listExportsQueryKey({ path: { case_id: caseId } }),
    })
    onOpenChange(false)
  }
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        setError(null)
        onOpenChange(next)
      }}
    >
      <DialogContent className="sm:max-w-md">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (!busy) void run()
          }}
        >
          <DialogHeader>
            <DialogTitle>Export dossier</DialogTitle>
            <DialogDescription>
              Makes a report with what each block shows now, and a ZIP with the
              files. It doesn't change any more, whatever the case finds later.
            </DialogDescription>
          </DialogHeader>
          <fieldset className="flex flex-col gap-2">
            <legend className="mb-2 font-medium">Evidence files</legend>
            {FILES.map((o) => (
              <label key={o.value} className="flex cursor-pointer gap-3">
                <input
                  type="radio"
                  name={name}
                  className="mt-0.5 size-4 shrink-0 accent-primary"
                  checked={files === o.value}
                  onChange={() => setFiles(o.value)}
                />
                <span className="flex flex-col">
                  {o.label}
                  <span className="text-sm text-muted-foreground">
                    {o.help}
                  </span>
                </span>
              </label>
            ))}
          </fieldset>
          {error ? (
            <p role="alert" className="text-destructive">
              {error}
            </p>
          ) : null}
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => onOpenChange(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={busy}>
              {busy ? <Spinner /> : null}
              Export
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
