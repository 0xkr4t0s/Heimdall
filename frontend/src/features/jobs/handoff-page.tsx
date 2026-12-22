import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getJobOptions,
  resumeRunMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import { startHandoff } from "@/api/gen/sdk.gen"
import { PageHeader } from "@/components/page-header"
import { StatusBadge, type Status } from "@/components/status-badge"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { readUntilResumed } from "@/features/inbox/resumed"
import { useJobEvents } from "./use-job-events"

type Connection = "connecting" | "connected" | "disconnected" | "error"

/** Live view of a browser run waiting for the operator (UI-003, ADR-0013). */
export function HandoffPage({
  caseId,
  jobId,
  runId,
}: {
  caseId: string
  jobId: string
  runId: string
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const job = useQuery(getJobOptions({ path: { job_id: jobId } }))
  const live = useJobEvents(jobId, caseId)
  const run = job.data?.runs.find((r) => r.id === runId)
  const status = (live.runs[runId]?.status ?? run?.status) as Status | undefined
  const reason = live.runs[runId]?.needsHuman
  const resume = useMutation({
    ...resumeRunMutation(),
    onSuccess: () => {
      toast.success("Resuming the job")
      void readUntilResumed(queryClient, runId)
      void navigate({ to: "/cases/$caseId/jobs", params: { caseId } })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  const back = (
    <Link
      to="/cases/$caseId/jobs"
      params={{ caseId }}
      className={buttonVariants({ variant: "outline" })}
    >
      Back to jobs
    </Link>
  )

  return (
    <>
      <PageHeader
        title="Solve the challenge"
        description={
          reason ??
          "The browser is waiting for you. Solve the challenge in the live view, then resume the job."
        }
        actions={
          <>
            {back}
            <Button
              variant="warning"
              disabled={status !== "needs_human" || resume.isPending}
              onClick={() => resume.mutate({ path: { run_id: runId } })}
            >
              Resume job
            </Button>
          </>
        }
      />
      <div className="flex w-full max-w-[1360px] flex-col gap-4 px-6 py-7 md:px-10">
        {job.isPending ? (
          <Skeleton className="aspect-video w-full" />
        ) : job.isError || !run ? (
          <p className="text-destructive">
            {job.isError ? errorMessage(job.error) : "This run doesn't exist."}
          </p>
        ) : status !== "needs_human" ? (
          <Alert>
            <AlertTitle className="flex items-center gap-2">
              This run isn't waiting for you
              {status ? <StatusBadge status={status} /> : null}
            </AlertTitle>
            <AlertDescription>
              Nothing to solve here any more. The job carries on by itself.
            </AlertDescription>
          </Alert>
        ) : (
          <LiveBrowser runId={runId} adapter={run.adapter} />
        )}
      </div>
    </>
  )
}

function LiveBrowser({ runId, adapter }: { runId: string; adapter: string }) {
  const sourceTitle = useSourceTitle()
  const screen = React.useRef<HTMLDivElement>(null)
  const [attempt, setAttempt] = React.useState(0)
  const [connection, setConnection] = React.useState<Connection>("connecting")
  const [problem, setProblem] = React.useState<string | null>(null)
  const [profile, setProfile] = React.useState<string | null>(null)

  React.useEffect(() => {
    let cancelled = false
    let rfb: { disconnect(): void } | null = null
    async function connect() {
      try {
        // A fresh one-time link per attempt: tokens work once and expire after a minute.
        const { data } = await startHandoff({
          path: { run_id: runId },
          throwOnError: true,
        })
        const { default: RFB } = await import("@novnc/novnc")
        if (cancelled || !screen.current) return
        const url = new URL(data.ws_path, window.location.href)
        url.protocol = url.protocol === "https:" ? "wss:" : "ws:"
        const client = new RFB(screen.current, url.toString(), {
          wsProtocols: ["binary"],
        })
        client.scaleViewport = true
        client.background = "transparent"
        client.addEventListener("connect", () => setConnection("connected"))
        client.addEventListener("disconnect", () =>
          setConnection("disconnected")
        )
        rfb = client
        setProfile(data.profile)
      } catch (e) {
        if (cancelled) return
        setProblem(errorMessage(e))
        setConnection("error")
      }
    }
    void connect()
    return () => {
      cancelled = true
      rfb?.disconnect()
    }
  }, [runId, attempt])

  const reconnect = () => {
    setProblem(null)
    setConnection("connecting")
    setAttempt((n) => n + 1)
  }

  return (
    <section className="flex flex-col gap-3" aria-label="Live browser">
      <div className="flex flex-wrap items-center gap-3 text-sm text-text-secondary">
        <span role="status">
          {connection === "connecting" && "Connecting to the browser…"}
          {connection === "connected" &&
            "Connected. Click into the view to use the browser."}
          {connection === "disconnected" && "Disconnected from the browser."}
          {connection === "error" && `Can't open the live view: ${problem}`}
        </span>
        <span className="ml-auto">
          {sourceTitle(adapter)}
          {profile ? (
            <>
              {" "}
              · profile <span className="font-mono text-xs">{profile}</span>
            </>
          ) : null}
        </span>
        {connection === "disconnected" || connection === "error" ? (
          <Button size="sm" variant="outline" onClick={reconnect}>
            Reconnect
          </Button>
        ) : null}
      </div>
      <div
        ref={screen}
        data-testid="live-browser"
        className="aspect-video w-full overflow-hidden rounded-xl border bg-canvas"
      />
    </section>
  )
}
