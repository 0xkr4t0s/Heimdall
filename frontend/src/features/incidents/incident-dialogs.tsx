import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"

import { ApiError, errorMessage } from "@/api/errors"
import {
  addIncidentMediaMutation,
  createIncidentMutation,
  getTimelineOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { IncidentOut } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Field,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Textarea } from "@/components/ui/textarea"
import { Thumbnail } from "@/features/timeline/media-row"
import { estimateText } from "@/features/timeline/model"
import { shortHash } from "@/lib/format"
import { keepIncident } from "./queries"

/** Above this many items the list gets a search field. */
const SEARCHABLE = 8

type DialogProps = {
  caseId: string
  open: boolean
  onOpenChange: (open: boolean) => void
}

export function NewIncidentDialog({
  caseId,
  open,
  onOpenChange,
  onCreated,
}: DialogProps & { onCreated: (incident: IncidentOut) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <NewIncidentForm
          caseId={caseId}
          onCreated={(incident) => {
            onOpenChange(false)
            onCreated(incident)
          }}
        />
      </DialogContent>
    </Dialog>
  )
}

// The forms live inside the dialog's content, so each opening starts empty.
function NewIncidentForm({
  caseId,
  onCreated,
}: {
  caseId: string
  onCreated: (incident: IncidentOut) => void
}) {
  const queryClient = useQueryClient()
  const [chosen, setChosen] = React.useState<string[]>([])
  const create = useMutation({
    ...createIncidentMutation(),
    onSuccess: (incident) => {
      keepIncident(queryClient, incident)
      onCreated(incident)
    },
  })
  const fieldErrors =
    create.error instanceof ApiError ? create.error.fieldErrors() : {}

  function onSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    create.mutate({
      path: { case_id: caseId },
      body: {
        name: String(form.get("name") ?? ""),
        summary: String(form.get("summary") ?? "") || null,
        media: chosen,
      },
    })
  }

  return (
    <form onSubmit={onSubmit} className="flex min-w-0 flex-col gap-5">
      <DialogHeader>
        <DialogTitle>New incident</DialogTitle>
        <DialogDescription>
          Groups the images and videos of one event, to compare where and when
          each was made. It becomes an event in the graph.
        </DialogDescription>
      </DialogHeader>
      <FieldGroup>
        <Field data-invalid={Boolean(fieldErrors.name)}>
          <FieldLabel htmlFor="incident-name">Name</FieldLabel>
          <Input
            id="incident-name"
            name="name"
            required
            maxLength={300}
            placeholder="Fire at the grain terminal"
            autoFocus
          />
          {fieldErrors.name ? (
            <FieldError>{fieldErrors.name}</FieldError>
          ) : null}
        </Field>
        <Field>
          <FieldLabel htmlFor="incident-summary">What happened</FieldLabel>
          <Textarea
            id="incident-summary"
            name="summary"
            rows={2}
            maxLength={5000}
          />
        </Field>
        <MediaPicker caseId={caseId} chosen={chosen} onChange={setChosen} />
      </FieldGroup>
      {create.isError && !fieldErrors.name ? (
        <p className="text-base text-destructive">
          {errorMessage(create.error)}
        </p>
      ) : null}
      <DialogFooter>
        <Button type="submit" disabled={create.isPending}>
          Create incident
        </Button>
      </DialogFooter>
    </form>
  )
}

export function AddMediaDialog({
  caseId,
  open,
  onOpenChange,
  incident,
}: DialogProps & { incident: IncidentOut }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <AddMediaForm
          caseId={caseId}
          incident={incident}
          onDone={() => onOpenChange(false)}
        />
      </DialogContent>
    </Dialog>
  )
}

