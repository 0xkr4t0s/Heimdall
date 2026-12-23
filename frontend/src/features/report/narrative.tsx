import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { SparklesIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  draftNarrativeMutation,
  latestNarrativeOptions,
  latestNarrativeQueryKey,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  CaseCitation,
  CaseOut,
  NarrativeDraftOut,
  NarrativeIn,
} from "@/api/gen/types.gen"
import { AiMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { EvidenceLink } from "@/features/evidence/evidence-link"

const POLL_MS = 2000

/** The draft the operator took over, with the text as they left it. */
export type UsedNarrative = { draft: NarrativeDraftOut; text: string }

/**
 * The narrative being edited, kept while the operator looks something up on another tab of the case.
 * In memory only: case data doesn't go into the browser's storage, and signing out clears it.
 */
export function useNarrative(caseId: string) {
  const queryClient = useQueryClient()
  const queryKey = React.useMemo(() => ["report-narrative", caseId], [caseId])
  const { data } = useQuery<UsedNarrative | null>({
    queryKey,
    queryFn: () => null,
    enabled: false,
    initialData: null,
    staleTime: Infinity,
    gcTime: Infinity,
  })
  const set = React.useCallback(
    (used: UsedNarrative | null) => queryClient.setQueryData(queryKey, used),
    [queryClient, queryKey]
  )
  return [data, set] as const
}

/** The source numbers a text cites, in its order, each once. */
export function citedIn(text: string): number[] {
  const numbers = [...text.matchAll(/\[(\d{1,3})\]/g)].map((m) => Number(m[1]))
  return [...new Set(numbers)]
}

// AI-003, W1.2: the model drafts an account of what the report will hold; it goes in only after the
// operator takes it over, as text they can change.
export function NarrativeField({
  kase,
  choice,
  nothing,
  used,
  onChange,
  error,
}: {
  kase: CaseOut
  /** What the report will hold: the model reads the same. */
  choice: NarrativeIn
  /** Nothing is chosen yet. */
  nothing: boolean
  used: UsedNarrative | null
  onChange: (used: UsedNarrative | null) => void
  /** Why the report was refused, when it was about the narrative. */
  error?: string
}) {
  const queryClient = useQueryClient()
  const path = { case_id: kase.id }
  const [focus, setFocus] = React.useState("")
  const latest = useQuery({
    ...latestNarrativeOptions({ path }),
    refetchInterval: (q) => (q.state.data?.pending_job_id ? POLL_MS : false),
  })
  const start = useMutation({
    ...draftNarrativeMutation(),
    onSuccess: () =>
      queryClient.invalidateQueries({
        queryKey: latestNarrativeQueryKey({ path }),
      }),
    onError: (e) => toast.error(errorMessage(e)),
  })
  const aiOff = kase.llm_policy !== "hosted" && kase.llm_policy !== "local_only"
  const pending = Boolean(latest.data?.pending_job_id) || start.isPending
  const disabled = aiOff || pending || nothing
  const draft = latest.data?.latest
  const draftNow = () => {
    if (!disabled)
      start.mutate({ path, body: { ...choice, focus: focus.trim() } })
  }

  return (
    <section
      aria-labelledby="report-narrative"
      className="flex flex-col gap-2.5"
    >
      <h3 id="report-narrative" className="text-base font-medium">
        Narrative
      </h3>
      <p className="text-base text-muted-foreground">
        An AI model can draft an account of what you chose above. Each sentence
        cites what it rests on, and you edit the draft before it goes in the
        report.
      </p>
      {aiOff ? (
        <p className="text-base text-muted-foreground">
          AI is off for this case. Change its LLM policy to use it.
        </p>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <Input
            aria-label="Narrative focus"
            placeholder="Focus (optional), e.g. how the fire started"
            maxLength={500}
            value={focus}
            onChange={(e) => setFocus(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter") return
              // Enter drafts; it doesn't make the report this field sits in.
              e.preventDefault()
              draftNow()
            }}
            className="min-w-0 flex-1 basis-56"
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled}
            onClick={draftNow}
          >
            {pending ? <Spinner /> : <SparklesIcon />}
            {pending ? "Writing…" : draft ? "Draft again" : "Draft with AI"}
          </Button>
        </div>
      )}
      {latest.isError ? (
        <p className="text-base text-destructive">
          Couldn't load the draft: {errorMessage(latest.error)}
        </p>
      ) : null}
      {latest.data?.error ? (
        <p className="text-base break-words text-destructive">
          The last draft failed: {latest.data.error}
        </p>
      ) : null}
      {used ? (
        <Editor
          caseId={kase.id}
          used={used}
          onChange={onChange}
          error={error}
        />
      ) : null}
      {draft && draft.run_id !== used?.draft.run_id ? (
        <Preview
          caseId={kase.id}
          draft={draft}
          replaces={used !== null}
          onUse={() => onChange({ draft, text: draft.text })}
        />
      ) : null}
    </section>
  )
}

