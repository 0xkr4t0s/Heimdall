import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import { errorMessage } from "@/api/errors"
import {
  getCaseSanctionsOptions,
  getEntitySanctionsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type {
  SanctionsAdjustment,
  SanctionsDataset,
  SanctionsListing,
  SanctionsMatch,
} from "@/api/gen/types.gen"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
import { Time } from "@/components/time"

// INV-006: people and organisations of the case that may be on a sanctions list or politically
// exposed. The lists are in this deployment's database; a match is a hint with a score, never a fact
// in the graph.
export function CaseSanctions({ caseId }: { caseId: string }) {
  const screening = useQuery(
    getCaseSanctionsOptions({ path: { case_id: caseId } })
  )
  const data = screening.data
  if (screening.isError) {
    // Without this a failed screening would look like one that found nobody.
    return (
      <Alert variant="destructive" aria-labelledby="case-sanctions">
        <AlertTitle id="case-sanctions">
          The people and organisations of this case could not be screened
        </AlertTitle>
        <AlertDescription>{errorMessage(screening.error)}</AlertDescription>
      </Alert>
    )
  }
  if (!data?.datasets.length) return null
  if (!data.items.length && data.screened >= data.total) return null
  return (
    <Alert
      className="border-accent-foreground/30"
      aria-labelledby="case-sanctions"
    >
      <AlertTitle id="case-sanctions">
        {data.items.length === 0
          ? "No match in the sanctions and PEP lists so far"
          : data.items.length === 1
            ? "1 entity may be on a sanctions or PEP list"
            : `${data.items.length} entities may be on a sanctions or PEP list`}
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
              {matches[0].caption}, {topicList(matches[0].topics)}, score{" "}
              {matches[0].score.toFixed(2)}
              {total > 1 ? ` and ${total - 1} more` : null}
            </li>
          ))}
        </ul>
        {data.screened < data.total ? (
          <p>
            Only the {data.screened} people and organisations changed last were
            screened, of {data.total}.
          </p>
        ) : null}
      </AlertDescription>
    </Alert>
  )
}

// For the entity side panel. Nothing is shown for things that aren't people or organisations.
export function EntitySanctions({ entityId }: { entityId: string }) {
  const screening = useQuery(
    getEntitySanctionsOptions({ path: { entity_id: entityId } })
  )
  const data = screening.data
  if (data ? !data.screened : !screening.isError) return null
  return (
    <section className="flex flex-col gap-2" aria-label="Sanctions and PEP">
      <h3 className="text-base font-semibold">Sanctions and PEP</h3>
      {!data ? (
        <p className="text-base text-destructive">
          {errorMessage(screening.error)}
        </p>
      ) : data.datasets.length === 0 ? (
        <p className="text-base text-muted-foreground">
          Not screened: no list is loaded. Load them with{" "}
          <code className="font-mono text-xs">
            heimdall datasets refresh opensanctions
          </code>
          .
        </p>
      ) : (
        <>
          {data.matches.length ? (
            <ul className="flex flex-col gap-3">
              {data.matches.map((match) => (
                <MatchItem key={match.id} match={match} />
              ))}
            </ul>
          ) : (
            <p className="text-base">No match in the loaded lists.</p>
          )}
          {data.total > data.matches.length ? (
            <p className="text-xs text-muted-foreground">
              The best {data.matches.length} of {data.total} matches.
            </p>
          ) : null}
          {data.cut_short ? (
            <p className="text-xs text-muted-foreground">
              Too many listed names are similar to compare them all. A birth
              date or a full name narrows it down.
            </p>
          ) : null}
          <Datasets datasets={data.datasets} />
        </>
      )}
    </section>
  )
}

function MatchItem({ match }: { match: SanctionsMatch }) {
  const facts = [
    match.birth_dates.length ? `born ${match.birth_dates.join(" or ")}` : null,
    match.countries.length ? match.countries.join(", ").toUpperCase() : null,
  ].filter(Boolean)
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
      {match.topics.length ? (
        <div className="flex flex-wrap gap-1">
          {match.topics.map((topic) => (
            <Badge key={topic} variant="secondary">
              {topicLabel(topic)}
            </Badge>
          ))}
        </div>
      ) : null}
      {facts.length ? <p className="text-base">{facts.join(" · ")}</p> : null}
      {match.positions.length ? (
        <p className="text-base break-words">{match.positions.join(" · ")}</p>
      ) : null}
      <p className="text-xs text-muted-foreground">{reasons(match)}</p>
      {match.listings.length ? (
        <ul className="flex flex-col gap-1 text-xs">
          {match.listings.map((listing, i) => (
            <li key={i}>
              <ListingLine listing={listing} />
            </li>
          ))}
        </ul>
      ) : null}
    </li>
  )
}

function ListingLine({ listing }: { listing: SanctionsListing }) {
  const dates = [
    listing.start_date ? `since ${listing.start_date}` : null,
    listing.end_date ? `until ${listing.end_date}` : null,
  ].filter(Boolean)
  return (
    <>
      <span title={listing.reason ?? undefined}>
        {[listing.authority ?? "Unnamed authority", listing.program, ...dates]
          .filter(Boolean)
          .join(", ")}
      </span>
      {listing.source_url ? (
        <>
          {" "}
          <a
            href={listing.source_url}
            target="_blank"
            rel="noreferrer noopener"
            className="text-accent-foreground hover:underline"
          >
            source
          </a>
        </>
      ) : null}
    </>
  )
}

function Datasets({ datasets }: { datasets: SanctionsDataset[] }) {
  return (
    <ul className="flex flex-col gap-0.5 text-xs text-muted-foreground">
      {datasets.map((d) => (
        <li key={d.name}>
          {d.title}, loaded <Time value={d.loaded_at} />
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

/** Why the score is what it is, in one line. */
function reasons(match: SanctionsMatch): string {
  return [
    match.identifiers.length
      ? `same identifier ${match.identifiers.join(", ")}`
      : null,
    match.name ? `${match.name.name} ~ ${match.name.listed}` : null,
    ...match.adjustments.map(adjustmentLabel),
  ]
    .filter(Boolean)
    .join(" · ")
}

const ASPECTS: Record<SanctionsAdjustment["aspect"], string> = {
  birth_date: "birth date",
  country: "country",
  gender: "gender",
  number: "number in the name",
  lei: "LEI",
}

function adjustmentLabel({ aspect, agrees }: SanctionsAdjustment): string {
  return `${ASPECTS[aspect]} ${agrees ? "fits" : "differs"}`
}

// FollowTheMoney's risk topics; one that isn't here is shown as it is.
const TOPICS: Record<string, string> = {
  sanction: "sanctioned",
  "sanction.linked": "linked to a sanctioned entity",
  "sanction.counter": "counter-sanctioned",
  "role.pep": "politically exposed",
  "role.rca": "close to a politically exposed person",
  "role.oligarch": "oligarch",
  "asset.frozen": "assets frozen",
  "export.control": "export controls",
  "export.control.linked": "linked to export controls",
  "export.risk": "trade risk",
  debarment: "debarred",
  wanted: "wanted",
  crime: "crime",
  "crime.terror": "terrorism",
  "crime.war": "war crimes",
  "corp.disqual": "disqualified director",
  "reg.action": "regulator action",
  "reg.warn": "regulator warning",
  poi: "person of interest",
}

function topicLabel(topic: string): string {
  return TOPICS[topic] ?? topic
}

function topicList(topics: string[]): string {
  return topics.length ? topics.map(topicLabel).join(", ") : "listed"
}
