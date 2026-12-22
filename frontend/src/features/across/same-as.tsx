import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { LinkIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  searchOptions,
  stateSameAsMutation,
  withdrawSameAsMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type { Across, AcrossEntity, SearchHit } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Textarea } from "@/components/ui/textarea"
import { invalidateGraph } from "@/features/entities/invalidate"
import { errorText } from "@/features/explore/queries"
import { schemaLabel } from "@/features/graph/model"
import { cn } from "@/lib/utils"
import { captionOf, reasons } from "./model"
import { CaseLink, EntityLink, Section, useSome } from "./parts"

const PARTS_SHOWN = 10
const HITS = 8

// What is one thing, and why; the operator's word adds to it or takes from it. Nothing is merged.
export function SameThing({
  page,
  at,
}: {
  page: Across
  at: string | undefined
}) {
  const [asking, setAsking] = React.useState<"same" | AcrossEntity | null>(null)
  const why = reasons(page)
  // The one asked for first.
  const parts = [...page.entities].sort(
    (a, b) =>
      Number(b.id === page.entity?.id) - Number(a.id === page.entity?.id)
  )
  const { shown, more } = useSome(parts, PARTS_SHOWN)
  const close = () => setAsking(null)
  return (
    <Section
      title="Where it is known"
      actions={
        at ? null : (
          <Button variant="outline" size="sm" onClick={() => setAsking("same")}>
            <LinkIcon />
            Same as…
          </Button>
        )
      }
    >
      <ul className="flex flex-col divide-y">
        {shown.map((p) => (
          <li
            key={p.id}
            className="flex items-start gap-3 py-2.5 first:pt-0 last:pb-0"
          >
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <CaseLink kase={p.case} entityId={p.id} />
              <span className="break-words">
                {captionOf(p)}{" "}
                <span className="text-sm text-muted-foreground">
                  {schemaLabel(p.schema)}
                </span>
              </span>
              <span className="text-sm text-muted-foreground">
                {why.has(p.id) ? `${why.get(p.id)}, ` : ""}known since{" "}
                <Time value={p.known_since} />
                {p.merged.length ? `, ${p.merged.length} merged into it` : ""}
              </span>
            </div>
            {/* Two of one case are merged or kept apart there. */}
            {!at && page.entity && p.case.id !== page.entity.case.id ? (
              <Button
                variant="ghost"
                size="sm"
                aria-label={`Not the same: ${captionOf(p)} in ${p.case.title}`}
                onClick={() => setAsking(p)}
              >
                Not the same
              </Button>
            ) : null}
          </li>
        ))}
      </ul>
      {more}
      {page.words.length ? <Words page={page} at={at} /> : null}
      {asking === "same" ? (
        <SameDialog page={page} onClose={close} />
      ) : asking && page.entity ? (
        <ApartDialog a={page.entity} b={asking} onClose={close} />
      ) : null}
    </Section>
  )
}

