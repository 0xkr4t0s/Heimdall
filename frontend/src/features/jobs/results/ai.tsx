import { Link } from "@tanstack/react-router"

import type { CaseCitation, TableMapping } from "@/api/gen/types.gen"
import { AiMark } from "@/components/state-mark"
import {
  type SceneChange,
  VERDICT,
  groundSize,
} from "@/features/satellite/model"
import { schemaLabel } from "@/features/graph/model"
import { shortHash } from "@/lib/format"
import {
  EvidenceLink,
  LINK,
  More,
  Muted,
  Rows,
  type View,
  card,
  count,
  percent,
  table,
  words,
} from "./parts"

// What the AI tools return. A model's words carry the AI mark (AI-002).

export type Extraction = {
  evidence_sha256: string
  model: string | null
  prompt: string | null
  chunks: number
  chars: number
  truncated: boolean
  entities: { entity_id: string; entity_schema: string; caption_hint: string }[]
  dropped: string[]
}

export function ExtractionView({ data }: { data: Extraction }) {
  const n = data.entities.length
  return (
    <div className="flex flex-col gap-2">
      <p>
        {n} {n === 1 ? "entity" : "entities"} proposed from{" "}
        <span className="font-mono">{shortHash(data.evidence_sha256)}</span>.
        Review them under Proposals.
      </p>
      {n ? (
        <ul className="flex flex-wrap gap-1.5">
          {data.entities.map((e, i) => (
            <li
              key={i}
              className="rounded-md border border-dashed border-ai/60 px-1.5 py-0.5 text-sm text-ai"
            >
              {e.caption_hint}{" "}
              <span className="opacity-75">{e.entity_schema}</span>
            </li>
          ))}
        </ul>
      ) : null}
      <p className="text-sm text-muted-foreground">
        {data.model ? `${data.model} · ${data.prompt} · ` : ""}
        {data.chars.toLocaleString()} characters in {data.chunks}{" "}
        {data.chunks === 1 ? "part" : "parts"}
        {data.truncated ? " (the rest of the text was not read)" : ""}
      </p>
      {data.dropped.length ? (
        <details className="text-sm text-muted-foreground">
          <summary>{data.dropped.length} left out</summary>
          <ul className="mt-1 list-disc pl-5">
            {data.dropped.map((d, i) => (
              <li key={i}>{d}</li>
            ))}
          </ul>
        </details>
      ) : null}
    </div>
  )
}

/** What a sentence rests on: a note, or an entity, with the file it came from. */
function Cited({
  citations,
  caseId,
}: {
  citations: CaseCitation[]
  caseId: string
}) {
  if (!citations.length) return null
  return (
    <ul
      className="flex flex-col text-muted-foreground"
      aria-label="Cited facts"
    >
      {citations.map((c) => (
        <li key={c.ref} className="wrap-anywhere" title={c.quote ?? undefined}>
          {c.note_id ? (
            <Link
              to="/cases/$caseId/notes"
              params={{ caseId }}
              className={LINK}
            >
              Note: {c.text}
            </Link>
          ) : c.entity_id ? (
            <Link
              to="/cases/$caseId/graph"
              params={{ caseId }}
              search={{ root: c.entity_id }}
              className={LINK}
            >
              {c.text}
            </Link>
          ) : (
            c.text
          )}
          {c.evidence_sha256 ? (
            <>
              {" · "}
              <EvidenceLink sha256={c.evidence_sha256} caseId={caseId} />
            </>
          ) : null}
        </li>
      ))}
    </ul>
  )
}

type Read = {
  model: string | null
  prompt: string | null
  focus: string
  entities: number
  entities_total: number
  notes: number
  notes_total: number
  truncated: boolean
  dropped: string[]
}

function WhatWasRead({ data }: { data: Read }) {
  return (
    <>
      <Rows
        rows={[
          ["Asked about", data.focus],
          [
            "Read",
            `${data.entities} of ${count(data.entities_total, "entity", "entities")}, ${data.notes} of ${count(data.notes_total, "note")}`,
          ],
        ]}
      />
      <More title={`${data.dropped.length} left out`} lines={data.dropped} />
    </>
  )
}

