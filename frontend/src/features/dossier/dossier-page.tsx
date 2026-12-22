import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { DownloadIcon, RefreshCwIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  deleteDossierMutation,
  getCaseOptions,
  getDossierOptions,
  listDossiersQueryKey,
  listExportsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { DossierOut } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { ExportRow } from "@/features/report/report-page"
import { Draft, openDraft, TYPING_MS, type DraftState } from "./draft"
import { Editor } from "./editor"
import { ExportDialog } from "./export-dialog"

const MAX_TITLE = 300

// CORE-017 (Q9b): a dossier being written. It saves itself; every block but text shows what the
// case has now.
export function DossierPage({
  caseId,
  dossierId,
}: {
  caseId: string
  dossierId: string
}) {
  // One left before all of it was saved goes on as it was.
  const [opened] = React.useState(() => openDraft(dossierId))
  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const dossier = useQuery({
    ...getDossierOptions({ path: { dossier_id: dossierId } }),
    enabled: !opened,
    // Read once for each visit; from then on the page has the document.
    staleTime: Infinity,
    gcTime: 0,
  })
  const error = dossier.error ?? kase.error
  if (error)
    return (
      <div className="flex flex-col gap-3">
        <p className="text-destructive">{errorMessage(error)}</p>
        <BackLink caseId={caseId} />
      </div>
    )
  if (!kase.data || !(opened || dossier.data))
    return <Skeleton className="h-64 w-full" />
  if (dossier.data && dossier.data.case_id !== caseId)
    return (
      <div className="flex flex-col gap-3">
        <p className="text-muted-foreground">
          This dossier belongs to another case.
        </p>
        <BackLink caseId={caseId} />
      </div>
    )
  return (
    <Open
      caseId={caseId}
      dossierId={dossierId}
      opened={opened}
      from={dossier.data}
      readOnly={kase.data.status === "archived"}
    />
  )
}

function BackLink({ caseId }: { caseId: string }) {
  return (
    <Link
      to="/cases/$caseId/dossiers"
      params={{ caseId }}
      className="w-fit text-sm text-muted-foreground hover:text-foreground"
    >
      All dossiers
    </Link>
  )
}

function Open({
  caseId,
  dossierId,
  opened,
  from,
  readOnly,
}: {
  caseId: string
  dossierId: string
  opened: Draft | undefined
  from: DossierOut | undefined
  readOnly: boolean
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const [draft] = React.useState(
    () =>
      // Its last save can have ended since, and then it is no longer kept.
      opened ??
      openDraft(dossierId) ??
      new Draft(from!, () => {
        void queryClient.invalidateQueries({
          queryKey: listDossiersQueryKey({ path: { case_id: caseId } }),
        })
      })
  )
  const state = React.useSyncExternalStore(draft.subscribe, draft.get)
  const [dialog, setDialog] = React.useState<"export" | "delete" | null>(null)
  const unsaved = state.status !== "saved"
  React.useEffect(() => {
    if (!unsaved) return
    const warn = (e: BeforeUnloadEvent) => e.preventDefault()
    window.addEventListener("beforeunload", warn)
    return () => window.removeEventListener("beforeunload", warn)
  }, [unsaved])
  const remove = useMutation({
    ...deleteDossierMutation(),
    onSuccess: async () => {
      draft.drop()
      toast.success("Dossier deleted")
      void queryClient.invalidateQueries({
        queryKey: listDossiersQueryKey({ path: { case_id: caseId } }),
      })
      await navigate({ to: "/cases/$caseId/dossiers", params: { caseId } })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const { title } = state.doc

  return (
    <div className="flex max-w-[960px] flex-col gap-5">
      <div className="flex flex-col gap-2">
        <BackLink caseId={caseId} />
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          {readOnly ? (
            <h2
              dir="auto"
              className="min-w-0 flex-1 basis-80 text-xl font-semibold tracking-tight break-words"
            >
              {title}
            </h2>
          ) : (
            <h2 className="min-w-0 flex-1 basis-80">
              <input
                aria-label="Title of the dossier"
                placeholder="Title"
                dir="auto"
                maxLength={MAX_TITLE}
                aria-invalid={!title.trim()}
                className="w-full rounded-sm bg-transparent text-xl font-semibold tracking-tight outline-none placeholder:text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring/50"
                value={title}
                onChange={(e) => {
                  const next = e.target.value
                  draft.change((doc) => ({ ...doc, title: next }), TYPING_MS)
                }}
              />
            </h2>
          )}
          {readOnly ? null : <Saved state={state} />}
          <div className="flex gap-2">
            <Button
              variant="outline"
              size="icon"
              aria-label="Read the case again"
              title="Read the case again"
              onClick={() =>
                void queryClient.invalidateQueries({
                  queryKey: [{ _id: "liveDossier", dossierId }],
                })
              }
            >
              <RefreshCwIcon />
            </Button>
            <Button
              variant="outline"
              size="icon"
              aria-label="Delete dossier"
              title="Delete dossier"
              onClick={() => setDialog("delete")}
            >
              <Trash2Icon />
            </Button>
            {readOnly ? null : (
              <Button onClick={() => setDialog("export")}>
                <DownloadIcon />
                Export
              </Button>
            )}
          </div>
        </div>
      </div>
      {readOnly ? (
        <p className="text-muted-foreground">
          This case is archived. Reopen it to change or export the dossier.
        </p>
      ) : null}
      {state.status === "behind" ? <Behind draft={draft} /> : null}
      <Editor caseId={caseId} draft={draft} state={state} readOnly={readOnly} />
      <Exports caseId={caseId} dossierId={dossierId} />
      <ExportDialog
        caseId={caseId}
        draft={draft}
        open={dialog === "export"}
        onOpenChange={(open) => setDialog(open ? "export" : null)}
      />
      <ConfirmDialog
        open={dialog === "delete"}
        onOpenChange={(open) => setDialog(open ? "delete" : null)}
        title="Delete this dossier?"
        description="What you wrote in it is gone. The case, its evidence and the exports already made stay."
        confirmLabel="Delete dossier"
        pending={remove.isPending}
        onConfirm={() => remove.mutate({ path: { dossier_id: dossierId } })}
      />
    </div>
  )
}

function Saved({ state }: { state: DraftState }) {
  const { status, message, problems } = state
  const text = {
    saved: "Saved",
    changed: "Saving…",
    saving: "Saving…",
    refused: Object.keys(problems).length
      ? "Not saved: a block needs you"
      : `Not saved: ${message}`,
    failed: `Not saved: ${message}`,
    behind: "Not saved",
  }[status]
  const bad = !["saved", "changed", "saving"].includes(status)
  return (
    <p
      role="status"
      className={
        bad ? "text-sm text-destructive" : "text-sm text-muted-foreground"
      }
    >
      {text}
    </p>
  )
}

/** It was saved from another tab or device since this page read it. */
function Behind({ draft }: { draft: Draft }) {
  const [busy, setBusy] = React.useState(false)
  const go = async (keep: "mine" | "theirs") => {
    setBusy(true)
    try {
      await draft.catchUp(keep)
    } catch (e) {
      toast.error(errorMessage(e))
    }
    setBusy(false)
  }
  return (
    <Alert>
      <AlertTitle>This dossier was changed somewhere else</AlertTitle>
      <AlertDescription className="flex flex-col gap-3">
        <p>
          Another tab or device saved it after you opened it here. Only one of
          the two can stay.
        </p>
        <div className="flex flex-wrap gap-2">
          <Button
            variant="outline"
            size="sm"
            disabled={busy}
            onClick={() => void go("theirs")}
          >
            Load the other one
          </Button>
          <Button
            variant="outline"
            size="sm"
            disabled={busy}
            onClick={() => void go("mine")}
          >
            Keep what is here
          </Button>
        </div>
      </AlertDescription>
    </Alert>
  )
}

function Exports({ caseId, dossierId }: { caseId: string; dossierId: string }) {
  const exports = useQuery(listExportsOptions({ path: { case_id: caseId } }))
  const own = exports.data?.filter((e) => e.dossier_id === dossierId) ?? []
  if (own.length === 0) return null
  return (
    <section aria-label="Exports" className="mt-2 flex flex-col gap-3">
      <h2 className="text-lg font-semibold">Exports</h2>
      <ul className="flex flex-col gap-3">
        {own.map((item) => (
          <ExportRow key={item.job_id} caseId={caseId} item={item} />
        ))}
      </ul>
    </section>
  )
}
