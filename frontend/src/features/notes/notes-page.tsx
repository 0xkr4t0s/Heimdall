import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createNoteMutation,
  deleteNoteMutation,
  listNotesOptions,
  listNotesQueryKey,
  updateNoteMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { NoteOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Textarea } from "@/components/ui/textarea"
import { ExtractButton } from "@/features/proposals/extract-button"

// CORE-010. Notes are shown as plain text: nothing written or pasted here is ever rendered as HTML.
export function NotesPage({ caseId }: { caseId: string }) {
  const queryClient = useQueryClient()
  const notes = useQuery(listNotesOptions({ path: { case_id: caseId } }))
  const [draft, setDraft] = React.useState("")
  const refresh = () =>
    queryClient.invalidateQueries({
      queryKey: listNotesQueryKey({ path: { case_id: caseId } }),
    })
  const create = useMutation({
    ...createNoteMutation(),
    onSuccess: () => {
      setDraft("")
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  return (
    <div className="flex max-w-[900px] flex-col gap-5">
      <form
        className="flex flex-col gap-2.5 rounded-xl border bg-card p-5"
        onSubmit={(e) => {
          e.preventDefault()
          if (draft.trim())
            create.mutate({
              path: { case_id: caseId },
              body: { body_md: draft },
            })
        }}
      >
        <label htmlFor="new-note" className="font-semibold">
          New note
        </label>
        <Textarea
          id="new-note"
          rows={4}
          placeholder="Markdown is fine."
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <Button
          type="submit"
          size="sm"
          className="self-start"
          disabled={!draft.trim() || create.isPending}
        >
          Add note
        </Button>
      </form>
      {notes.isPending ? (
        <Skeleton className="h-24" />
      ) : notes.data?.items.length ? (
        notes.data.items.map((note) => (
          <NoteCard
            key={note.id}
            caseId={caseId}
            note={note}
            refresh={refresh}
          />
        ))
      ) : (
        <p className="text-muted-foreground">
          No notes yet. Write Markdown notes about the case or any entity.
        </p>
      )}
    </div>
  )
}

function NoteCard({
  caseId,
  note,
  refresh,
}: {
  caseId: string
  note: NoteOut
  refresh: () => Promise<unknown>
}) {
  const [editing, setEditing] = React.useState(false)
  const [draft, setDraft] = React.useState(note.body_md)
  const [confirm, setConfirm] = React.useState(false)
  const update = useMutation({
    ...updateNoteMutation(),
    onSuccess: () => {
      setEditing(false)
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const remove = useMutation({
    ...deleteNoteMutation(),
    onSuccess: () => {
      setConfirm(false)
      void refresh()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <article className="flex flex-col gap-3 rounded-xl border bg-card p-5">
      <div className="flex items-center justify-between gap-3 text-[13px] text-muted-foreground">
        <span>
          Edited <Time value={note.updated_at} />
        </span>
        {editing ? null : (
          <div className="flex gap-1">
            <ExtractButton caseId={caseId} noteId={note.id} variant="ghost" />
            <Button variant="ghost" size="sm" onClick={() => setEditing(true)}>
              Edit
            </Button>
            <Button variant="ghost" size="sm" onClick={() => setConfirm(true)}>
              Delete
            </Button>
          </div>
        )}
      </div>
      {editing ? (
        <form
          className="flex flex-col gap-2.5"
          onSubmit={(e) => {
            e.preventDefault()
            update.mutate({
              path: { note_id: note.id },
              body: { body_md: draft },
            })
          }}
        >
          <Textarea
            aria-label="Note"
            rows={5}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
          />
          <div className="flex gap-2">
            <Button
              type="submit"
              size="sm"
              disabled={!draft.trim() || update.isPending}
            >
              Save note
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setEditing(false)}
            >
              Cancel
            </Button>
          </div>
        </form>
      ) : (
        <p className="whitespace-pre-wrap">{note.body_md}</p>
      )}
      <ConfirmDialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Delete this note?"
        description="The note is removed. The deletion is recorded in the audit log."
        confirmLabel="Delete note"
        pending={remove.isPending}
        onConfirm={() => remove.mutate({ path: { note_id: note.id } })}
      />
    </article>
  )
}
