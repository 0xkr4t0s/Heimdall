import * as React from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getJobOptions,
  insertCodePromptMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { Skeleton } from "@/components/ui/skeleton"
import { Textarea } from "@/components/ui/textarea"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import type { Fix } from "./code-page"
import { fixPrompt } from "./model"

/** "Fix this tool": a prompt about a failed run, read and changed by the operator before it goes anywhere. */
export function FixDraft({
  fix,
  running,
  onDone,
}: {
  fix: Fix
  running: boolean
  onDone: () => void
}) {
  const sourceTitle = useSourceTitle()
  const job = useQuery(getJobOptions({ path: { job_id: fix.jobId } }))
  const run = job.data?.runs.find((r) => r.id === fix.runId)
  // Null until the operator changes it.
  const [edited, setEdited] = React.useState<string | null>(null)
  const text = edited ?? (run ? fixPrompt(run, sourceTitle(run.adapter)) : "")
  const insert = useMutation({
    ...insertCodePromptMutation(),
    onSuccess: () => {
      toast.success(
        "The prompt is in the terminal. Press Enter there to send it."
      )
      onDone()
    },
  })

  return (
    <section
      aria-label="Fix this tool"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <h2 className="text-lg font-semibold">Fix this tool</h2>
      {job.isPending ? (
        <Skeleton className="h-32 w-full" />
      ) : !run ? (
        <p className="text-destructive">
          {job.isError ? errorMessage(job.error) : "This run doesn't exist."}
        </p>
      ) : (
        <Field data-invalid={insert.isError || undefined}>
          <FieldLabel htmlFor="fix-prompt">Prompt for Claude Code</FieldLabel>
          <Textarea
            id="fix-prompt"
            rows={12}
            maxLength={20_000}
            className="font-mono text-sm"
            value={text}
            onChange={(e) => setEdited(e.target.value)}
          />
          <p className="text-sm text-muted-foreground">
            Read it first, because an error can quote a name or an address from
            the case. Take out what shouldn't leave this computer. It goes to
            where the cursor is in the terminal, so sign in there first.
          </p>
          {insert.isError ? (
            <FieldError>{errorMessage(insert.error)}</FieldError>
          ) : null}
        </Field>
      )}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          disabled={!running || !run || !text.trim() || insert.isPending}
          onClick={() => insert.mutate({ body: { text } })}
        >
          Put in the terminal
        </Button>
        <Button variant="ghost" onClick={onDone}>
          Discard
        </Button>
        {running ? null : (
          <span className="text-sm text-muted-foreground">
            Start a session first.
          </span>
        )}
      </div>
    </section>
  )
}
