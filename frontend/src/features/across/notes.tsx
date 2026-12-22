import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createNoteMutation,
  listNotesQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type { Across, AcrossCase, AcrossNote } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Textarea } from "@/components/ui/textarea"
import { invalidateGraph } from "@/features/entities/invalidate"
import { casesOf } from "./model"
import { CaseLink, Section, useSome } from "./parts"
import { PartChoice } from "./part-choice"

const NOTES_SHOWN = 5

// The operator's notes on it, whichever case they were written in.
export function Notes({ page, at }: { page: Across; at: string | undefined }) {
  return (
    <Section title="Notes" count={page.notes.length}>
      {page.notes.length ? (
        <NoteList notes={page.notes} cases={casesOf(page)} />
      ) : (
        <p className="text-muted-foreground">
          {at ? "No notes by then that still exist." : "No notes on it yet."}
        </p>
      )}
      {at ? null : <NewNote page={page} />}
    </Section>
  )
}

/** Plain text: nothing written or pasted here is ever rendered as HTML. */
export function NoteList({
  notes,
  cases,
}: {
  notes: AcrossNote[]
  cases: Map<string, AcrossCase>
}) {
  const { shown, more } = useSome(notes, NOTES_SHOWN)
  return (
    <>
      <ul className="flex flex-col divide-y">
        {shown.map((n) => (
          <li
            key={n.id}
            className="flex min-w-0 flex-col gap-1 py-2.5 first:pt-0 last:pb-0"
          >
            <p className="break-words whitespace-pre-wrap">{n.body_md}</p>
            <p className="flex flex-wrap gap-x-3 text-sm text-muted-foreground">
              <CaseLink
                kase={
                  cases.get(n.case_id) ?? {
                    id: n.case_id,
                    title: "Another case",
                  }
                }
                entityId={n.entity_id}
              />
              <Time value={n.updated_at} />
              {n.edited_since ? (
                <span>Edited after this date: this is its text now</span>
              ) : null}
            </p>
          </li>
        ))}
      </ul>
      {more}
    </>
  )
}

function NewNote({ page }: { page: Across }) {
  const queryClient = useQueryClient()
  const id = React.useId()
  const [draft, setDraft] = React.useState("")
  const [partId, setPartId] = React.useState(page.entity?.id ?? "")
  const part =
    page.entities.find((e) => e.id === partId) ??
    page.entities.find((e) => e.id === page.entity?.id)
  const create = useMutation({
    ...createNoteMutation(),
    onSuccess: (note) => {
      setDraft("")
      void queryClient.invalidateQueries({
        queryKey: listNotesQueryKey({ path: { case_id: note.case_id } }),
      })
      return invalidateGraph(queryClient)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  if (!part) return null
  return (
    <form
      className="flex flex-col gap-2.5 border-t pt-3"
      onSubmit={(e) => {
        e.preventDefault()
        if (draft.trim())
          create.mutate({
            path: { case_id: part.case.id },
            body: { body_md: draft, entity_id: part.id },
          })
      }}
    >
      <label htmlFor={id} className="font-semibold">
        New note
      </label>
      <Textarea
        id={id}
        rows={3}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
      />
      <PartChoice
        label="Keep it in"
        parts={page.entities}
        value={part.id}
        onChange={setPartId}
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
  )
}