function AddMediaForm({
  caseId,
  incident,
  onDone,
}: {
  caseId: string
  incident: IncidentOut
  onDone: () => void
}) {
  const queryClient = useQueryClient()
  const [chosen, setChosen] = React.useState<string[]>([])
  const add = useMutation({
    ...addIncidentMediaMutation(),
    onSuccess: (changed) => {
      keepIncident(queryClient, changed)
      onDone()
    },
  })
  return (
    <form
      className="flex min-w-0 flex-col gap-5"
      onSubmit={(event) => {
        event.preventDefault()
        add.mutate({
          path: { case_id: caseId, event_id: incident.entity_id },
          body: { media: chosen },
        })
      }}
    >
      <DialogHeader>
        <DialogTitle>Add media</DialogTitle>
        <DialogDescription>
          Images and videos of this case that show “{incident.name}”.
        </DialogDescription>
      </DialogHeader>
      <MediaPicker
        caseId={caseId}
        exclude={incident.media.map((m) => m.media.sha256)}
        chosen={chosen}
        onChange={setChosen}
      />
      {add.isError ? (
        <p className="text-base text-destructive">{errorMessage(add.error)}</p>
      ) : null}
      <DialogFooter>
        <Button type="submit" disabled={add.isPending || chosen.length === 0}>
          {chosen.length > 1 ? `Add ${chosen.length} items` : "Add"}
        </Button>
      </DialogFooter>
    </form>
  )
}

/** The case's images and videos, as the Timeline tab lists them. */
function MediaPicker({
  caseId,
  exclude = [],
  chosen,
  onChange,
}: {
  caseId: string
  exclude?: string[]
  chosen: string[]
  onChange: (chosen: string[]) => void
}) {
  const timeline = useQuery(getTimelineOptions({ path: { case_id: caseId } }))
  const [query, setQuery] = React.useState("")
  const items = (timeline.data?.items ?? []).filter(
    (i) => !exclude.includes(i.sha256)
  )
  const wanted = query.trim().toLowerCase()
  const shown = items.filter(
    (i) =>
      !wanted ||
      i.sha256.startsWith(wanted) ||
      [i.name, i.source_url].some((t) => t?.toLowerCase().includes(wanted))
  )
  return (
    <fieldset className="flex min-w-0 flex-col gap-2">
      <legend className="mb-2 text-base font-medium">Images and videos</legend>
      {timeline.isPending ? (
        <Skeleton className="h-24 w-full" />
      ) : timeline.isError ? (
        <p className="text-base text-destructive">
          {errorMessage(timeline.error)}
        </p>
      ) : items.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {exclude.length > 0
            ? "Every image and video of this case is already in the incident."
            : "This case has none yet. Upload them in the Evidence tab and add them later."}
        </p>
      ) : (
        <>
          {items.length > SEARCHABLE ? (
            <Input
              type="search"
              aria-label="Search the images and videos"
              placeholder="Name or web address"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              // Enter would submit the form.
              onKeyDown={(e) => e.key === "Enter" && e.preventDefault()}
            />
          ) : null}
          <ul className="max-h-72 overflow-y-auto rounded-lg border">
            {shown.map((item) => (
              <li key={item.sha256} className="border-b last:border-b-0">
                <label className="flex cursor-pointer items-center gap-3 px-3 py-2 has-checked:bg-selection">
                  <input
                    type="checkbox"
                    className="size-4 shrink-0 accent-primary"
                    checked={chosen.includes(item.sha256)}
                    onChange={(e) =>
                      onChange(
                        e.target.checked
                          ? [...chosen, item.sha256]
                          : chosen.filter((sha) => sha !== item.sha256)
                      )
                    }
                  />
                  <Thumbnail caseId={caseId} item={item} />
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate font-medium">
                      {item.name ?? shortHash(item.sha256)}
                    </span>
                    <span className="text-sm text-muted-foreground">
                      {estimateText(item.best)}
                    </span>
                  </span>
                </label>
              </li>
            ))}
            {shown.length === 0 ? (
              <li className="px-3 py-2 text-sm text-muted-foreground">
                Nothing matches.
              </li>
            ) : null}
          </ul>
        </>
      )}
    </fieldset>
  )
}