function Editor({
  caseId,
  used,
  onChange,
  error,
}: {
  caseId: string
  used: UsedNarrative
  onChange: (used: UsedNarrative | null) => void
  error?: string
}) {
  const { draft, text } = used
  const cited = citedIn(text)
  const unknown = cited.filter((n) => !draft.sources[n - 1])
  return (
    <div className="flex flex-col gap-2.5">
      <Textarea
        aria-label="Narrative text"
        aria-describedby="report-narrative-help"
        aria-invalid={Boolean(error) || unknown.length > 0}
        rows={14}
        maxLength={60000}
        value={text}
        onChange={(e) => onChange({ draft, text: e.target.value })}
      />
      {error ? (
        <p role="alert" className="text-base text-destructive">
          {error}
        </p>
      ) : unknown.length > 0 ? (
        <p role="alert" className="text-base text-destructive">
          {unknown.map((n) => `[${n}]`).join(", ")}{" "}
          {unknown.length === 1 ? "is" : "are"} not among this draft's sources.
        </p>
      ) : null}
      <p id="report-narrative-help" className="text-base text-muted-foreground">
        Keep the number after a sentence and the report links it to its source.
        A line that starts with ## is a heading. The report says that an AI
        model drafted this text, and whether you changed it.
      </p>
      <Sources
        caseId={caseId}
        sources={draft.sources}
        numbers={cited.filter((n) => draft.sources[n - 1])}
      />
      <Button
        type="button"
        variant="outline"
        size="sm"
        className="self-start"
        onClick={() => onChange(null)}
      >
        Leave out of the report
      </Button>
    </div>
  )
}

const plural = (n: number, one: string, many: string) =>
  `${n} ${n === 1 ? one : many}`

function Preview({
  caseId,
  draft,
  replaces,
  onUse,
}: {
  caseId: string
  draft: NarrativeDraftOut
  replaces: boolean
  onUse: () => void
}) {
  const read = [
    plural(draft.entities, "entity", "entities"),
    plural(draft.notes, "note", "notes"),
    plural(draft.locations, "confirmed location", "confirmed locations"),
    plural(draft.files, "file", "files"),
  ].join(", ")
  return (
    <article
      aria-label="Draft"
      className="flex flex-col gap-3 rounded-lg border px-4 py-3"
    >
      <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
        <AiMark model={draft.model} prompt={draft.prompt} />
        <Time
          value={draft.created_at}
          className="text-sm text-muted-foreground"
        />
      </div>
      {draft.text ? (
        <>
          <div className="flex max-h-96 flex-col gap-2 overflow-y-auto">
            {draft.text.split("\n\n").map((block, i) =>
              block.startsWith("## ") ? (
                <h4 key={i} className="text-base font-semibold">
                  {block.slice(3)}
                </h4>
              ) : (
                <p key={i} className="max-w-[68ch] text-base">
                  {block}
                </p>
              )
            )}
            <Sources
              caseId={caseId}
              sources={draft.sources}
              numbers={draft.sources.map((_, i) => i + 1)}
            />
          </div>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="self-start"
            onClick={onUse}
          >
            {replaces ? "Replace my text with this draft" : "Edit and use"}
          </Button>
        </>
      ) : (
        <p className="text-base text-muted-foreground">
          The model found nothing it could back with what you chose.
        </p>
      )}
      <p className="text-sm text-muted-foreground">
        {draft.focus ? `Focus: ${draft.focus}. ` : ""}
        Read {read}
        {draft.truncated ? " (the rest didn't fit)" : ""}.
        {draft.uncited > 0
          ? ` ${plural(draft.uncited, "sentence", "sentences")} without a source left out.`
          : ""}
      </p>
    </article>
  )
}

/** AI-002: what the numbers stand for. Opens beside the text, which stays as it is. */
function Sources({
  caseId,
  sources,
  numbers,
}: {
  caseId: string
  sources: CaseCitation[]
  numbers: number[]
}) {
  if (numbers.length === 0) return null
  return (
    <ul aria-label="Sources" className="flex flex-col gap-1 text-sm">
      {numbers.map((n) => {
        const source = sources[n - 1]!
        return (
          <li key={n} className="flex gap-2">
            <span className="shrink-0 text-muted-foreground tabular-nums">
              [{n}]
            </span>
            <span className="min-w-0 break-words">
              <SourceLink caseId={caseId} source={source} />
              {source.quote ? (
                <span className="text-muted-foreground"> “{source.quote}”</span>
              ) : null}
            </span>
          </li>
        )
      })}
    </ul>
  )
}

function SourceLink({
  caseId,
  source,
}: {
  caseId: string
  source: CaseCitation
}) {
  const link = {
    target: "_blank",
    rel: "noreferrer",
    className: "underline-offset-2 hover:underline",
  }
  if (source.note_id)
    return (
      <Link to="/cases/$caseId/notes" params={{ caseId }} {...link}>
        Note: {source.text}
      </Link>
    )
  if (source.entity_id)
    return (
      <Link
        to="/cases/$caseId/graph"
        params={{ caseId }}
        search={{ root: source.entity_id }}
        {...link}
      >
        {/* A fact's text starts with its entity; a line about a location doesn't. */}
        {source.statement_id === null && source.caption
          ? `${source.caption}. ${source.text}`
          : source.text}
      </Link>
    )
  // Opens over the text, which stays as it is.
  return source.evidence_sha256 ? (
    <EvidenceLink
      caseId={caseId}
      sha256={source.evidence_sha256}
      className={link.className}
    >
      {source.text}
    </EvidenceLink>
  ) : (
    <span>{source.text}</span>
  )
}
