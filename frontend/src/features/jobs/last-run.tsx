import { Link } from "@tanstack/react-router"

import type { FoundOut, LastJob, LastRunOut } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Spinner } from "@/components/ui/spinner"
import { cn } from "@/lib/utils"

// UI-011: how a tool's last run on something ended, in words, wherever the tool is offered.

const n = (count: number, one: string, many = `${one}s`) =>
  `${count.toLocaleString("en")} ${count === 1 ? one : many}`

const CREDENTIALS: Record<string, string> = {
  none: "None found",
  remote: "Kept elsewhere, not checked",
  unreadable: "Couldn't be read",
  invalid: "Checks failed",
  valid: "Intact, signer not on the trust list",
  trusted: "Intact, signer on the trust list",
}

/** What the results of one kind come to. Any other kind is counted as results. */
const WORDS: Record<string, (found: FoundOut) => string> = {
  ContentCredentials: ({ says }) => CREDENTIALS[says[0]] ?? "None found",
  ExtractionResult: ({ found }) =>
    found ? n(found, "entity", "entities") : "Nothing found",
  FactCheckHit: ({ found }) => n(found, "fact check"),
  ForensicCheck: ({ found }) =>
    found ? `Areas marked in ${n(found, "check")}` : "Nothing marked",
  Keyframe: ({ found }) => n(found, "frame"),
  MediaMetadata: ({ says }) => {
    const text = says.join(", ")
    return text ? text[0].toUpperCase() + text.slice(1) : "Nothing useful"
  },
  OcrText: ({ found }) => (found ? "Text found" : "No text found"),
  RevImgHit: ({ found }) => n(found, "match", "matches"),
  Transcript: ({ found, says }) =>
    says.includes("needs_model")
      ? "Speech found, needs its language's model"
      : found
        ? "Speech found"
        : "No speech found",
}

/** What a run that ended well found. */
export function foundText(results: FoundOut[]): string {
  const known = results.filter((r) => r.kind in WORDS)
  if (known.length) return known.map((r) => WORDS[r.kind](r)).join(", ")
  const found = results.reduce((sum, r) => sum + r.found, 0)
  return found ? n(found, "result") : "Nothing found"
}

type Ended = {
  text: string
  tone?: "needs_you" | "failed" | "live"
}

export function runText(run: LastRunOut): Ended {
  switch (run.status) {
    case "queued":
      return { text: "Waiting to start", tone: "live" }
    case "running":
      return { text: "Running", tone: "live" }
    case "needs_human":
      return { text: "Needs you", tone: "needs_you" }
    case "failed":
      return { text: "Failed", tone: "failed" }
    case "cancelled":
      return { text: "Cancelled" }
    case "succeeded":
      return { text: foundText(run.results) }
  }
}

export function recipeText(job: LastJob): Ended {
  if (job.waiting) return { text: "Needs you", tone: "needs_you" }
  switch (job.status) {
    case "queued":
      return { text: "Waiting to start", tone: "live" }
    case "running":
      return { text: "Running", tone: "live" }
    case "succeeded":
      return { text: "Finished" }
    case "partial":
      return { text: "Finished, a part failed", tone: "failed" }
    case "failed":
      return { text: "Failed", tone: "failed" }
    case "cancelled":
      return { text: "Cancelled" }
  }
}

/** How long to wait before a run is asked about again; false once it has ended. */
export function askAgain(statuses: (string | undefined)[]): number | false {
  if (statuses.some((s) => s === "queued" || s === "running")) return 2000
  return statuses.includes("needs_human") ? 10_000 : false
}

/** How it ended, as a link to its job. */
export function Outcome({
  caseId,
  jobId,
  of,
  ended: { text, tone },
  className,
}: {
  caseId: string
  jobId: string
  /** The tool, for whoever hears the link without seeing its row. */
  of: string
  ended: Ended
  className?: string
}) {
  return (
    <Link
      to="/cases/$caseId/jobs/$jobId"
      params={{ caseId, jobId }}
      aria-label={`${text}: last run of ${of}`}
      className={cn(
        "inline-flex items-center gap-1.5 text-sm underline-offset-4 hover:underline",
        tone === "failed" ? "text-destructive" : "text-text-secondary",
        className
      )}
    >
      {tone === "needs_you" ? (
        <StateMark state="needs_you" />
      ) : (
        <>
          {tone === "live" ? <Spinner className="size-3.5" /> : null}
          {text}
        </>
      )}
    </Link>
  )
}

/** "Last run 3 Oct 2026, 08:39: 4 results", under a tool's name in a list. */
export function LastRunLine({
  caseId,
  of,
  jobId,
  at,
  ended,
}: {
  caseId: string
  of: string
  jobId: string
  at: string
  ended: Ended
}) {
  return (
    <span className="flex flex-wrap items-baseline gap-x-1.5 text-xs text-muted-foreground">
      <span>
        Last run <Time value={at} />
      </span>
      <Outcome
        caseId={caseId}
        jobId={jobId}
        of={of}
        ended={ended}
        className="text-xs"
      />
    </span>
  )
}