type Point = { text: string; citations: CaseCitation[] }

type CaseSummary = Read & {
  sections: { title: string; points: Point[] }[]
  open_questions: Point[]
}

function SummaryView({ data, caseId }: { data: CaseSummary; caseId: string }) {
  const sections = data.open_questions.length
    ? [
        ...data.sections,
        { title: "Open questions", points: data.open_questions },
      ]
    : data.sections
  return (
    <div className="flex flex-col gap-2.5">
      <AiMark model={data.model} prompt={data.prompt} />
      {sections.length ? null : <Muted>The summary is empty.</Muted>}
      {sections.map((s, i) => (
        <section key={i} className="flex flex-col gap-1">
          <h4 className="font-medium">{s.title}</h4>
          <ul className="flex list-disc flex-col gap-1.5 pl-5">
            {s.points.map((p, n) => (
              <li key={n}>
                <p className="max-w-[68ch]">{p.text}</p>
                <Cited citations={p.citations} caseId={caseId} />
              </li>
            ))}
          </ul>
        </section>
      ))}
      <WhatWasRead data={data} />
    </div>
  )
}

type PivotSuggestions = Read & {
  options: number
  suggestions: {
    title: string
    kind: string
    value: string
    caption: string | null
    noisy: boolean
    why: string
    citations: CaseCitation[]
  }[]
}

function SuggestionsView({
  data,
  caseId,
}: {
  data: PivotSuggestions
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2.5">
      <AiMark model={data.model} prompt={data.prompt} />
      {data.suggestions.length ? (
        <ol className="flex list-decimal flex-col gap-2 pl-5">
          {data.suggestions.map((s, i) => (
            <li key={i}>
              <div className="font-medium">
                {s.title} on {s.caption ?? s.value}
              </div>
              <p className="max-w-[68ch]">{s.why}</p>
              {s.noisy ? <Muted>Third parties can see this run.</Muted> : null}
              <Cited citations={s.citations} caseId={caseId} />
            </li>
          ))}
        </ol>
      ) : (
        <Muted>No next step suggested, out of {data.options} on offer.</Muted>
      )}
      <Muted>Start them from Next steps on the case overview.</Muted>
      <WhatWasRead data={data} />
    </div>
  )
}

type ColumnProposal = {
  evidence_sha256: string
  sheet: string | null
  mapping: TableMapping | null
  rows_about: string
  unsure: string[]
  dropped: string[]
  rows_shown: number
  model: string | null
  prompt: string | null
}

type Source = TableMapping["things"][number]["props"][string][number]

/** Where a value of a mapping comes from, in a few words. */
function sourceText(source: Source): string {
  const of = source as {
    column?: string | null
    text?: string | null
    thing?: string | null
  }
  if (of.column) return `column ${of.column}`
  if (of.text) return `“${of.text}”`
  return of.thing ?? "something else"
}

function ColumnsView({
  data,
  caseId,
}: {
  data: ColumnProposal
  caseId: string
}) {
  const things = data.mapping?.things ?? []
  return (
    <div className="flex flex-col gap-2.5">
      <AiMark model={data.model} prompt={data.prompt} />
      <p className="max-w-[68ch]">{data.rows_about}</p>
      {things.length ? (
        <ul className="flex flex-col gap-1.5">
          {things.map((t) => (
            <li key={t.key}>
              <span className="font-medium">{t.key}</span>,{" "}
              {schemaLabel(t.schema)}
              <Muted>
                {Object.entries(t.props)
                  .map(
                    ([prop, from]) =>
                      `${prop}: ${from.map(sourceText).join(", ")}`
                  )
                  .join(" · ")}
              </Muted>
            </li>
          ))}
        </ul>
      ) : (
        <Muted>Nothing in the answer could be used.</Muted>
      )}
      {data.unsure.length ? (
        <div>
          <div className="font-medium">To check</div>
          <ul className="list-disc pl-5">
            {data.unsure.map((u, i) => (
              <li key={i}>{u}</li>
            ))}
          </ul>
        </div>
      ) : null}
      <Rows
        rows={[
          [
            "Table",
            <EvidenceLink sha256={data.evidence_sha256} caseId={caseId} />,
          ],
          ["Sheet", data.sheet],
          ["Read", `the first ${count(data.rows_shown, "row")}`],
        ]}
      />
      <More title={`${data.dropped.length} left out`} lines={data.dropped} />
    </div>
  )
}

