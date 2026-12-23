import * as React from "react"
import { Link } from "@tanstack/react-router"

import { EvidenceLink } from "@/features/evidence/evidence-link"
import { evidenceUrl } from "@/features/geolocate/model"
import { describeInput } from "@/features/geolocate/agent"
import { count } from "@/features/inbox/model"
import { formatTime, shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import {
  foldedText,
  type Entry,
  type Finding,
  type Look,
  type Lookup,
} from "./model"

// The run as something to read, newest first: what the agent said, what it found, and its lookups
// folded into one line.

const PICTURES_SHOWN = 6

export function Feed({
  entries,
  findingsOnly,
  caseId,
  toolName,
  renderFinding,
}: {
  entries: Entry[]
  findingsOnly: boolean
  caseId: string
  toolName: (tool: string) => string
  renderFinding: (finding: Finding) => React.ReactNode
}) {
  const shown = findingsOnly
    ? entries.filter((e) => e.findings.length)
    : entries
  return (
    <ol aria-label="What it has found" className="flex flex-col">
      {shown.map((e, i) => {
        const { date, time, title } = clock(e.at)
        const newDay = i === 0 || clock(shown[i - 1].at).date !== date
        return (
          <li
            key={e.id}
            className="grid grid-cols-[4.5rem_minmax(0,1fr)] gap-x-3 border-t py-3.5 max-md:grid-cols-1 max-md:gap-y-1"
          >
            <time
              dateTime={e.at}
              title={title}
              className="pt-0.5 text-xs text-muted-foreground tabular-nums"
            >
              {time}
              {newDay ? (
                <span className="block max-md:ml-2 max-md:inline">{date}</span>
              ) : null}
            </time>
            <div className="flex min-w-0 flex-col gap-2.5">
              <Said entry={e} />
              {e.findings.map((f) => (
                <React.Fragment key={f.id}>{renderFinding(f)}</React.Fragment>
              ))}
              {!findingsOnly && (e.lookups.length || e.looks.length) ? (
                <Folded entry={e} caseId={caseId} toolName={toolName} />
              ) : null}
            </div>
          </li>
        )
      })}
    </ol>
  )
}

/** "22:10" and its day, in the time zone that Settings chose. */
function clock(iso: string): { date: string; time: string; title: string } {
  const { text, title } = formatTime(iso)
  const at = text.lastIndexOf(", ")
  return {
    date: text.slice(0, at).replace(/ \d{4}$/, ""),
    time: text.slice(at + 2).replace(/^(\d+:\d+):\d+/, "$1"),
    title,
  }
}

function Said({ entry: e }: { entry: Entry }) {
  if (!e.text) return null
  if (e.who === "agent")
    return <p className="break-words whitespace-pre-line">{e.text}</p>
  return (
    <div
      className={cn(
        "text-sm",
        e.failed ? "text-destructive" : "text-text-secondary"
      )}
    >
      <p>
        {e.text}
        {e.detail ? ":" : ""}
      </p>
      {e.detail ? (
        <p className="break-words whitespace-pre-line text-foreground">
          {e.detail}
        </p>
      ) : null}
    </div>
  )
}

function Folded({
  entry,
  caseId,
  toolName,
}: {
  entry: Entry
  caseId: string
  toolName: (tool: string) => string
}) {
  return (
    <details>
      <summary className="w-fit cursor-pointer text-sm underline underline-offset-4 outline-none focus-visible:ring-2 focus-visible:ring-ring">
        {foldedText(entry, toolName)}
      </summary>
      <ul className="mt-2.5 flex flex-col gap-2.5 border-l pl-3.5">
        {entry.lookups.map((l) => (
          <LookupRow
            key={l.id}
            lookup={l}
            caseId={caseId}
            toolName={toolName}
          />
        ))}
        {entry.looks.map((l, i) => (
          <LookRow key={i} look={l} />
        ))}
      </ul>
    </details>
  )
}

function LookRow({ look }: { look: Look }) {
  return (
    <li className="text-sm">
      <span className="font-medium">{look.text}</span>
      {look.detail ? (
        <span className="break-words text-text-secondary">: {look.detail}</span>
      ) : null}
    </li>
  )
}

function LookupRow({
  lookup: l,
  caseId,
  toolName,
}: {
  lookup: Lookup
  caseId: string
  toolName: (tool: string) => string
}) {
  const pictures = l.evidence.filter((e) => e.mime.startsWith("image/"))
  const files = l.evidence.filter((e) => !e.mime.startsWith("image/"))
  const more =
    Math.max(0, pictures.length - PICTURES_SHOWN) +
    Math.max(0, files.length - PICTURES_SHOWN)
  return (
    <li className="flex flex-col gap-0.5 text-sm">
      <span className="flex flex-wrap items-baseline gap-x-2.5">
        <span className="font-medium">{toolName(l.tool)}</span>
        {l.jobId ? (
          <Link
            to="/cases/$caseId/jobs/$jobId"
            params={{ caseId, jobId: l.jobId }}
            className="text-accent-foreground hover:underline"
          >
            Open the job
          </Link>
        ) : null}
      </span>
      <span className="break-words text-text-secondary">
        {describeInput(l.input).join(" · ")}
      </span>
      <span
        className={cn(
          "break-words whitespace-pre-line",
          l.state === "failed" && "text-destructive"
        )}
      >
        {l.state === "running" ? "Running" : l.outcome}
      </span>
      {l.withheld ? (
        <span className="text-text-secondary">
          Kept {count(l.withheld, "text")} from the agent that tried to instruct
          it
        </span>
      ) : null}
      {l.evidence.length ? (
        <span className="flex flex-wrap items-center gap-1.5 pt-1">
          {pictures.slice(0, PICTURES_SHOWN).map((e) => (
            <EvidenceLink
              key={e.sha256}
              caseId={caseId}
              sha256={e.sha256}
              title={`Evidence ${e.sha256}`}
              className="rounded-sm font-mono text-xs text-accent-foreground hover:underline"
            >
              <img
                src={evidenceUrl(e.sha256, caseId)}
                alt={e.name ?? `Evidence ${e.sha256.slice(0, 8)}`}
                loading="lazy"
                className="size-14 rounded-md border bg-media object-cover"
              />
            </EvidenceLink>
          ))}
          {files.slice(0, PICTURES_SHOWN).map((e) => (
            <EvidenceLink
              key={e.sha256}
              caseId={caseId}
              sha256={e.sha256}
              title={`Evidence ${e.sha256}`}
              className="rounded-sm font-mono text-xs text-accent-foreground hover:underline"
            >
              {e.name ?? shortHash(e.sha256)}
            </EvidenceLink>
          ))}
          {more ? (
            <span className="text-muted-foreground">and {more} more</span>
          ) : null}
        </span>
      ) : null}
    </li>
  )
}