function Words({ page, at }: { page: Across; at: string | undefined }) {
  const queryClient = useQueryClient()
  const { shown, more } = useSome(page.words, PARTS_SHOWN)
  const withdraw = useMutation({
    ...withdrawSameAsMutation(),
    onSuccess: () => {
      toast.success("Taken back")
      return invalidateGraph(queryClient)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <div className="flex flex-col gap-1.5 border-t pt-3">
      <h3 className="text-base font-semibold">What you said</h3>
      <ul className="flex flex-col divide-y">
        {shown.map((w) => (
          <li key={w.id} className="flex items-start gap-3 py-2 first:pt-0">
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <span className="break-words">
                <EntityLink entity={w.a} at={at} /> in {w.a.case.title}{" "}
                {w.same ? "is the same as" : "is not the same as"}{" "}
                <EntityLink entity={w.b} at={at} /> in {w.b.case.title}
              </span>
              {w.note ? (
                <span className="break-words whitespace-pre-wrap text-text-secondary">
                  {w.note}
                </span>
              ) : null}
              {w.contradicted ? (
                <span className="text-sm text-text-secondary">
                  Both are still here, because another case ties them together.
                </span>
              ) : null}
              <span className="text-sm text-muted-foreground">
                <Time value={w.decided_at} />
              </span>
            </div>
            {at ? null : (
              <Button
                variant="ghost"
                size="sm"
                aria-label={`Take back: ${captionOf(w.a)} ${w.same ? "is" : "is not"} the same as ${captionOf(w.b)}`}
                disabled={withdraw.isPending}
                onClick={() => withdraw.mutate({ path: { word_id: w.id } })}
              >
                Take back
              </Button>
            )}
          </li>
        ))}
      </ul>
      {more}
    </div>
  )
}

function useStateSameAs(onDone: () => void) {
  const queryClient = useQueryClient()
  return useMutation({
    ...stateSameAsMutation(),
    onSuccess: () => {
      onDone()
      return invalidateGraph(queryClient)
    },
  })
}

function NoteField({
  value,
  onChange,
}: {
  value: string
  onChange: (value: string) => void
}) {
  const id = React.useId()
  return (
    <Field>
      <FieldLabel htmlFor={id}>Why (optional)</FieldLabel>
      <Textarea
        id={id}
        rows={2}
        maxLength={2000}
        value={value}
        onChange={(e) => onChange(e.target.value)}
      />
    </Field>
  )
}

function ApartDialog({
  a,
  b,
  onClose,
}: {
  a: AcrossEntity
  b: AcrossEntity
  onClose: () => void
}) {
  const [note, setNote] = React.useState("")
  const say = useStateSameAs(onClose)
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Not the same?</DialogTitle>
          <DialogDescription>
            {captionOf(b)} in {b.case.title} will no longer count as{" "}
            {captionOf(a)} in {a.case.title}, whatever they have in common. Both
            stay as they are, and you can take it back.
          </DialogDescription>
        </DialogHeader>
        <NoteField value={note} onChange={setNote} />
        {say.isError ? (
          <p className="text-destructive">{errorText(say.error)}</p>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button
            disabled={say.isPending}
            onClick={() =>
              say.mutate({
                body: { a: a.id, b: b.id, same: false, note: note.trim() },
              })
            }
          >
            They are not the same
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function SameDialog({ page, onClose }: { page: Across; onClose: () => void }) {
  const id = React.useId()
  const [draft, setDraft] = React.useState("")
  const [asked, setAsked] = React.useState("")
  const [picked, setPicked] = React.useState<SearchHit | null>(null)
  const [note, setNote] = React.useState("")
  const say = useStateSameAs(onClose)
  const entity = page.entity
  const found = useQuery({
    ...searchOptions({ query: { q: asked, kind: ["entity"], limit: 50 } }),
    enabled: asked.length > 0,
  })
  if (!entity) return null
  const here = new Set(page.entities.map((e) => e.id))
  const hits = (found.data?.items ?? [])
    .filter((h) => h.case_id !== entity.case.id && !here.has(h.id))
    .slice(0, HITS)
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Same as an entity of another case</DialogTitle>
          <DialogDescription>
            {captionOf(entity)} and the one you choose are then shown as one
            thing. Nothing is merged, and you can take it back.
          </DialogDescription>
        </DialogHeader>
        <form
          role="search"
          className="flex items-end gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            setAsked(draft.trim())
            setPicked(null)
          }}
        >
          <Field className="flex-1">
            <FieldLabel htmlFor={id}>Find it by name</FieldLabel>
            <Input
              id={id}
              type="search"
              maxLength={500}
              autoFocus
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
            />
          </Field>
          <Button type="submit" variant="outline" disabled={!draft.trim()}>
            Search
          </Button>
        </form>
        {found.isError ? (
          <p className="text-destructive">{errorMessage(found.error)}</p>
        ) : asked && found.isPending ? (
          <p className="text-muted-foreground">Searching…</p>
        ) : asked && !hits.length ? (
          <p className="text-muted-foreground">
            No other entity of another case matches. Search by whole words.
          </p>
        ) : hits.length ? (
          <ul aria-label="Entities found" className="flex flex-col gap-1">
            {hits.map((h) => (
              <li key={h.id}>
                <button
                  type="button"
                  aria-pressed={picked?.id === h.id}
                  onClick={() => setPicked(h)}
                  className={cn(
                    "flex w-full flex-col rounded-lg border px-3 py-2 text-left hover:bg-muted",
                    picked?.id === h.id && "border-primary bg-selection"
                  )}
                >
                  <span className="font-medium break-words">{h.title}</span>
                  <span className="text-sm text-muted-foreground">
                    {schemaLabel(h.entity_schema ?? "Entity")} in {h.case_title}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        ) : null}
        <NoteField value={note} onChange={setNote} />
        {say.isError ? (
          <p className="text-destructive">{errorText(say.error)}</p>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            Cancel
          </Button>
          <Button
            disabled={!picked || say.isPending}
            onClick={() => {
              if (picked)
                say.mutate({
                  body: {
                    a: entity.id,
                    b: picked.id,
                    same: true,
                    note: note.trim(),
                  },
                })
            }}
          >
            They are the same
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