type FullSceneChange = SceneChange & {
  dropped: string[]
  prompt: string | null
}

function SceneChangeView({
  data,
  caseId,
}: {
  data: FullSceneChange
  caseId: string
}) {
  return (
    <div className="flex flex-col gap-2.5">
      {data.model ? <AiMark model={data.model} prompt={data.prompt} /> : null}
      <div className="font-medium">{VERDICT[data.verdict]}</div>
      {data.verdict_note ? <Muted>{data.verdict_note}</Muted> : null}
      {data.summary ? <p className="max-w-[68ch]">{data.summary}</p> : null}
      {data.changes.length ? (
        <ol className="flex list-decimal flex-col gap-1.5 pl-5">
          {data.changes.map((c, i) => (
            <li key={i}>
              {c.what}
              <Muted>
                Before: {c.before} · After: {c.after} · {groundSize(c.size_m)}
              </Muted>
            </li>
          ))}
        </ol>
      ) : null}
      <Rows
        rows={[
          [
            "Before",
            <EvidenceLink sha256={data.before.sha256} caseId={caseId} />,
          ],
          [
            "After",
            <EvidenceLink sha256={data.after.sha256} caseId={caseId} />,
          ],
          [
            "Can't compare",
            data.hidden_share > 0 &&
              `${percent(data.hidden_share)} of the place`,
          ],
        ]}
      />
      <More
        title={`${data.not_counted.length} only season, light, weather or tide`}
        lines={data.not_counted}
      />
      <More title={`${data.dropped.length} left out`} lines={data.dropped} />
    </div>
  )
}

const END: Record<string, string> = {
  asleep: "Waits for its tools",
  yielded: "Goes on in the next part",
  done: "Finished",
}

type Session = {
  round: number
  end: string
  done: string | null
  clues?: number
  candidates?: number
  skills?: string[]
}

type Round = {
  round: number
  clues: number
  candidates: number
  tool_calls: number
  skills?: string[]
  leads?: number
  done: string | null
  dropped?: number
}

const ended = {
  head: "Ended",
  cell: (s: Session) => END[s.end] ?? words(s.end),
}

export const aiViews: Record<string, View> = {
  ExtractionResult: card<Extraction>((data) => <ExtractionView data={data} />),
  CaseSummary: card<CaseSummary>((data, caseId) => (
    <SummaryView data={data} caseId={caseId} />
  )),
  PivotSuggestions: card<PivotSuggestions>((data, caseId) => (
    <SuggestionsView data={data} caseId={caseId} />
  )),
  ColumnProposal: card<ColumnProposal>((data, caseId) => (
    <ColumnsView data={data} caseId={caseId} />
  )),
  SceneChange: card<FullSceneChange>((data, caseId) => (
    <SceneChangeView data={data} caseId={caseId} />
  )),
  CaseInvestigation: table<Session>("part of the run", "parts of the run", [
    { head: "Part", cell: (s) => s.round },
    ended,
    { head: "Why", cell: (s) => s.done },
  ]),
  GeolocateSession: table<Session>("part of the run", "parts of the run", [
    { head: "Part", cell: (s) => s.round },
    { head: "New clues", cell: (s) => s.clues },
    { head: "New places", cell: (s) => s.candidates },
    ended,
    { head: "Why", cell: (s) => s.done },
    { head: "Skills read", cell: (s) => s.skills?.join(", ") },
  ]),
  GeolocateRound: table<Round>("round", "rounds", [
    { head: "Round", cell: (r) => r.round },
    { head: "Clues", cell: (r) => r.clues },
    { head: "Places", cell: (r) => r.candidates },
    { head: "Tools used", cell: (r) => r.tool_calls },
    { head: "Web leads", cell: (r) => r.leads },
    { head: "Left out", cell: (r) => r.dropped },
    { head: "Skills", cell: (r) => r.skills?.join(", ") },
    { head: "Finished", cell: (r) => r.done },
  ]),
}
