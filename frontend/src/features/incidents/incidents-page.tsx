import * as React from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import {
  ClockIcon,
  MapPinIcon,
  PlusIcon,
  TriangleAlertIcon,
} from "lucide-react"
import { toast } from "sonner"

import { ApiError, errorMessage } from "@/api/errors"
import {
  getIncidentOptions,
  listIncidentsOptions,
  removeIncidentMediaMutation,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  ConfirmedLocation,
  IncidentMedia,
  IncidentOut,
  IncidentSummary,
} from "@/api/gen/types.gen"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { GeolocateButton } from "@/features/geolocate/geolocate-button"
import { formatDistance } from "@/features/geolocate/model"
import { nearbyIncident } from "@/features/nearby/model"
import {
  Axis,
  Lane,
  Legend,
  MediaRow,
  ROW,
} from "@/features/timeline/media-row"
import { domainOf } from "@/features/timeline/model"
import { cn } from "@/lib/utils"
import { AddMediaDialog, NewIncidentDialog } from "./incident-dialogs"
import { IncidentMap } from "./incident-map"
import {
  apartText,
  mediaName,
  placesOf,
  placesText,
  statedLines,
  togetherText,
} from "./model"
import { keepIncident } from "./queries"
import { useMapConfig } from "@/features/map/use-map-config"

// MV-019: the images and videos of one event, each with its confirmed location and its time, on one
// map and one time axis. A number ties an item's marker to its row. Everything the map and the axis
// show is also in words.

const LINK = "text-accent-foreground underline-offset-4 hover:underline"

const isMissing = (error: unknown) =>
  error instanceof ApiError && error.status === 404

export function IncidentsPage({
  caseId,
  eventId,
}: {
  caseId: string
  eventId?: string
}) {
  const navigate = useNavigate()
  const incidents = useQuery(
    listIncidentsOptions({ path: { case_id: caseId } })
  )
  const [creating, setCreating] = React.useState(false)

  if (incidents.isPending) return <Skeleton className="h-64 w-full" />
  if (incidents.isError)
    return <p className="text-destructive">{errorMessage(incidents.error)}</p>

  const { items, total } = incidents.data
  const shown = eventId ?? items[0]?.entity_id
  return (
    <>
      {shown === undefined ? (
        <Notice
          title="No incidents yet"
          action={
            <Button onClick={() => setCreating(true)}>New incident</Button>
          }
        >
          Group the images and videos of one event to see where and when each
          was made, on one map and one timeline.
        </Notice>
      ) : (
        <div className="flex flex-col gap-6 lg:flex-row">
          <nav
            aria-label="Incidents"
            className="flex shrink-0 flex-col gap-3 lg:w-60"
          >
            <Button
              variant="outline"
              className="self-start"
              onClick={() => setCreating(true)}
            >
              <PlusIcon />
              New incident
            </Button>
            <ul className="flex max-h-60 flex-col gap-1 overflow-y-auto lg:max-h-[70svh]">
              {items.map((incident) => (
                <IncidentLink
                  key={incident.entity_id}
                  caseId={caseId}
                  incident={incident}
                  current={incident.entity_id === shown}
                />
              ))}
            </ul>
            {total > items.length ? (
              <p className="text-sm text-muted-foreground">
                {items.length} of {total} events. The others are in the graph.
              </p>
            ) : null}
          </nav>
          <IncidentView key={shown} caseId={caseId} eventId={shown} />
        </div>
      )}
      <NewIncidentDialog
        caseId={caseId}
        open={creating}
        onOpenChange={setCreating}
        onCreated={(incident) =>
          void navigate({
            to: "/cases/$caseId/incidents",
            params: { caseId },
            search: { event: incident.entity_id },
          })
        }
      />
    </>
  )
}

function Notice({
  title,
  action,
  children,
}: {
  title: string
  action?: React.ReactNode
  children: React.ReactNode
}) {
  return (
    <Empty className="border bg-card">
      <EmptyHeader>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{children}</EmptyDescription>
      </EmptyHeader>
      {action}
    </Empty>
  )
}

function IncidentLink({
  caseId,
  incident,
  current,
}: {
  caseId: string
  incident: IncidentSummary
  current: boolean
}) {
  const { media, located } = incident
  return (
    <li>
      <Link
        to="/cases/$caseId/incidents"
        params={{ caseId }}
        search={{ event: incident.entity_id }}
        aria-current={current ? "page" : undefined}
        className={cn(
          "flex flex-col rounded-lg px-3 py-2 hover:bg-secondary",
          current && "bg-accent font-semibold hover:bg-accent"
        )}
      >
        <span className="break-words">{incident.name}</span>
        <span className="text-sm font-normal text-muted-foreground">
          {media === 0
            ? "No media"
            : `${media} ${media === 1 ? "item" : "items"}, ${located} located`}
        </span>
      </Link>
    </li>
  )
}

