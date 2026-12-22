import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  getCaseQueryKey,
  listEvidenceOptions,
  listJobsOptions,
  listNotesOptions,
  listProposalsOptions,
  updateCaseMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import { StatusBadge } from "@/components/status-badge"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Textarea } from "@/components/ui/textarea"

import { useSourceTitle } from "@/features/adapters/tool-titles"
import { AskBox } from "@/features/ask/ask-box"
import { CaseSummaryCard, NextStepsCard } from "@/features/case-ai/case-ai"
import { CrossCaseMatches } from "@/features/entities/cross-case-matches"
import { MergeSuggestions } from "@/features/entities/merge-suggestions"
import { CaseReference } from "@/features/entities/reference-shelf"
import { CaseSanctions } from "@/features/entities/sanctions"
import { shownStatus } from "@/features/recipes/model"
import { jobTitle } from "@/features/jobs/jobs-page"

import { LlmPolicyField } from "./llm-policy"

const section = "flex flex-col gap-3.5 rounded-xl border bg-card px-6 py-5"

export function CaseOverview({ caseId }: { caseId: string }) {
  const path = { case_id: caseId }
  const sourceTitle = useSourceTitle()
  const kase = useQuery(getCaseOptions({ path }))
  const jobs = useQuery(listJobsOptions({ path, query: { limit: 5 } }))
  const evidence = useQuery(
    listEvidenceOptions({ path, query: { limit: 200 } })
  )
  const notes = useQuery(listNotesOptions({ path }))
  const proposals = useQuery(listProposalsOptions({ path }))
  const counts = [
    {
      label: "Evidence items",
      value: evidence.data
        ? countLabel(evidence.data.items.length, evidence.data.next_cursor)
        : null,
      to: "/cases/$caseId/evidence",
    },
    {
      label: "Recent jobs",
      value: jobs.data
        ? countLabel(jobs.data.items.length, jobs.data.next_cursor)
        : null,
      to: "/cases/$caseId/jobs",
    },
    {
      label: "Notes",
      value: notes.data ? String(notes.data.items.length) : null,
      to: "/cases/$caseId/notes",
    },
    {
      label: "AI proposals to review",
      value: proposals.data ? String(proposals.data.items.length) : null,
      to: "/cases/$caseId/proposals",
    },
  ] as const

  return (
    <div className="flex flex-wrap items-start gap-7">
      <div className="flex min-w-0 flex-[2_1_560px] flex-col gap-6">
        <AskBox caseId={caseId} />
        <CaseSanctions caseId={caseId} />
        <CaseReference caseId={caseId} />
        <CrossCaseMatches caseId={caseId} />
        <MergeSuggestions caseId={caseId} />
        {kase.data ? (
          <Brief caseId={caseId} description={kase.data.description} />
        ) : (
          <Skeleton className="h-32" />
        )}
        {kase.data ? <CaseSummaryCard kase={kase.data} /> : null}
        {kase.data ? <NextStepsCard kase={kase.data} /> : null}
        <section className={section} aria-labelledby="recent-jobs">
          <h2 id="recent-jobs" className="text-lg font-semibold">
            Recent jobs
          </h2>
          {jobs.data?.items.length ? (
            <ul className="flex flex-col">
              {jobs.data.items.map((job) => (
                <li
                  key={job.id}
                  className="flex flex-wrap items-center gap-3 border-t py-2.5 first:border-t-0"
                >
                  <StatusBadge status={shownStatus(job)} />
                  <span className="flex-1 font-medium">
                    {jobTitle(job, sourceTitle)}
                  </span>
                  <Time
                    value={job.created_at}
                    className="text-sm text-muted-foreground"
                  />
                </li>
              ))}
            </ul>
          ) : (
            <p className="text-muted-foreground">
              No jobs yet. Start one with New job.
            </p>
          )}
        </section>
      </div>
      <section
        className={`${section} flex-[1_1_320px]`}
        aria-labelledby="in-case"
      >
        <h2 id="in-case" className="text-lg font-semibold">
          In this case
        </h2>
        <div className="grid grid-cols-2 gap-3">
          {counts.map((c) => (
            <Link
              key={c.label}
              to={c.to}
              params={{ caseId }}
              className="flex flex-col rounded-lg bg-muted px-3 py-2.5 hover:bg-accent"
            >
              <span className="text-xl font-semibold tabular-nums">
                {c.value ?? "–"}
              </span>
              <span className="text-sm text-muted-foreground">{c.label}</span>
            </Link>
          ))}
        </div>
        {kase.data ? <LlmPolicyField kase={kase.data} /> : null}
        {kase.data ? (
          <p className="text-sm text-muted-foreground">
            Created <Time value={kase.data.created_at} />. Last change{" "}
            <Time value={kase.data.updated_at} />.
          </p>
        ) : null}
      </section>
    </div>
  )
}

function countLabel(n: number, nextCursor: string | null | undefined): string {
  return nextCursor ? `${n}+` : String(n)
}

function Brief({
  caseId,
  description,
}: {
  caseId: string
  description: string
}) {
  const queryClient = useQueryClient()
  const [editing, setEditing] = React.useState(false)
  const [draft, setDraft] = React.useState(description)
  const save = useMutation({
    ...updateCaseMutation(),
    onSuccess: (c) => {
      queryClient.setQueryData(
        getCaseQueryKey({ path: { case_id: caseId } }),
        c
      )
      setEditing(false)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <section className={section} aria-labelledby="brief">
      <div className="flex items-center justify-between gap-3">
        <h2 id="brief" className="text-lg font-semibold">
          Brief
        </h2>
        {editing ? null : (
          <Button
            variant="outline"
            size="sm"
            onClick={() => {
              setDraft(description)
              setEditing(true)
            }}
          >
            Edit
          </Button>
        )}
      </div>
      {editing ? (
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
          <Textarea
            aria-label="Brief"
            rows={4}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            autoFocus
          />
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
      ) : description ? (
        <p className="max-w-[68ch] whitespace-pre-wrap">{description}</p>
      ) : (
        <p className="text-muted-foreground">
          No brief yet. Write down what you want to find out.
        </p>
      )}
    </section>
  )
}
