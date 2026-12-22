import * as React from "react"
import { keepPreviousData, useMutation, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import { cleanUpCodeMutation } from "@/api/gen/@tanstack/react-query.gen"
import { checkCodeStorage } from "@/api/gen/sdk.gen"
import type { CodeCleanUpIn, KeptCodeSession } from "@/api/gen/types.gen"
import { ConfirmDialog } from "@/components/confirm-dialog"
import { Time } from "@/components/time"
import { Button, buttonVariants } from "@/components/ui/button"
import { FieldError } from "@/components/ui/field"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { formatBytes } from "@/lib/format"

const WARNINGS: Record<
  CodeCleanUpIn["what"],
  { title: string; description: string; label: string }
> = {
  build_files: {
    title: "Free this session's build files?",
    description:
      "The source and Claude's changes stay. The next build in this session starts from nothing, which takes a while.",
    label: "Free build files",
  },
  session: {
    title: "Delete this session?",
    description:
      "Its copy of the source goes, with every change that isn't anywhere else. This can't be undone.",
    label: "Delete session",
  },
  sign_in: {
    title: "Remove Claude's sign-in from this computer?",
    description:
      "Claude Code asks you to sign in again next time. Its settings and the conversations of every session go too; the sessions' changes stay.",
    label: "Remove sign-in",
  },
  old_images: {
    title: "Delete old containers' images?",
    description:
      "They are left over from earlier versions of the helper, and nothing uses them.",
    label: "Delete old images",
  },
}

/** The sessions on disk: going on with one, and getting the space back. */
export function CodeStorage({
  busy,
  moment,
  onResume,
}: {
  busy: boolean
  /** Another one after a session began or ended, which changes what is on disk. */
  moment: string
  onResume: (session: string) => void
}) {
  const [asked, setAsked] = React.useState<CodeCleanUpIn | null>(null)
  // The helper measures, which takes Docker a while, so only when something may have changed.
  const storage = useQuery({
    queryKey: ["code-storage", moment],
    queryFn: async () => (await checkCodeStorage({ throwOnError: true })).data,
    staleTime: Infinity,
    placeholderData: keepPreviousData,
    retry: false,
  })
  const cleanUp = useMutation({
    ...cleanUpCodeMutation(),
    onSettled: () => {
      setAsked(null)
      return storage.refetch()
    },
  })
  const report = storage.data

  return (
    <section
      aria-labelledby="code-storage"
      className="flex flex-col gap-3 rounded-xl border bg-card px-5 py-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="code-storage" className="text-lg font-semibold">
          Sessions on this computer
        </h2>
        <Button
          size="sm"
          variant="ghost"
          disabled={storage.isFetching}
          onClick={() => void storage.refetch()}
        >
          {storage.isFetching ? <Spinner /> : null}
          Measure again
        </Button>
      </div>
      {storage.isPending ? (
        <Skeleton className="h-16 w-full" />
      ) : storage.isError || !report ? (
        <FieldError>{errorMessage(storage.error)}</FieldError>
      ) : (
        <>
          {report.sessions.length ? (
            <ul className="flex flex-col divide-y">
              {report.sessions.map((session) => (
                <SessionRow
                  key={session.id}
                  session={session}
                  busy={busy || cleanUp.isPending}
                  onResume={() => onResume(session.id)}
                  onAsk={setAsked}
                />
              ))}
            </ul>
          ) : (
            <p className="text-muted-foreground">
              No sessions yet. Each one gets a fresh copy of {report.repository}
              .
            </p>
          )}
          <p className="text-sm text-muted-foreground">
            A session is stopped at {formatBytes(report.session_limit_bytes)}.
            The container's image takes {formatBytes(report.image_bytes)}.
          </p>
          <div className="flex flex-wrap gap-2">
            {report.old_image_bytes ? (
              <Button
                size="sm"
                variant="outline"
                disabled={cleanUp.isPending}
                onClick={() => setAsked({ what: "old_images" })}
              >
                Delete old images ({formatBytes(report.old_image_bytes)})
              </Button>
            ) : null}
            {report.sign_in_bytes === null ? null : (
              <Button
                size="sm"
                variant="outline"
                disabled={busy || cleanUp.isPending}
                onClick={() => setAsked({ what: "sign_in" })}
              >
                Remove Claude's sign-in
              </Button>
            )}
          </div>
        </>
      )}
      {cleanUp.isPending ? (
        <p role="status" className="flex items-center gap-2">
          <Spinner /> Deleting.
        </p>
      ) : null}
      {cleanUp.isError ? (
        <FieldError>{errorMessage(cleanUp.error)}</FieldError>
      ) : null}
      {asked ? (
        <ConfirmDialog
          open
          onOpenChange={(open) => {
            if (!open) setAsked(null)
          }}
          title={WARNINGS[asked.what].title}
          description={WARNINGS[asked.what].description}
          confirmLabel={WARNINGS[asked.what].label}
          pending={cleanUp.isPending}
          onConfirm={() => cleanUp.mutate({ body: asked })}
        />
      ) : null}
    </section>
  )
}

function SessionRow({
  session,
  busy,
  onResume,
  onAsk,
}: {
  session: KeptCodeSession
  busy: boolean
  onResume: () => void
  onAsk: (what: CodeCleanUpIn) => void
}) {
  return (
    <li
      aria-label={`Session ${session.id}`}
      className="flex flex-wrap items-center gap-3 py-2.5"
    >
      <div className="flex min-w-0 flex-1 basis-60 flex-col">
        <span className="font-medium">
          Started <Time value={session.created_at} />
        </span>
        <span className="text-sm text-muted-foreground">
          <span className="font-mono text-xs">{session.id}</span> ·{" "}
          {formatBytes(session.bytes)}
          {session.running ? " · at work now" : null}
        </span>
      </div>
      <div className="flex flex-wrap gap-2">
        <Link
          to="/code/$sessionId"
          params={{ sessionId: session.id }}
          className={buttonVariants({ size: "sm", variant: "outline" })}
        >
          Review changes
        </Link>
        <Button size="sm" variant="outline" disabled={busy} onClick={onResume}>
          Go on
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy}
          onClick={() => onAsk({ what: "build_files", session: session.id })}
        >
          Free build files
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy}
          onClick={() => onAsk({ what: "session", session: session.id })}
        >
          Delete
        </Button>
      </div>
    </li>
  )
}
