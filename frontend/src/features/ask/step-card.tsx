import * as React from "react"
import { Link } from "@tanstack/react-router"
import {
  ChevronRightIcon,
  MapIcon,
  PencilIcon,
  RotateCwIcon,
  Share2Icon,
} from "lucide-react"

import type { QuestionOut, QuestionStep } from "@/api/gen/types.gen"
import { Badge } from "@/components/ui/badge"
import { Button, buttonVariants } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { errorText } from "@/features/explore/queries"
import { useWords } from "@/features/explore/use-words"
import { MAX_GRAPH_IDS } from "@/features/graph/model"
import { cn } from "@/lib/utils"
import {
  caseOf,
  connectionsSearch,
  explorerSearch,
  fieldsOf,
  foundText,
  graphOf,
  inputOf,
  namedIn,
  nearbySearch,
  stepParam,
  stepText,
  textOf,
  type Json,
} from "./model"
import { StepForm } from "./step-form"
import { StepResult } from "./step-result"

export const stepId = (seq: number) => `step-${seq}`

const button = buttonVariants({ variant: "outline", size: "sm" })

/** One search of a question: what it looked for and found, and the ways to open, change or repeat it. */
export function StepCard({
  step,
  question,
  open,
  onOpenChange,
  busy,
  error,
  onRun,
}: {
  step: QuestionStep
  question: QuestionOut
  open: boolean
  onOpenChange: (open: boolean) => void
  /** A new question is being made. */
  busy: boolean
  error: unknown
  /** Runs it again, changed when there is an input. */
  onRun: (input?: Json) => void
}) {
  const [editing, setEditing] = React.useState(false)
  const named = React.useMemo(() => namedIn(step), [step])
  const words = useWords(named, caseOf(question))
  const found = foundText(step)
  const canChange = question.ended_at !== null
  const body = `${stepId(step.seq)}-body`
  // A step that was kept from the question this one was made from.
  const kept =
    question.parent_id !== null &&
    step.ran_at !== null &&
    step.ran_at < question.created_at
  return (
    <li
      id={stepId(step.seq)}
      className="overflow-hidden rounded-xl border bg-card"
    >
      <button
        type="button"
        aria-expanded={open}
        aria-controls={body}
        className="flex w-full items-start gap-3 px-4 py-3 text-left outline-none hover:bg-accent focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-inset"
        onClick={() => onOpenChange(!open)}
      >
        <ChevronRightIcon
          aria-hidden="true"
          className={cn(
            "mt-0.5 size-4 shrink-0 text-muted-foreground transition-transform",
            open && "rotate-90"
          )}
        />
        <span
          className={cn("min-w-0 flex-1 break-words", !open && "line-clamp-2")}
        >
          <span className="font-semibold">Step {step.seq}.</span>{" "}
          {stepText(step, words)}
        </span>
        <span className="flex shrink-0 flex-wrap items-center justify-end gap-2">
          {step.by === "operator" ? (
            <Badge variant="secondary">Changed by you</Badge>
          ) : null}
          <span
            className={cn(
              "flex items-center gap-1.5 text-sm",
              step.error === null ? "text-muted-foreground" : "text-destructive"
            )}
          >
            {found ??
              (step.ran_at ? null : question.ended_at ? (
                "Not run"
              ) : (
                <>
                  <Spinner /> Searching…
                </>
              ))}
          </span>
        </span>
      </button>
      {open ? (
        <div id={body} className="flex flex-col gap-3 border-t px-4 py-3">
          {kept ? (
            <p className="text-sm text-muted-foreground">
              Kept from the question before.
            </p>
          ) : null}
          {step.error !== null ? (
            <p className="break-words whitespace-pre-wrap text-destructive">
              {step.error}
            </p>
          ) : step.result ? (
            <StepResult step={step} question={question} words={words} />
          ) : null}
          {editing ? (
            <StepForm
              step={step}
              busy={busy}
              onCancel={() => setEditing(false)}
              onRun={onRun}
            />
          ) : (
            <div className="flex flex-wrap gap-2">
              <OpenIn step={step} question={question} canChange={canChange} />
              {canChange ? (
                <>
                  {fieldsOf(step).length ? (
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={busy}
                      onClick={() => setEditing(true)}
                    >
                      <PencilIcon />
                      Change
                    </Button>
                  ) : null}
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={busy}
                    onClick={() => onRun()}
                  >
                    <RotateCwIcon />
                    Run again
                  </Button>
                </>
              ) : null}
            </div>
          )}
          {error ? (
            <p role="alert" className="text-destructive">
              {errorText(error)}
            </p>
          ) : null}
        </div>
      ) : null}
    </li>
  )
}

