import * as React from "react"
import { useMutation } from "@tanstack/react-query"
import { SparklesIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import { cancelJob, createJob, getJob, jobResults } from "@/api/gen/sdk.gen"
import type {
  CaseOut,
  JobOut,
  TableMapping,
  TableOut,
} from "@/api/gen/types.gen"
import { AiMark } from "@/components/state-mark"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { TERMINAL_JOB } from "@/features/jobs/job-events"
import { useHostedName } from "@/hooks/use-hosted-name"
import { aiInput, type ColumnProposal } from "./model"

const POLL_MS = 1_000

const wait = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    const timer = setTimeout(resolve, ms)
    signal.addEventListener("abort", () => {
      clearTimeout(timer)
      reject(signal.reason as Error)
    })
  })

/** Runs `ai_columns` on what the form shows, and waits for its proposal. */
async function propose(
  caseId: string,
  input: ReturnType<typeof aiInput>,
  signal: AbortSignal
): Promise<ColumnProposal> {
  const { data } = await createJob({
    path: { case_id: caseId },
    body: { adapters: ["ai_columns"], input },
    throwOnError: true,
  })
  const path = { job_id: data.job_id }
  const look = async () =>
    (await getJob({ path, signal, throwOnError: true })).data
  let job: JobOut
  try {
    job = await look()
    while (!TERMINAL_JOB.has(job.status)) {
      await wait(POLL_MS, signal)
      job = await look()
    }
  } catch (error) {
    // Nobody waits for it any more, so it shouldn't cost anything either.
    // Should that fail, it ends by itself.
    if (signal.aborted) void cancelJob({ path }).catch(() => undefined)
    throw error
  }
  if (job.status !== "succeeded")
    throw new Error(
      job.runs.find((r) => r.error_message)?.error_message ??
        "The model gave no answer."
    )
  const { data: results } = await jobResults({
    path,
    query: { kind: "ColumnProposal" },
    signal,
    throwOnError: true,
  })
  if (!results[0]) throw new Error("The model gave no answer.")
  return results[0].payload as unknown as ColumnProposal
}

/** AI-002: a model says what the columns mean. It only fills in the form. */
export function AskAi({
  kase,
  table,
  mapping,
  disabled,
  onUse,
}: {
  kase: CaseOut
  table: TableOut
  /** The form as it is now. */
  mapping: TableMapping
  disabled: boolean
  onUse: (proposed: TableMapping) => void
}) {
  const hosted = useHostedName()
  const [about, setAbout] = React.useState("")
  const [used, setUsed] = React.useState(false)
  const running = React.useRef<AbortController>(null)
  const latest = React.useRef(mapping)
  React.useEffect(() => {
    latest.current = mapping
  })
  React.useEffect(() => () => running.current?.abort(), [])
  const take = (proposed: TableMapping) => {
    setUsed(true)
    onUse(proposed)
  }
  const ask = useMutation({
    mutationFn: () => {
      running.current = new AbortController()
      return propose(
        kase.id,
        aiInput(table, about.trim()),
        running.current.signal
      )
    },
    onMutate: () => {
      setUsed(false)
      return { before: mapping }
    },
    // What the operator did meanwhile isn't overwritten.
    onSuccess: (answer, _, { before }) => {
      if (answer.mapping && latest.current === before) take(answer.mapping)
    },
  })
  const off = kase.llm_policy !== "hosted" && kase.llm_policy !== "local_only"
  const who = kase.llm_policy === "local_only" ? "the local model" : hosted
  const answer = ask.data
  if (off)
    return (
      <p className="text-sm text-muted-foreground">
        AI is off for this case, so the columns are read by rules only.
      </p>
    )
  return (
    <section
      aria-label="Let AI fill in the form"
      className="flex flex-col gap-2.5 rounded-xl border bg-card px-4 py-3.5"
    >
      <form
        className="flex flex-wrap items-center gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          ask.mutate()
        }}
      >
        <Input
          aria-label="What you know about the file"
          placeholder="What you know about the file (optional)"
          maxLength={1000}
          value={about}
          onChange={(e) => setAbout(e.target.value)}
          className="min-w-0 flex-1 basis-56"
        />
        {ask.isPending ? (
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              running.current?.abort()
              ask.reset()
            }}
          >
            <Spinner />
            Stop
          </Button>
        ) : (
          <Button type="submit" variant="outline" disabled={disabled}>
            <SparklesIcon />
            Fill in with AI
          </Button>
        )}
      </form>
      <p className="text-sm text-muted-foreground">
        Sends the column names, a few examples and the first rows to {who}. It
        only fills in the form. Nothing is loaded until you import.
      </p>
      {ask.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {errorMessage(ask.error)}
        </p>
      ) : null}
      {answer ? (
        <div className="flex flex-col gap-2 border-t pt-2.5 text-sm">
          <AiMark model={answer.model} prompt={answer.prompt} />
          {answer.rows_about ? <p>{answer.rows_about}</p> : null}
          {answer.mapping === null ? (
            <p>
              It couldn't tell what the columns mean. The form is unchanged.
            </p>
          ) : used ? null : (
            <p className="flex flex-wrap items-center gap-2">
              You changed the form while it was working.
              <Button
                variant="outline"
                size="sm"
                onClick={() => answer.mapping && take(answer.mapping)}
              >
                Use its answer instead
              </Button>
            </p>
          )}
          <Lines title="Check these" lines={answer.unsure} />
          <Lines title="Left out of its answer" lines={answer.dropped} />
        </div>
      ) : null}
    </section>
  )
}

function Lines({ title, lines }: { title: string; lines: string[] }) {
  if (!lines.length) return null
  return (
    <div>
      <p className="font-medium">{title}</p>
      <ul className="list-disc pl-5 text-text-secondary">
        {lines.map((line, i) => (
          <li key={i}>{line}</li>
        ))}
      </ul>
    </div>
  )
}
