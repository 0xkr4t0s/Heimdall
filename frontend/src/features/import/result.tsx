import * as React from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  listImportsQueryKey,
  undoImportMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { ImportOut, ImportProblem } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Button, buttonVariants } from "@/components/ui/button"
import { invalidateGraph } from "@/features/entities/invalidate"
import { count, didWhat, undidWhat } from "./model"

/** After an import or its undo, whatever shows the case's entities is out of date. */
export function useImported(caseId: string) {
  const queryClient = useQueryClient()
  return () => {
    void queryClient.invalidateQueries({
      queryKey: listImportsQueryKey({ path: { case_id: caseId } }),
    })
    void invalidateGraph(queryClient)
  }
}

/** GRAPH-010: takes an import back, once. */
export function UndoButton({
  done,
  onUndone,
}: {
  done: ImportOut
  onUndone?: (undone: ImportOut) => void
}) {
  const [confirm, setConfirm] = React.useState(false)
  const imported = useImported(done.case_id)
  const undo = useMutation({
    ...undoImportMutation(),
    onSuccess: (undone) => {
      setConfirm(false)
      toast.success(
        undone.undone
          ? `Import undone: ${undidWhat(undone.undone)}`
          : "Import undone"
      )
      onUndone?.(undone)
      imported()
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <>
      <Button variant="outline" size="sm" onClick={() => setConfirm(true)}>
        Undo
      </Button>
      <ConfirmDialog
        open={confirm}
        onOpenChange={setConfirm}
        title="Undo this import?"
        description="Everything it added goes, as if the file had never been loaded. What you added yourself and what other sources say stays. The file stays under Evidence."
        confirmLabel="Undo import"
        pending={undo.isPending}
        onConfirm={() => undo.mutate({ path: { import_id: done.id } })}
      />
    </>
  )
}

export function Problems({
  problems,
  total,
}: {
  problems: ImportProblem[]
  total: number
}) {
  if (!total) return null
  return (
    <details>
      <summary className="cursor-pointer">
        {count(total, "problem")} in the file
      </summary>
      <ul className="flex max-h-60 flex-col gap-1 overflow-auto pt-1.5 text-sm">
        {problems.map((p, i) => (
          <li key={i} className="break-words">
            <span className="text-muted-foreground">
              {p.sheet ? `${p.sheet}, row` : "Line"} {p.line}:
            </span>{" "}
            {p.message}
          </li>
        ))}
        {total > problems.length ? (
          <li className="text-muted-foreground">
            and {count(total - problems.length, "more", "more")}
          </li>
        ) : null}
      </ul>
    </details>
  )
}

/** What an import did, and where to go from there. */
export function Imported({
  done,
  onUndone,
  children,
}: {
  done: ImportOut
  onUndone: (undone: ImportOut) => void
  /** More buttons. */
  children?: React.ReactNode
}) {
  return (
    <section
      aria-label="Imported"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      {done.undone ? (
        <p>
          <span className="font-semibold">Import undone.</span>{" "}
          {undidWhat(done.undone)}.
        </p>
      ) : (
        <>
          <p>
            <span className="font-semibold">
              Imported{" "}
              {count(done.lines, done.kind === "table" ? "row" : "line")}.
            </span>{" "}
            {didWhat(done)}.
          </p>
          {done.suggested ? (
            <p>
              {count(done.suggested, "pair")} may be the same thing. Check them
              in the{" "}
              <Link
                to="/cases/$caseId"
                params={{ caseId: done.case_id }}
                className="underline underline-offset-4"
              >
                overview
              </Link>
              .
            </p>
          ) : null}
          <Problems
            problems={done.problems ?? []}
            total={done.problems_total}
          />
        </>
      )}
      <div className="flex flex-wrap gap-2">
        {done.undone ? null : (
          <>
            <Link
              to="/cases/$caseId/graph"
              params={{ caseId: done.case_id }}
              className={buttonVariants({ size: "sm" })}
            >
              Open the graph
            </Link>
            <UndoButton done={done} onUndone={onUndone} />
          </>
        )}
        {children}
      </div>
    </section>
  )
}
