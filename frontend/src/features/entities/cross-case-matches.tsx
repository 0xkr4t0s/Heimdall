import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"

import {
  listCrossCaseMatchesOptions,
  listEntityCrossCaseMatchesOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CrossCaseLink } from "@/api/gen/types.gen"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"

// GRAPH-006: entities of this case that are the same thing (same strong identifier, or same email
// for people and organisations) as an entity of another case. Cases stay apart; the match is a link.
export function CrossCaseMatches({ caseId }: { caseId: string }) {
  const matches = useQuery(
    listCrossCaseMatchesOptions({ path: { case_id: caseId } })
  )
  const items = matches.data?.items ?? []
  if (!items.length) return null
  return (
    <Alert className="border-accent-foreground/30" aria-labelledby="cross-case">
      <AlertTitle id="cross-case">
        {items.length === 1
          ? "1 entity is also in another case"
          : `${items.length} entities are also in other cases`}
      </AlertTitle>
      <AlertDescription>
        <ul className="flex flex-col gap-1">
          {items.map((item) => (
            <li key={item.entity.id}>
              <Link
                to="/cases/$caseId/graph"
                params={{ caseId }}
                search={{ root: item.entity.id }}
                className="font-medium text-foreground hover:underline"
              >
                {item.entity.caption || item.entity.schema}
              </Link>{" "}
              <span>in </span>
              <Links links={item.matches} />
            </li>
          ))}
        </ul>
        {matches.data?.truncated ? (
          <p>Only the first matches are listed.</p>
        ) : null}
      </AlertDescription>
    </Alert>
  )
}

// For the entity side panel: where else this entity turns up.
export function EntityCrossCaseLinks({ entityId }: { entityId: string }) {
  const matches = useQuery(
    listEntityCrossCaseMatchesOptions({ path: { entity_id: entityId } })
  )
  const items = matches.data?.items ?? []
  if (!items.length) return null
  return (
    <section className="flex flex-col gap-2" aria-label="In other cases">
      <h3 className="text-sm font-semibold">In other cases</h3>
      <ul className="flex flex-col gap-1 text-sm">
        {items.map((link) => (
          <li key={link.entity.id}>
            <CaseLink link={link} />{" "}
            <span className="text-[12px] text-muted-foreground">
              {link.reason}
            </span>
          </li>
        ))}
      </ul>
      {matches.data?.truncated ? (
        <p className="text-[12px] text-muted-foreground">
          Only the first matches are listed.
        </p>
      ) : null}
    </section>
  )
}

function Links({ links }: { links: CrossCaseLink[] }) {
  return (
    <>
      {links.map((link, i) => (
        <span key={link.entity.id}>
          {i ? ", " : null}
          <CaseLink link={link} />
        </span>
      ))}
    </>
  )
}

function CaseLink({ link }: { link: CrossCaseLink }) {
  return (
    <Link
      to="/cases/$caseId/graph"
      params={{ caseId: link.case_id }}
      search={{ root: link.entity.id }}
      title={`${link.entity.caption} (${link.reason})`}
      className="text-accent-foreground hover:underline"
    >
      {link.case_title}
    </Link>
  )
}