/** The screens a step opens on. The first can also send it back changed. */
function OpenIn({
  step,
  question,
  canChange,
}: {
  step: QuestionStep
  question: QuestionOut
  canChange: boolean
}) {
  const caseId = caseOf(question)
  const back = canChange
    ? { step: stepParam({ questionId: question.id, seq: step.seq }) }
    : {}
  const input = inputOf(step)

  const explorer = explorerSearch(step, question)
  if (explorer) {
    const graph = graphOf(step, MAX_GRAPH_IDS)
    const verb = canChange
      ? "Open or change in the Explorer"
      : "Open in the Explorer"
    const to = (search: typeof explorer, label: React.ReactNode) =>
      caseId ? (
        <Link
          to="/cases/$caseId/explore"
          params={{ caseId }}
          search={{ ...search, ...back }}
          className={button}
        >
          {label}
        </Link>
      ) : (
        <Link to="/explore" search={{ ...search, ...back }} className={button}>
          {label}
        </Link>
      )
    return (
      <>
        {to(explorer, verb)}
        {step.tool === "find" && explorer.of !== "links"
          ? to(
              { ...explorer, view: "map" },
              <>
                <MapIcon />
                On the map
              </>
            )
          : null}
        {graph ? (
          <Link
            to="/cases/$caseId/graph"
            params={{ caseId: graph.caseId }}
            search={{ ids: graph.ids }}
            className={button}
          >
            <Share2Icon />
            In the graph
          </Link>
        ) : null}
      </>
    )
  }

  const connections = connectionsSearch(step, question)
  if (connections) {
    const search = { ...connections, ...back }
    const label = canChange ? "Open or change as a graph" : "Open as a graph"
    return caseId ? (
      <Link
        to="/cases/$caseId/graph/connections"
        params={{ caseId }}
        search={search}
        className={button}
      >
        <Share2Icon />
        {label}
      </Link>
    ) : (
      <Link to="/explore/connections" search={search} className={button}>
        <Share2Icon />
        {label}
      </Link>
    )
  }

  switch (step.tool) {
    case "look_at": {
      const at = textOf(input.at)
      return textOf(input.entity_id) ? (
        <Link
          to="/entities/$entityId"
          params={{ entityId: textOf(input.entity_id) }}
          search={at ? { at } : {}}
          className={button}
        >
          Open its page
        </Link>
      ) : null
    }
    case "search_text": {
      const inCase = textOf(input.case_id) || caseId
      return (
        <Link
          to="/search"
          search={{
            q: textOf(input.text),
            ...(inCase ? { case: inCase } : {}),
          }}
          className={button}
        >
          Open in Search
        </Link>
      )
    }
    case "nearby": {
      // Its page belongs to a case, for the jobs that ask the outside sources.
      const search = nearbySearch(step)
      return caseId && search ? (
        <Link
          to="/cases/$caseId/map/nearby"
          params={{ caseId }}
          search={search}
          className={button}
        >
          <MapIcon />
          Open on the map
        </Link>
      ) : null
    }
    case "timeline":
      return textOf(input.case_id) ? (
        <Link
          to="/cases/$caseId/timeline"
          params={{ caseId: textOf(input.case_id) }}
          className={button}
        >
          Open the timeline
        </Link>
      ) : null
    case "read_evidence": {
      const inCase = textOf(step.result?.case_id)
      const sha256 = textOf(step.result?.sha256)
      return inCase && sha256 ? (
        <EvidenceLink caseId={inCase} sha256={sha256} className={button}>
          Open the file
        </EvidenceLink>
      ) : null
    }
    default:
      return null
  }
}
