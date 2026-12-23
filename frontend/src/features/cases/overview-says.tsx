import type * as React from "react"
import { useQueries, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import {
  getInvestigationOptions,
  latestSummaryOptions,
  listCaseInvestigationsOptions,
  listInvestigationsOptions,
  listProposalsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut, InvestigationView } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { useAsk, useOpenQuestion } from "@/features/ask/use-questions"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { errorText } from "@/features/explore/queries"
import { FromAgent } from "@/features/geolocate/parts"
import {
  ACCEPTED,
  checkedOptions,
  findingLine,
  isOfGoal,
  openPlace,
  placeLine,
  proposedLines,
  SHOWN,
  stillOpen,
  type Checked,
} from "./case-says"
import { CouldNotLoad, OverviewSection, quietLink } from "./overview-parts"

// UI-013: what the case says so far. What the operator checked comes first, then what a tool, a
// model or the agent says and nobody has checked, then what is still open.
export function CaseSays({
  kase,
  nameOf,
}: {
  kase: CaseOut
  nameOf: (sha256: string) => string
}) {
  const caseId = kase.id
  const path = { case_id: caseId }
  const places = useQuery(checkedOptions(caseId, "places"))
  const things = useQuery(checkedOptions(caseId, "things"))
  const links = useQuery(checkedOptions(caseId, "links"))
  const proposals = useQuery(listProposalsOptions({ path }))
  const investigations = useQuery(listInvestigationsOptions({ path }))
  const ofCase = useQuery(listCaseInvestigationsOptions({ path }))
  const summary = useQuery(latestSummaryOptions({ path }))
  const all = [investigations.data, ofCase.data].flatMap((d) => d?.items ?? [])
  const open = stillOpen(all).sort((a, b) =>
    b.updated_at.localeCompare(a.updated_at)
  )
  const states = useQueries({
    queries: open.slice(0, SHOWN).map((inv) =>
      getInvestigationOptions({
        path: { investigation_id: inv.id },
        query: { max_steps: 0 },
      })
    ),
  })
  const ask = useAsk()
  const openQuestion = useOpenQuestion()

  const reads = [
    { what: "the confirmed locations", ...pick(places) },
    { what: "the accepted findings", ...pick(things) },
    { what: "the accepted links", ...pick(links) },
    { what: "the proposals", ...pick(proposals) },
    { what: "the open investigations", ...pick(investigations) },
    { what: "the investigations of the case", ...pick(ofCase) },
    { what: "the open questions", ...pick(summary) },
    ...states.map((s) => ({ what: "an open investigation", ...pick(s) })),
  ]
  const pending = reads.some((r) => r.isPending)
  const failed = reads.filter((r) => r.isError)

  const findings = [things.data, links.data].flatMap((d) => d?.items ?? [])
  findings.sort((a, b) => b.updated_at.localeCompare(a.updated_at))
  const byId = new Map(all.map((i) => [i.id, i]))
  const proposed = proposedLines(proposals.data?.items ?? [])
  const latest = summary.data?.latest
  const questions = latest?.open_questions ?? []

  const source = (line: Checked) =>
    line.sha256 ? (
      <EvidenceLink caseId={caseId} sha256={line.sha256} className={quietLink}>
        {nameOf(line.sha256)}
      </EvidenceLink>
    ) : (
      "No file"
    )

  const rows = [
    ...(places.data?.items ?? []).map((item) => {
      const line = placeLine(item)
      const found = byId.get(line.investigationId ?? "")
      return (
        <Row
          key={item.id}
          mark={<StateMark state="checked" />}
          source={
            found ? (
              <InvestigationLink investigation={found}>
                How it was found
              </InvestigationLink>
            ) : (
              source(line)
            )
          }
        >
          {line.text}
        </Row>
      )
    }),
    <More
      key="more-places"
      n={(places.data?.total ?? 0) - (places.data?.items.length ?? 0)}
      what="confirmed location"
    >
      <Link to="/cases/$caseId/map" params={{ caseId }} className={quietLink}>
        Open the map
      </Link>
    </More>,
    ...findings.slice(0, SHOWN).map((item) => {
      const line = findingLine(item)
      return (
        <Row
          key={item.id}
          mark={<StateMark state="checked" />}
          source={source(line)}
        >
          <Link
            to="/cases/$caseId/graph"
            params={{ caseId }}
            search={{ root: item.id }}
            className="hover:underline"
          >
            {line.text}
          </Link>
        </Row>
      )
    }),
    <More
      key="more-findings"
      n={
        (things.data?.total ?? 0) +
        (links.data?.total ?? 0) -
        Math.min(findings.length, SHOWN)
      }
      what="accepted finding"
    >
      <Link
        to="/cases/$caseId/explore"
        params={{ caseId }}
        search={{ where: ACCEPTED }}
        className={quietLink}
      >
        Open them in the Explorer
      </Link>
    </More>,
    ...states.flatMap(({ data }) => {
      if (!data) return []
      const { id } = data.investigation
      const place = openPlace(data)
      const goal = isOfGoal(data.investigation)
      return (
        <Row
          key={id}
          mark={
            place.candidate ? <StateMark state="not_checked" /> : <OpenMark />
          }
          source={
            place.candidate && !goal ? (
              <Link
                to="/cases/$caseId/geolocate/$investigationId/check"
                params={{ caseId, investigationId: id }}
                search={{ candidate: place.candidate.id }}
                className={quietLink}
              >
                {place.basis}
              </Link>
            ) : (
              <InvestigationLink investigation={data.investigation}>
                {place.basis}
              </InvestigationLink>
            )
          }
        >
          {place.text}
          {place.candidate ? (
            <span className="ml-2">
              <FromAgent origin={place.candidate.origin} />
            </span>
          ) : null}
        </Row>
      )
    }),
    <More
      key="more-investigations"
      n={open.length - SHOWN}
      what="open investigation"
    />,
    ...proposed.slice(0, SHOWN).map((line) => (
      <Row
        key={line.sha256 ?? "notes"}
        mark={<StateMark state="not_checked" />}
        source={line.sha256 ? source(line) : "Notes"}
      >
        <Link
          to="/cases/$caseId/proposals"
          params={{ caseId }}
          className="hover:underline"
        >
          {line.text}
        </Link>
        <span className="ml-2 text-xs whitespace-nowrap text-muted-foreground">
          Written by AI
        </span>
      </Row>
    )),
    <More
      key="more-proposals"
      n={proposed.length - SHOWN}
      what="source"
      after="with proposals"
    >
      <Link
        to="/cases/$caseId/proposals"
        params={{ caseId }}
        className={quietLink}
      >
        Review them all
      </Link>
    </More>,
    ...questions.map((q, i) => (
      <Row
        key={`question-${i}`}
        mark={<OpenMark />}
        source={
          kase.llm_policy === "hosted" && kase.status !== "archived" ? (
            <Button
              variant="outline"
              size="sm"
              disabled={ask.isPending}
              aria-label={`Ask this case: ${q.text}`}
              onClick={() =>
                ask.mutate(
                  { body: { question: q.text, case_ids: [caseId] } },
                  { onSuccess: ({ id }) => void openQuestion(id, caseId) }
                )
              }
            >
              Ask this case
            </Button>
          ) : null
        }
      >
        {q.text}
        <span className="ml-2 text-xs whitespace-nowrap text-muted-foreground">
          Written by AI
        </span>
      </Row>
    )),
  ]
  const lines =
    (places.data?.items.length ?? 0) +
    findings.length +
    states.filter((s) => s.data).length +
    proposed.length +
    questions.length

  return (
    <OverviewSection title="What this case says so far">
      {failed.map((r, i) => (
        <CouldNotLoad key={i} what={r.what} error={r.error} />
      ))}
      {lines ? <ul className="border-t">{rows}</ul> : null}
      {pending ? (
        <Skeleton className="h-11 w-full" />
      ) : !lines && !failed.length ? (
        <p className="text-muted-foreground">
          Nothing yet. A location you confirm and what you accept from a model
          stand here, beside what nobody has checked.
        </p>
      ) : null}
      {ask.error ? (
        <p role="alert" className="text-destructive">
          {errorText(ask.error)}
        </p>
      ) : null}
      {latest && questions.length ? (
        <p className="text-sm text-muted-foreground">
          The open questions are from the summary of{" "}
          <Time value={latest.created_at} />.
        </p>
      ) : null}
    </OverviewSection>
  )
}

const pick = (q: {
  isPending: boolean
  isError: boolean
  data: unknown
  error: unknown
}) => ({
  isPending: q.isPending,
  // What was read before still stands.
  isError: q.isError && q.data === undefined,
  error: q.error,
})

function OpenMark() {
  return (
    <span className="text-xs font-semibold text-muted-foreground">Open</span>
  )
}

function Row({
  mark,
  source,
  children,
}: {
  mark: React.ReactNode
  source: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <li className="grid items-center gap-x-4 gap-y-1 border-b py-2.5 sm:grid-cols-[7.5rem_minmax(0,1fr)_minmax(0,16rem)]">
      <span>{mark}</span>
      <span className="min-w-0 break-words">{children}</span>
      <span className="min-w-0 text-sm break-words text-muted-foreground sm:text-right">
        {source}
      </span>
    </li>
  )
}

/** What isn't listed is said, with the way to it. */
function More({
  n,
  what,
  after,
  children,
}: {
  n: number
  what: string
  after?: string
  children?: React.ReactNode
}) {
  if (n <= 0) return null
  return (
    <li className="border-b py-2.5 text-sm text-muted-foreground sm:pl-[8.5rem]">
      {[`${n.toLocaleString("en")} more ${what}${n === 1 ? "" : "s"}`, after]
        .filter(Boolean)
        .join(" ")}
      {children ? <>. {children}</> : "."}
    </li>
  )
}

/** To the run view of one of a goal, to the workspace of one of a picture. */
function InvestigationLink({
  investigation: inv,
  children,
}: {
  investigation: Pick<InvestigationView, "id" | "case_id" | "subject_kind">
  children: React.ReactNode
}) {
  return (
    <Link
      to={
        isOfGoal(inv)
          ? "/cases/$caseId/investigations/$investigationId"
          : "/cases/$caseId/geolocate/$investigationId"
      }
      params={{ caseId: inv.case_id, investigationId: inv.id }}
      className={quietLink}
    >
      {children}
    </Link>
  )
}