function IncidentView({
  caseId,
  eventId,
}: {
  caseId: string
  eventId: string
}) {
  const incident = useQuery({
    ...getIncidentOptions({ path: { case_id: caseId, event_id: eventId } }),
    // The operator comes back here from confirming a location.
    refetchOnMount: "always",
  })
  const [adding, setAdding] = React.useState(false)
  if (incident.isPending) return <Skeleton className="h-96 min-w-0 flex-1" />
  if (incident.isError)
    return (
      <div className="min-w-0 flex-1">
        {isMissing(incident.error) ? (
          <Notice title="Incident not found">
            It may belong to another case, or everything it stated was
            retracted. Pick another one.
          </Notice>
        ) : (
          <p className="text-destructive">{errorMessage(incident.error)}</p>
        )}
      </div>
    )
  const data = incident.data
  return (
    <section
      aria-labelledby="incident-name"
      className="flex min-w-0 flex-1 flex-col gap-5"
    >
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex max-w-2xl min-w-0 flex-col gap-1">
          <h2 id="incident-name" className="text-lg font-semibold break-words">
            {data.name}
          </h2>
          {data.summary.map((text) => (
            <p key={text} className="break-words text-text-secondary">
              {text}
            </p>
          ))}
          {statedLines(data).map((line) => (
            <p key={line} className="text-sm text-muted-foreground">
              {line}
            </p>
          ))}
        </div>
        <div className="flex flex-wrap gap-2">
          <Link
            to="/cases/$caseId/graph"
            params={{ caseId }}
            search={{ root: data.entity_id }}
            className={cn(buttonVariants({ variant: "outline" }))}
          >
            Open in graph
          </Link>
          <Link
            to="/cases/$caseId/map/nearby"
            params={{ caseId }}
            search={nearbyIncident(data)}
            className={cn(buttonVariants({ variant: "outline" }))}
          >
            What else was here?
          </Link>
          <Button onClick={() => setAdding(true)}>Add media</Button>
        </div>
      </header>
      {data.media.length === 0 ? (
        <Notice title="No media in this incident">
          Add the images and videos that show it. Each keeps its own evidence,
          location and dates.
        </Notice>
      ) : (
        <IncidentMediaView caseId={caseId} incident={data} />
      )}
      {data.other_documents.length > 0 ? (
        <p className="text-sm text-muted-foreground">
          Also cited, without an image or video in this case:{" "}
          {data.other_documents.map((d, i) => (
            <React.Fragment key={d.entity_id}>
              {i > 0 ? ", " : ""}
              <Link
                to="/cases/$caseId/graph"
                params={{ caseId }}
                search={{ root: d.entity_id }}
                className={LINK}
              >
                {d.caption || d.schema}
              </Link>
            </React.Fragment>
          ))}
          .
        </p>
      ) : null}
      <AddMediaDialog
        caseId={caseId}
        incident={data}
        open={adding}
        onOpenChange={setAdding}
      />
    </section>
  )
}

function IncidentMediaView({
  caseId,
  incident,
}: {
  caseId: string
  incident: IncidentOut
}) {
  const { media, together } = incident
  const config = useMapConfig()
  const [selected, setSelected] = React.useState<string | null>(null)
  const [open, setOpen] = React.useState<Record<string, boolean>>({})
  const list = React.useRef<HTMLUListElement>(null)
  const places = React.useMemo(() => placesOf(media), [media])
  const domain = domainOf(media.map((m) => m.media))
  const times = togetherText(incident)

  const selectFromMap = React.useCallback((sha256: string) => {
    setSelected(sha256)
    list.current
      ?.querySelector(`[data-sha="${sha256}"]`)
      ?.scrollIntoView?.({ block: "nearest" })
  }, [])

  return (
    <>
      <ul aria-label="What they say together" className="flex flex-col gap-1.5">
        <li className="flex gap-2">
          <MapPinIcon
            aria-hidden="true"
            className="mt-0.5 size-4 shrink-0 text-muted-foreground"
          />
          {placesText(incident)}
        </li>
        {times ? (
          <li className="flex gap-2">
            <ClockIcon
              aria-hidden="true"
              className="mt-0.5 size-4 shrink-0 text-muted-foreground"
            />
            {times}
          </li>
        ) : null}
      </ul>

      {places.length > 0 ? (
        <div className="h-[22rem] overflow-hidden rounded-xl border bg-card">
          {config.data ? (
            <IncidentMap
              config={config.data}
              places={places}
              selected={selected}
              onSelect={selectFromMap}
            />
          ) : config.isError ? (
            <p className="p-4 text-base text-destructive">
              Couldn't load the map settings.
            </p>
          ) : (
            <Skeleton className="size-full" />
          )}
        </div>
      ) : null}

      <div className="rounded-xl border bg-card">
        <div className={cn(ROW, "items-end border-b px-5 py-3")}>
          <Legend />
          {domain ? <Axis domain={domain} /> : null}
        </div>
        <ul ref={list} aria-label="Media of the incident">
          {media.map((m, i) => {
            const sha = m.media.sha256
            return (
              <MediaRow
                key={sha}
                caseId={caseId}
                item={m.media}
                domain={domain}
                open={open[sha] ?? false}
                onToggle={() => setOpen((o) => ({ ...o, [sha]: !o[sha] }))}
                className={cn(selected === sha && "bg-selection")}
                lead={
                  <span
                    data-sha={sha}
                    className={cn(
                      "flex h-6 min-w-6 shrink-0 items-center justify-center rounded-full px-1 text-sm font-semibold tabular-nums",
                      m.locations.length > 0
                        ? "bg-success text-card"
                        : "bg-secondary text-secondary-foreground"
                    )}
                  >
                    {i + 1}
                  </span>
                }
              >
                <MediaDetails
                  caseId={caseId}
                  incident={incident}
                  item={m}
                  selected={selected === sha}
                  onSelect={() => setSelected(sha)}
                />
              </MediaRow>
            )
          })}
        </ul>
        {together && domain && together.best.length > 0 ? (
          <div className={cn(ROW, "items-center border-t px-5 py-2")}>
            <span className="text-sm font-medium md:pl-7">
              Possible for all of them
            </span>
            <Lane
              estimate={{ windows: together.best }}
              claims={[]}
              domain={domain}
            />
          </div>
        ) : null}
      </div>
    </>
  )
}

