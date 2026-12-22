import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  getCodeOptions,
  getCodeQueryKey,
  startCodeSessionMutation,
  stopCodeSessionMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CodeEndOut, CodeOut } from "@/api/gen/types.gen"
import { PageHeader } from "@/components/page-header"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button, buttonVariants } from "@/components/ui/button"
import { FieldError } from "@/components/ui/field"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { FixDraft } from "./fix-draft"
import { FIRST_SIZE } from "./model"
import { CodeStorage } from "./storage"
import { CodeTerminal } from "./terminal"

export type Fix = { jobId: string; runId: string }

/** How often to look: the state comes from Heimdall's memory, not from the helper. */
function lookAgain(code: CodeOut | undefined): number {
  if (!code?.session) return code?.helper === "ready" ? 15_000 : 5_000
  return code.session.phase === "running" ? 5_000 : 1_500
}

/** AI-016, ADR-0062: Claude Code on a copy of Heimdall's source, in a sealed container. */
export function CodePage({
  fix,
  onFixDone,
}: {
  fix: Fix | null
  onFixDone: () => void
}) {
  const queryClient = useQueryClient()
  const code = useQuery({
    ...getCodeOptions(),
    refetchInterval: (query) => lookAgain(query.state.data),
  })
  const changed = (next?: CodeOut) => {
    if (next) queryClient.setQueryData(getCodeQueryKey(), next)
    return queryClient.invalidateQueries({ queryKey: getCodeQueryKey() })
  }
  const start = useMutation({
    ...startCodeSessionMutation(),
    onSuccess: (next) => changed(next),
    onError: () => changed(),
  })
  const stop = useMutation({
    ...stopCodeSessionMutation(),
    onSettled: () => changed(),
  })

  // The terminal stays after the end, so that its last words can be read, until the next session.
  const session = code.data?.session ?? null
  const [shown, setShown] = React.useState<string | null>(null)
  const current =
    session && (session.phase === "starting" ? null : session.since)
  if (session && shown !== current) setShown(current)

  const ready = code.data?.helper === "ready"
  const run = (kept?: string) =>
    start.mutate({ body: { ...FIRST_SIZE, session: kept ?? null } })

  return (
    <>
      <PageHeader
        title="Code"
        description="Claude Code at work on a copy of Heimdall's source, in a sealed container on your computer."
        actions={
          session ? (
            <Button
              variant="outline"
              disabled={stop.isPending}
              onClick={() => stop.mutate({})}
            >
              {session.phase === "stopping" ? "Stop now" : "Stop"}
            </Button>
          ) : ready ? (
            <Button disabled={start.isPending} onClick={() => run()}>
              New session
            </Button>
          ) : null
        }
      />
      <div className="flex w-full max-w-[1360px] flex-col gap-5 px-6 py-7 md:px-10">
        <Alert>
          <AlertTitle>What you type here leaves this computer</AlertTitle>
          <AlertDescription>
            It goes to Anthropic under your own Claude account, with the source
            files Claude Code reads. No case's AI setting applies here, so leave
            out anything from a case. The container has none of your evidence,
            keys or files.
          </AlertDescription>
        </Alert>
        {code.isPending ? (
          <Skeleton className="h-64 w-full" />
        ) : code.isError ? (
          <p className="text-destructive">{errorMessage(code.error)}</p>
        ) : (
          <>
            {start.isError ? (
              <FieldError>{errorMessage(start.error)}</FieldError>
            ) : null}
            {stop.isError ? (
              <FieldError>{errorMessage(stop.error)}</FieldError>
            ) : null}
            {!session ? <HelperMissing helper={code.data.helper} /> : null}
            {code.data.last_end ? <LastEnd end={code.data.last_end} /> : null}
            {fix ? (
              <FixDraft
                key={fix.runId}
                fix={fix}
                running={session?.phase === "running"}
                onDone={onFixDone}
              />
            ) : null}
            {session && session.phase !== "running" ? (
              <p role="status" className="flex items-center gap-2">
                <Spinner />
                {session.phase === "stopping"
                  ? "Stopping. Claude Code is saving the conversation."
                  : `${session.progress ?? "Starting"}. The first time takes several minutes, because the helper builds the container.`}
              </p>
            ) : null}
            {shown ? <CodeTerminal key={shown} ended={!session} /> : null}
            {ready ? (
              <CodeStorage
                busy={Boolean(session) || start.isPending}
                moment={`${session?.id ?? ""} ${code.data.last_end?.at ?? ""}`}
                onResume={run}
              />
            ) : null}
          </>
        )}
      </div>
    </>
  )
}

function Command({ children }: { children: string }) {
  return (
    <pre className="overflow-x-auto rounded-md bg-muted px-3 py-2 font-mono text-sm">
      <code>{children}</code>
    </pre>
  )
}

/** What to do before a session can start; nothing when it can. */
function HelperMissing({ helper }: { helper: CodeOut["helper"] }) {
  if (helper === "ready") return null
  return (
    <section
      aria-label="Local helper"
      className="flex flex-col items-start gap-3 rounded-xl border bg-card px-5 py-4"
    >
      {helper === "not_paired" ? (
        <>
          <p>
            Claude Code runs through the local helper, a small program on your
            computer. Pair it in Settings first.
          </p>
          <Link to="/settings" className={buttonVariants()}>
            Open Settings
          </Link>
        </>
      ) : helper === "not_connected" ? (
        <>
          <p>The local helper isn't running. Start it on your computer:</p>
          <Command>heimdall-helper run</Command>
        </>
      ) : (
        <>
          <p>
            This local helper is too old for Claude Code. Install it again from
            Heimdall's folder and start it:
          </p>
          <Command>cargo install --path tools/helper --locked</Command>
        </>
      )}
    </section>
  )
}

const ENDS: Record<Exclude<CodeEndOut["reason"], "failed">, string> = {
  exited: "Claude Code was closed. Its changes are kept in the session.",
  stopped: "The session was stopped. Its changes are kept.",
  disk_full:
    "The session was stopped because it has more on disk than the helper's settings allow. Free its build files below, or raise the limit in those settings.",
  time_up:
    "The session was stopped because it ran as long as the helper's settings allow. Go on with it below.",
}

function LastEnd({ end }: { end: CodeEndOut }) {
  return end.reason === "failed" ? (
    <p role="status" className="text-destructive">
      The session ended with an error: {end.message}
    </p>
  ) : (
    <p role="status">
      {end.id ? ENDS[end.reason] : "The session was stopped before it began."}
    </p>
  )
}
