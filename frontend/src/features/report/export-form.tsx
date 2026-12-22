import * as React from "react"
import {
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  listEntitiesOptions,
  listExportsQueryKey,
  listNotesOptions,
  startExportMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut, ExportIn, NarrativeIn } from "@/api/gen/types.gen"
import { evidenceInfiniteOptions } from "@/api/infinite"
import { Segmented } from "@/components/segmented"
import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"
import { schemaLabel } from "@/features/graph/model"
import { formatBytes } from "@/lib/format"
import { NarrativeField, useNarrative } from "./narrative"
import { PickList } from "./pick-list"

/** The API's cap on one page of entities. */
const ENTITIES = 1000

const NONE: ReadonlySet<string> = new Set()

type EntityChoice = "all" | "some"
type EvidenceChoice = "cited" | "all" | "some"
type NoteChoice = "all" | "none" | "some"

// CORE-011: what goes in a report. The server resolves what belongs together (relationships,
// verification bundles, cited files); this only names the choice.
export function ExportForm({ kase }: { kase: CaseOut }) {
  const caseId = kase.id
  const queryClient = useQueryClient()
  const [title, setTitle] = React.useState("")
  const [opening, setOpening] = React.useState("")
  const [entities, setEntities] = React.useState<EntityChoice>("all")
  const [evidence, setEvidence] = React.useState<EvidenceChoice>("cited")
  const [notes, setNotes] = React.useState<NoteChoice>("all")
  const [someEntities, setSomeEntities] = React.useState(NONE)
  const [someEvidence, setSomeEvidence] = React.useState(NONE)
  const [someNotes, setSomeNotes] = React.useState(NONE)
  const [narrative, setNarrative] = useNarrative(caseId)

  const start = useMutation({
    ...startExportMutation(),
    onSuccess: () => {
      toast.success("Making the report", {
        description: "It appears below when it is ready.",
      })
      void queryClient.invalidateQueries({
        queryKey: listExportsQueryKey({ path: { case_id: caseId } }),
      })
    },
    onError: (e) => {
      if (!narrativeError(e)) toast.error(errorMessage(e))
    },
  })

  const choice: NarrativeIn = {
    entities: entities === "some" ? [...someEntities] : entities,
    evidence: evidence === "some" ? [...someEvidence] : evidence,
    notes: notes === "some" ? [...someNotes] : notes === "none" ? [] : notes,
  }
  const body: ExportIn = {
    title: title.trim(),
    opening: opening.trim(),
    ...choice,
    narrative: narrative
      ? { run_id: narrative.draft.run_id, text: narrative.text }
      : null,
  }
  const nothing =
    (entities === "some" && someEntities.size === 0) ||
    (evidence === "some" && someEvidence.size === 0) ||
    (notes === "some" && someNotes.size === 0)

  return (
    <form
      aria-label="New report"
      className="flex flex-col gap-6 rounded-xl border bg-card p-5"
      onSubmit={(e) => {
        e.preventDefault()
        if (!nothing) start.mutate({ path: { case_id: caseId }, body })
      }}
    >
      <Field>
        <FieldLabel htmlFor="report-title">Title</FieldLabel>
        <Input
          id="report-title"
          maxLength={300}
          placeholder={kase.title}
          value={title}
          onChange={(e) => setTitle(e.target.value)}
        />
      </Field>
      <Field>
        <FieldLabel htmlFor="report-opening">Opening text</FieldLabel>
        <Textarea
          id="report-opening"
          rows={4}
          maxLength={20000}
          aria-describedby="report-opening-help"
          value={opening}
          onChange={(e) => setOpening(e.target.value)}
        />
        <FieldDescription id="report-opening-help">
          Goes at the top of the report. The case description is not put in the
          report unless you paste it here.
        </FieldDescription>
      </Field>
      <Choice
        name="Entities"
        help="Relationships between the entities you choose come along. A confirmed location brings its photo and its verification bundle."
        value={entities}
        options={[
          { value: "all", label: "All" },
          { value: "some", label: "Choose" },
        ]}
        onChange={setEntities}
      >
        {entities === "some" ? (
          <EntityPicker
            caseId={caseId}
            picked={someEntities}
            onChange={setSomeEntities}
          />
        ) : null}
      </Choice>
      <Choice
        name="Evidence files"
        help="Cited files are those that the chosen entities rest on. A file that no entity cites stays out."
        value={evidence}
        options={[
          { value: "cited", label: "Cited" },
          { value: "all", label: "All" },
          { value: "some", label: "Choose" },
        ]}
        onChange={setEvidence}
      >
        {evidence === "some" ? (
          <EvidencePicker
            caseId={caseId}
            picked={someEvidence}
            onChange={setSomeEvidence}
          />
        ) : null}
      </Choice>
      <Choice
        name="Notes"
        help={
          entities === "some"
            ? "With All, a note about an entity you didn't choose stays out."
            : undefined
        }
        value={notes}
        options={[
          { value: "all", label: "All" },
          { value: "none", label: "None" },
          { value: "some", label: "Choose" },
        ]}
        onChange={setNotes}
      >
        {notes === "some" ? (
          <NotePicker
            caseId={caseId}
            picked={someNotes}
            onChange={setSomeNotes}
          />
        ) : null}
      </Choice>
      <NarrativeField
        kase={kase}
        choice={choice}
        nothing={nothing}
        used={narrative}
        onChange={(used) => {
          start.reset()
          setNarrative(used)
        }}
        error={narrativeError(start.error)}
      />
      <div className="flex flex-wrap items-center gap-3">
        <Button type="submit" disabled={nothing || start.isPending}>
          Make report
        </Button>
        {nothing ? (
          <span className="text-sm text-muted-foreground">
            Tick at least one item in each list you opened.
          </span>
        ) : null}
      </div>
    </form>
  )
}