function MediaDetails({
  caseId,
  incident,
  item,
  selected,
  onSelect,
}: {
  caseId: string
  incident: IncidentOut
  item: IncidentMedia
  selected: boolean
  onSelect: () => void
}) {
  const queryClient = useQueryClient()
  const apart = apartText(item, incident.media)
  const { sha256 } = item.media
  const remove = useMutation({
    ...removeIncidentMediaMutation(),
    onSuccess: (changed) => {
      keepIncident(queryClient, changed)
      toast.success(`Removed ${mediaName(item)} from the incident`)
    },
    onError: (e) => toast.error(errorMessage(e)),
  })
  return (
    <div className="flex min-w-0 flex-col items-start gap-1.5 text-sm md:pl-7">
      {item.locations.map((location) => (
        <PlaceLine
          key={location.entity_id}
          caseId={caseId}
          sha256={sha256}
          location={location}
          selected={selected}
          onSelect={onSelect}
        />
      ))}
      {apart ? (
        <span className="flex gap-1.5 font-medium text-foreground">
          <TriangleAlertIcon
            aria-hidden="true"
            className="mt-0.5 size-3.5 shrink-0"
          />
          {apart}
        </span>
      ) : null}
      {item.locations.length === 0 ? (
        <span className="flex flex-wrap items-center gap-2">
          <span className="text-muted-foreground">No confirmed location</span>
          <GeolocateButton caseId={caseId} sha256={sha256} />
        </span>
      ) : null}
      <Button
        variant="ghost"
        size="sm"
        className="-ml-2.5"
        aria-label={`Remove ${mediaName(item)} from the incident`}
        disabled={remove.isPending}
        onClick={() =>
          remove.mutate({
            path: {
              case_id: caseId,
              event_id: incident.entity_id,
              sha256,
            },
          })
        }
      >
        Remove
      </Button>
    </div>
  )
}

function PlaceLine({
  caseId,
  sha256,
  location,
  selected,
  onSelect,
}: {
  caseId: string
  sha256: string
  location: ConfirmedLocation
  selected: boolean
  onSelect: () => void
}) {
  return (
    <span className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-0.5">
      <button
        type="button"
        aria-pressed={selected}
        title="Show on the map"
        onClick={onSelect}
        className="flex min-w-0 flex-col items-start rounded-sm text-left hover:underline"
      >
        <span className="font-medium break-words">
          {location.name || "Confirmed location"}
        </span>
        <span className="font-mono text-xs text-text-secondary tabular-nums">
          {location.latitude.toFixed(5)}, {location.longitude.toFixed(5)}
          {location.accuracy_m !== null
            ? `, good to ${formatDistance(location.accuracy_m)}`
            : ""}
        </span>
      </button>
      {location.investigation_id ? (
        <Link
          to="/cases/$caseId/geolocate/$investigationId"
          params={{ caseId, investigationId: location.investigation_id }}
          className={LINK}
        >
          Investigation
        </Link>
      ) : (
        <Link
          to="/cases/$caseId/graph"
          params={{ caseId }}
          search={{ root: location.entity_id }}
          className={LINK}
        >
          Graph
        </Link>
      )}
      {location.evidence_sha256 && location.evidence_sha256 !== sha256 ? (
        <EvidenceLink
          caseId={caseId}
          sha256={location.evidence_sha256}
          className={LINK}
        >
          Evidence
        </EvidenceLink>
      ) : null}
      {location.subject_sha256 !== sha256 ? (
        <span className="text-muted-foreground">
          Found from a frame or crop
        </span>
      ) : null}
    </span>
  )
}
