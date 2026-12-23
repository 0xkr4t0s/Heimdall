import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseQueryKey,
  updateCaseMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Textarea } from "@/components/ui/textarea"

/** A first line longer than this is text, not a heading. */
const MAX_QUESTION = 200

/** The brief as the case's question: its first line, and whatever else it says. */
export function splitBrief(brief: string): { question: string; rest: string } {
  const [first, ...others] = brief.trim().split("\n")
  return first.length > MAX_QUESTION
    ? { question: "", rest: brief.trim() }
    : { question: first.trim(), rest: others.join("\n").trim() }
}

// CORE-010, UI-013: what the case has to find out, over everything else on its overview.
export function CaseQuestion({
  caseId,
  description,
  children,
}: {
  caseId: string
  description: string
  /** Under the question: when the case was last looked at. */
  children?: React.ReactNode
}) {
  const queryClient = useQueryClient()
  const id = React.useId()
  const [editing, setEditing] = React.useState(false)
  const [draft, setDraft] = React.useState(description)
  const save = useMutation({
    ...updateCaseMutation(),
    onSuccess: (updated) => {
      queryClient.setQueryData(
        getCaseQueryKey({ path: { case_id: caseId } }),
        updated
      )
      setEditing(false)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const { question, rest } = splitBrief(description)

  if (editing)
    return (
      <form
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate({
            path: { case_id: caseId },
            body: { description: draft },
          })
        }}
      >
        <label htmlFor={id} className="text-lg font-semibold">
          Brief
        </label>
        <Textarea
          id={id}
          rows={4}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          autoFocus
        />
        <p className="text-sm text-muted-foreground">
          The first line is the question on top of the case.
        </p>
        <div className="flex gap-2">
          <Button type="submit" size="sm" disabled={save.isPending}>
            Save brief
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
    )
  return (
    <section aria-labelledby={id} className="flex flex-col gap-1.5">
      <div className="flex items-start justify-between gap-4">
        <h2
          id={id}
          className="max-w-[60ch] min-w-0 text-xl font-semibold break-words"
        >
          {question || (rest ? "The question" : "What is the question?")}
        </h2>
        <Button
          variant="ghost"
          size="sm"
          onClick={() => {
            setDraft(description)
            setEditing(true)
          }}
        >
          {description.trim() ? "Edit brief" : "Write the brief"}
        </Button>
      </div>
      {rest ? (
        <p className="max-w-[68ch] break-words whitespace-pre-wrap">{rest}</p>
      ) : question ? null : (
        <p className="text-muted-foreground">
          No brief yet. Write down what you want to find out.
        </p>
      )}
      {children}
    </section>
  )
}