/** Why the narrative was refused; shown at its text, not in a toast that goes away. */
function narrativeError(error: unknown): string | undefined {
  if (!(error instanceof ApiError)) return undefined
  return error.problem.errors?.find((e) => e.loc.includes("narrative"))?.msg
}

function Choice<T extends string>({
  name,
  help,
  value,
  options,
  onChange,
  children,
}: {
  name: string
  help?: string
  value: T
  options: { value: T; label: string }[]
  onChange: (value: T) => void
  children?: React.ReactNode
}) {
  return (
    <div className="flex flex-col gap-2.5">
      <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
        <span className="text-base font-medium">{name}</span>
        <Segmented
          label={name}
          value={value}
          options={options}
          onChange={onChange}
        />
      </div>
      {help ? <p className="text-base text-muted-foreground">{help}</p> : null}
      {children}
    </div>
  )
}

type PickerProps = {
  caseId: string
  picked: ReadonlySet<string>
  onChange: (picked: ReadonlySet<string>) => void
}

function EntityPicker({ caseId, picked, onChange }: PickerProps) {
  const entities = useQuery(
    listEntitiesOptions({
      path: { case_id: caseId },
      query: { limit: ENTITIES },
    })
  )
  if (!entities.data) return <Waiting error={entities.error} />
  const { items } = entities.data
  return (
    <PickList
      label="Entities to include"
      items={items.map((e) => ({
        id: e.id,
        label: e.caption,
        detail: schemaLabel(e.schema),
      }))}
      picked={picked}
      onChange={onChange}
      empty="This case has no entities yet."
      more={
        items.length === ENTITIES ? (
          <p className="text-sm text-muted-foreground">
            Showing the {ENTITIES} entities that changed last.
          </p>
        ) : null
      }
    />
  )
}

function EvidencePicker({ caseId, picked, onChange }: PickerProps) {
  const evidence = useInfiniteQuery(evidenceInfiniteOptions(caseId))
  if (!evidence.data) return <Waiting error={evidence.error} />
  const items = evidence.data.pages
    .flatMap((p) => p.items)
    // An earlier report can't go into a new one.
    .filter((e) => e.adapter !== "case_export")
  return (
    <PickList
      label="Files to include"
      items={items.map((e) => ({
        id: e.sha256,
        label: e.original_name ?? e.source_url ?? e.sha256,
        detail: `${e.mime}, ${formatBytes(e.size)}`,
      }))}
      picked={picked}
      onChange={onChange}
      empty="This case has no evidence files yet."
      more={
        evidence.hasNextPage ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="self-start"
            disabled={evidence.isFetchingNextPage}
            onClick={() => void evidence.fetchNextPage()}
          >
            Load more files
          </Button>
        ) : null
      }
    />
  )
}

function NotePicker({ caseId, picked, onChange }: PickerProps) {
  const notes = useQuery(listNotesOptions({ path: { case_id: caseId } }))
  if (!notes.data) return <Waiting error={notes.error} />
  return (
    <PickList
      label="Notes to include"
      items={notes.data.items.map((n) => ({
        id: n.id,
        label: n.body_md.split("\n").find((line) => line.trim()) ?? "Empty",
        detail: n.entity_id ? "About an entity" : "About the case",
      }))}
      picked={picked}
      onChange={onChange}
      empty="This case has no notes yet."
    />
  )
}

function Waiting({ error }: { error: unknown }) {
  return error ? (
    <p className="text-base text-destructive">{errorMessage(error)}</p>
  ) : (
    <p className="text-base text-muted-foreground">Loading…</p>
  )
}
