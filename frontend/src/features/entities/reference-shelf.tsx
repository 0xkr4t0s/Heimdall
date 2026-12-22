import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { FolderInputIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import {
  addReferenceRecordMutation,
  getCaseReferenceOptions,
  getEntityReferenceOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  ReferenceAddedOut,
  ReferenceDataset,
  ReferenceLink,
  ReferenceMatch,
} from "@/api/gen/types.gen"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { schemaLabel } from "@/features/graph/model"

import { invalidateGraph } from "./invalidate"
import { reasons } from "./match-reasons"

// INV-011: people and organisations of the case that public datasets kept in this deployment, such as
// the ICIJ Offshore Leaks, may hold. A match is a hint with a score. It enters the case only when the
// operator adds it, as an import that can be undone.
export function CaseReference({ caseId }: { caseId: string }) {
  const search = useQuery(
    getCaseReferenceOptions({ path: { case_id: caseId } })
  )
  const data = search.data
  if (search.isError) {
    return (
      <Alert variant="destructive" aria-labelledby="case-reference">
        <AlertTitle id="case-reference">
          The reference datasets could not be searched for this case
        </AlertTitle>
        <AlertDescription>{errorMessage(search.error)}</AlertDescription>
      </Alert>
    )
  }
  if (!data?.datasets.length) return null
  if (!data.items.length && data.searched >= data.total) return null
  const titles = data.datasets.map((d) => d.title).join(", ")
  return (
    <Alert
      className="border-accent-foreground/30"
      aria-labelledby="case-reference"
    >
      <AlertTitle id="case-reference">
        {data.items.length === 0
          ? `No match in ${titles} so far`
          : data.items.length === 1
            ? `1 entity may be in ${titles}`
            : `${data.items.length} entities may be in ${titles}`}
      </AlertTitle>
      <AlertDescription>
        <ul className="flex flex-col gap-1">
          {data.items.map(({ entity, matches, total }) => (
            <li key={entity.id}>
              <Link
                to="/cases/$caseId/graph"
                params={{ caseId }}
                search={{ root: entity.id }}
                className="font-medium text-foreground hover:underline"
              >
                {entity.caption || entity.schema}
              </Link>
              {": "}
              {matches[0].caption}, score {matches[0].score.toFixed(2)}
              {total > 1 ? ` and ${total - 1} more` : null}
            </li>
          ))}
        </ul>
        {data.searched < data.total ? (
          <p>
            Only the {data.searched} people and organisations changed last were
            looked for, of {data.total}.
          </p>
        ) : null}
      </AlertDescription>
    </Alert>
  )
}

// For the entity side panel. Nothing is shown for things that aren't people or organisations.
export function EntityReference({
  caseId,
  entityId,
  onOpen,
}: {
  caseId: string
  entityId: string
  onOpen: (entityId: string) => void
}) {
  const search = useQuery(
    getEntityReferenceOptions({ path: { entity_id: entityId } })
  )
  const data = search.data
  if (data ? !data.searched : !search.isError) return null
  return (
    <section className="flex flex-col gap-2" aria-label="Reference datasets">
      <h3 className="text-base font-semibold">Reference datasets</h3>
      {!data ? (
        <p className="text-base text-destructive">
          {errorMessage(search.error)}
        </p>
      ) : data.datasets.length === 0 ? (
        <p className="text-base text-muted-foreground">
          Not searched: no dataset is loaded. Load the ICIJ Offshore Leaks with{" "}
          <code className="font-mono text-xs">
            heimdall datasets refresh reference
          </code>
          .
        </p>
      ) : (
        <>
          {data.matches.length ? (
            <ul className="flex flex-col gap-3">
              {data.matches.map((match) => (
                <MatchItem
                  key={`${match.dataset} ${match.id}`}
                  caseId={caseId}
                  entityId={entityId}
                  match={match}
                  title={
                    data.datasets.find((d) => d.name === match.dataset)
                      ?.title ?? match.dataset
                  }
                  onOpen={onOpen}
                />
              ))}
            </ul>
          ) : (
            <p className="text-base">No match in the loaded datasets.</p>
          )}
          {data.total > data.matches.length ? (
            <p className="text-xs text-muted-foreground">
              The best {data.matches.length} of {data.total} matches.
            </p>
          ) : null}
          {data.cut_short ? (
            <p className="text-xs text-muted-foreground">
              Too many names are similar to compare them all. A full name or a
              country narrows it down.
            </p>
          ) : null}
          <Datasets datasets={data.datasets} />
        </>
      )}
    </section>
  )
}

function MatchItem({
  caseId,
  entityId,
  match,
  title,
  onOpen,
}: {
  caseId: string
  entityId: string
  match: ReferenceMatch
  title: string
  onOpen: (entityId: string) => void
}) {
  const queryClient = useQueryClient()
  const add = useMutation({
    ...addReferenceRecordMutation(),
    onSuccess: () => void invalidateGraph(queryClient),
  })
  const inCase = match.in_case
  return (
    <li className="flex flex-col gap-1 rounded-lg border px-3 py-2 text-base">
      <div className="flex items-baseline gap-2">
        <span className="min-w-0 flex-1 font-medium break-words">
          {match.caption}
        </span>
        <span className="text-xs whitespace-nowrap text-muted-foreground">
          score {match.score.toFixed(2)}
        </span>
      </div>
      <p>{facts(match)}</p>
      <p className="text-xs text-muted-foreground">
        {(match.properties.publisher ?? [title]).join(", ")}
        {match.source_url ? (
          <>
            {" · "}
            <SourceLink href={match.source_url}>record</SourceLink>
          </>
        ) : null}
      </p>
      <p className="text-xs text-muted-foreground">{reasons(match)}</p>
      {match.links.length ? (
        <ul className="flex flex-col gap-1 text-xs" aria-label="Links">
          {match.links.map((link, i) => (
            <li key={i} className="break-words">
              <LinkLine link={link} />
            </li>
          ))}
        </ul>
      ) : null}
      {match.links_total > match.links.length ? (
        <p className="text-xs text-muted-foreground">
          The first {match.links.length} of {match.links_total} links.
        </p>
      ) : null}
      <div className="flex flex-wrap items-center gap-2 pt-1">
        {inCase && inCase !== entityId ? (
          <Button variant="outline" size="sm" onClick={() => onOpen(inCase)}>
            Open in this case
          </Button>
        ) : null}
        <Button
          variant="outline"
          size="sm"
          disabled={add.isPending}
          onClick={() =>
            add.mutate({
              path: { case_id: caseId },
              body: { dataset: match.dataset, record: match.id },
            })
          }
        >
          {add.isPending ? <Spinner /> : <FolderInputIcon />}
          {inCase ? "Add its links again" : "Add to case"}
        </Button>
        {inCase === entityId ? (
          <span className="text-xs text-muted-foreground">
            This entity holds the record.
          </span>
        ) : null}
      </div>
      {add.data ? (
        <p role="status" className="text-xs">
          {addedLine(add.data)}
        </p>
      ) : null}
      {add.isError ? (
        <p role="alert" className="text-xs text-destructive">
          {errorMessage(add.error)}
        </p>
      ) : null}
    </li>
  )
}

/** What kind of thing the record is and the facts that tell two of one name apart. */
function facts({ schema, properties }: ReferenceMatch): string {
  const all = (prop: string) => properties[prop] ?? []
  const places = [...new Set([...all("jurisdiction"), ...all("country")])]
  const span = (label: string, dates: string[]) =>
    dates.length ? `${label} ${dates.join(" or ")}` : null
  return [
    schema === "LegalEntity" ? "Person or organisation" : schemaLabel(schema),
    places.length ? places.join(", ").toUpperCase() : null,
    span("born", all("birthDate")),
    span("incorporated", all("incorporationDate")),
    span("dissolved", all("dissolutionDate")),
    ...all("status"),
    ...all("address"),
  ]
    .filter(Boolean)
    .join(" · ")
}

function LinkLine({ link }: { link: ReferenceLink }) {
  const dates = [
    link.start_date ? `since ${link.start_date}` : null,
    link.end_date ? `until ${link.end_date}` : null,
  ].filter(Boolean)
  const others = link.others.map((other, i) => (
    <span key={other.id}>
      {i ? ", " : null}
      {other.source_url ? (
        <SourceLink href={other.source_url}>
          {other.caption || other.id}
        </SourceLink>
      ) : (
        other.caption || other.id
      )}
    </span>
  ))
  return (
    <>
      {link.outgoing ? (
        <>
          {link.label} {others}
        </>
      ) : (
        <>
          {others}
          {others.length ? ": " : null}
          {link.label} this
        </>
      )}
      {dates.length ? `, ${dates.join(", ")}` : null}
    </>
  )
}

function SourceLink({ href, children }: { href: string; children: string }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer noopener"
      className="text-accent-foreground hover:underline"
    >
      {children}
    </a>
  )
}

function addedLine(added: ReferenceAddedOut): string {
  const links = added.links === 1 ? "1 link" : `${added.links} links`
  return [
    `Added with ${links}.`,
    added.links_left_out ? `${added.links_left_out} links left out.` : null,
    added.suggested
      ? "See the merge suggestions on the case overview if it is the same one."
      : null,
  ]
    .filter(Boolean)
    .join(" ")
}

function Datasets({ datasets }: { datasets: ReferenceDataset[] }) {
  return (
    <ul className="flex flex-col gap-0.5 text-xs text-muted-foreground">
      {datasets.map((d) => (
        <li key={d.name}>
          {d.title}
          {d.publisher ? `, ${d.publisher}` : null}
          {d.published_on ? `, edition of ${d.published_on}` : null}
          {d.last_error ? (
            <span className="text-destructive">
              . The last update failed: {d.last_error}
            </span>
          ) : null}
        </li>
      ))}
    </ul>
  )
}
