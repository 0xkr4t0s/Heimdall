import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import {
  ExpandIcon,
  LayersIcon,
  PlayIcon,
  Share2Icon,
  XIcon,
} from "lucide-react"

import { errorMessage } from "@/api/errors"
import { getEntityOptions } from "@/api/gen/@tanstack/react-query.gen"
import type { PivotOut, StatementOut } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Time } from "@/components/time"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { EvidenceLink } from "@/features/evidence/evidence-link"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { usePaletteSelection } from "@/features/command-palette/selection"
import {
  ConnectEntity,
  SearchesFromHere,
} from "@/features/connections/connect-entity"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import { EntityCrossCaseLinks } from "@/features/entities/cross-case-matches"
import { EntityResolution } from "@/features/entities/entity-resolution"
import { EntityReference } from "@/features/entities/reference-shelf"
import { EntitySanctions } from "@/features/entities/sanctions"
import { propLabel, schemaLabel } from "./model"
import { EntityRecipes } from "@/features/recipes/entity-recipes"
import { LastRunLine, runText } from "@/features/jobs/last-run"
import {
  pivotBlocked,
  pivotsOptions,
  pivotValue,
  useRunPivot,
} from "./use-run-pivot"

// GRAPH-002/007: one entity's values, every statement with where it came from, and the tools that
// can take it as input, each one click away.
export function EntityPanel({
  caseId,
  entityId,
  noisyActions,
  sourceTitle,
  captionOf,
  onOpen,
  onJobStarted,
  onExpand,
  onConnect,
  onFocus,
  onClose,
}: {
  caseId: string
  entityId: string
  noisyActions: boolean
  sourceTitle: (source: string) => string
  captionOf: (entityId: string) => string | undefined
  onOpen: (entityId: string) => void
  onJobStarted: (jobId: string) => void
  /** Only where there is a graph to expand in. */
  onExpand?: () => void
  /** Only where the other end of a connection can be picked on screen (GRAPH-012). */
  onConnect?: () => void
  onFocus: () => void
  onClose: () => void
}) {
  const entity = useQuery(getEntityOptions({ path: { entity_id: entityId } }))
  // A link can name an entity of another case (?root=): show it as such, and offer no pivots,
  // which would run in this case.
  const elsewhere = entity.data !== undefined && entity.data.case_id !== caseId
  const pivots = useQuery({
    ...pivotsOptions(entityId),
    enabled: entity.data?.case_id === caseId,
  })
  // The command palette offers the same pivots while this entity is open (UI-004).
  usePaletteSelection({
    caseId,
    entityId,
    caption:
      entity.data && !elsewhere
        ? entity.data.caption || schemaLabel(entity.data.schema)
        : undefined,
    onJobStarted,
  })

  return (
    <aside
      aria-label="Selected entity"
      className="flex min-w-0 flex-col gap-5 rounded-xl border bg-card p-5"
    >
      <div className="flex items-start gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          {entity.data ? (
            <>
              <h2 className="text-lg font-semibold break-words">
                {entity.data.caption || schemaLabel(entity.data.schema)}
              </h2>
              <p className="text-sm text-muted-foreground">
                {schemaLabel(entity.data.schema)}
              </p>
            </>
          ) : (
            <Skeleton className="h-7 w-48" />
          )}
        </div>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Close entity"
          onClick={onClose}
        >
          <XIcon />
        </Button>
      </div>
      {elsewhere ? null : (
        <div className="flex flex-wrap gap-2">
          {onExpand ? (
            <Button variant="outline" size="sm" onClick={onExpand}>
              <ExpandIcon />
              Expand neighbours
            </Button>
          ) : null}
          <Button variant="outline" size="sm" onClick={onFocus}>
            <Share2Icon />
            {onExpand ? "Show only its network" : "Show in the graph"}
          </Button>
          <Link
            to="/entities/$entityId"
            params={{ entityId }}
            className={cn(buttonVariants({ variant: "outline", size: "sm" }))}
          >
            <LayersIcon />
            See across cases
          </Link>
          {entity.data ? (
            <ConnectEntity
              caseId={caseId}
              entityId={entity.data.id}
              schema={entity.data.schema}
              onConnect={onConnect}
            />
          ) : null}
          <AddToDossier
            caseId={caseId}
            block={{ kind: "entity", entity: entityId }}
          />
        </div>
      )}
      {entity.isError ? (
        <p className="text-destructive">{errorMessage(entity.error)}</p>
      ) : elsewhere ? (
        <p className="text-muted-foreground">
          This entity belongs to another case.
        </p>
      ) : entity.data ? (
        <>
          <Properties
            properties={entity.data.properties}
            references={
              new Set(
                entity.data.statements
                  .filter((st) => st.prop_type === "entity")
                  .map((st) => st.prop)
              )
            }
            captionOf={captionOf}
            onOpen={onOpen}
          />
          <EntityCrossCaseLinks entityId={entityId} />
          <EntitySanctions entityId={entityId} />
          <EntityReference
            caseId={caseId}
            entityId={entityId}
            onOpen={onOpen}
          />
          <EntityRecipes
            caseId={caseId}
            entityId={entityId}
            onJobStarted={onJobStarted}
          />
          <SearchesFromHere
            caseId={caseId}
            entityId={entityId}
            schema={entity.data.schema}
          />
          <Pivots
            caseId={caseId}
            pivots={pivots.data}
            loading={pivots.isPending}
            error={pivots.isError ? errorMessage(pivots.error) : null}
            noisyActions={noisyActions}
            onJobStarted={onJobStarted}
          />
          <Statements
            caseId={caseId}
            statements={entity.data.statements}
            sourceTitle={sourceTitle}
            captionOf={captionOf}
            onOpen={onOpen}
          />
          <EntityResolution entity={entity.data} onOpen={onOpen} />
        </>
      ) : (
        <Skeleton className="h-40 w-full" />
      )}
    </aside>
  )
}

function Properties({
  properties,
  references,
  captionOf,
  onOpen,
}: {
  properties: Record<string, string[]>
  references: Set<string>
  captionOf: (entityId: string) => string | undefined
  onOpen: (entityId: string) => void
}) {
  const entries = Object.entries(properties)
  if (entries.length === 0) return null
  return (
    <dl className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-3 gap-y-1.5 text-base">
      {entries.map(([prop, values]) => (
        <div key={prop} className="contents">
          <dt className="text-muted-foreground">{propLabel(prop)}</dt>
          <dd className="flex min-w-0 flex-wrap gap-x-2 break-words">
            {references.has(prop)
              ? values.map((id) => (
                  <EntityLink
                    key={id}
                    id={id}
                    captionOf={captionOf}
                    onOpen={onOpen}
                  />
                ))
              : values.join(", ")}
          </dd>
        </div>
      ))}
    </dl>
  )
}

// A property that names another entity opens that entity, by its caption when it's on screen.
function EntityLink({
  id,
  captionOf,
  onOpen,
}: {
  id: string
  captionOf: (entityId: string) => string | undefined
  onOpen: (entityId: string) => void
}) {
  return (
    <button
      type="button"
      onClick={() => onOpen(id)}
      className="text-left text-accent-foreground hover:underline"
    >
      {captionOf(id) ?? "Linked entity"}
    </button>
  )
}

export function Pivots({
  caseId,
  pivots,
  loading,
  error,
  noisyActions,
  onJobStarted,
}: {
  caseId: string
  pivots: PivotOut[] | undefined
  loading: boolean
  error: string | null
  noisyActions: boolean
  onJobStarted: (jobId: string) => void
}) {
  const run = useRunPivot(onJobStarted)

  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-base font-semibold">Pivots</h3>
      {loading ? (
        <Skeleton className="h-16 w-full" />
      ) : error ? (
        <p className="text-base text-destructive">{error}</p>
      ) : !pivots?.length ? (
        <p className="text-base text-muted-foreground">
          No tool takes this entity as input yet.
        </p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {pivots.map((p) => {
            const blocked = pivotBlocked(p, noisyActions)
            const pending =
              run.isPending &&
              run.variables?.body.adapters[0] === p.adapter &&
              JSON.stringify(run.variables.body.input) ===
                JSON.stringify(p.input)
            return (
              <li
                key={`${p.adapter}:${p.kind}:${p.value}`}
                className="flex items-center gap-3 rounded-lg border px-3 py-2"
              >
                <div className="flex min-w-0 flex-1 flex-col">
                  <span className="text-base font-medium">{p.title}</span>
                  <span
                    className="truncate font-mono text-xs text-muted-foreground"
                    title={p.value}
                  >
                    {pivotValue(p)}
                  </span>
                  {blocked ? (
                    <span className="text-xs text-muted-foreground">
                      Off: {blocked}
                    </span>
                  ) : null}
                  {p.last_run ? (
                    <LastRunLine
                      caseId={caseId}
                      of={`${p.title} on ${p.value}`}
                      jobId={p.last_run.job_id}
                      at={p.last_run.created_at}
                      ended={runText(p.last_run)}
                    />
                  ) : null}
                </div>
                <Button
                  size="sm"
                  variant="outline"
                  aria-label={`Run ${p.title} on ${p.value}`}
                  disabled={blocked !== null || run.isPending}
                  onClick={() => void run.run(caseId, p)}
                >
                  {pending ? <Spinner /> : <PlayIcon />}
                  Run
                </Button>
              </li>
            )
          })}
        </ul>
      )}
    </section>
  )
}

/** The file an entity the operator added stands for: its hash is the evidence (GEO-030). */
const ownFile = (st: StatementOut): string | null =>
  st.origin === "operator" &&
  st.prop === "contentHash" &&
  /^[0-9a-f]{64}$/.test(st.value)
    ? st.value
    : null

function Statements({
  caseId,
  statements,
  sourceTitle,
  captionOf,
  onOpen,
}: {
  caseId: string
  statements: StatementOut[]
  sourceTitle: (source: string) => string
  captionOf: (entityId: string) => string | undefined
  onOpen: (entityId: string) => void
}) {
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-base font-semibold">
        Statements{" "}
        <span className="font-normal text-muted-foreground">
          {statements.length}
        </span>
      </h3>
      <ul className="flex flex-col divide-y rounded-lg border">
        {statements.map((st) => {
          const proposal = st.ai_status === "proposed"
          const rejected = st.ai_status === "rejected"
          const evidence = st.evidence_sha256 ?? ownFile(st)
          return (
            <li
              key={st.id}
              className={cn(
                "flex flex-col gap-1 px-3 py-2 text-base",
                proposal && "bg-ai-muted/50"
              )}
            >
              <div className="flex flex-wrap items-baseline gap-x-2">
                <span className="text-muted-foreground">
                  {propLabel(st.prop)}
                </span>
                <span
                  className={cn(
                    "min-w-0 break-words",
                    rejected && "text-muted-foreground line-through"
                  )}
                >
                  {st.prop_type === "entity" ? (
                    <EntityLink
                      id={st.value}
                      captionOf={captionOf}
                      onOpen={onOpen}
                    />
                  ) : (
                    st.value
                  )}
                </span>
                {st.ai_status ? (
                  <StateMark
                    state={
                      proposal
                        ? "not_checked"
                        : rejected
                          ? "ruled_out"
                          : "checked"
                    }
                  />
                ) : null}
              </div>
              <div className="flex flex-wrap gap-x-3 text-xs text-muted-foreground">
                <span>
                  {st.ai_status ? "AI, " : null}
                  {sourceTitle(st.adapter ?? st.origin)}
                </span>
                <span>confidence {Math.round(st.confidence * 100)}%</span>
                <span>
                  seen <Time value={st.last_seen} />
                </span>
                {evidence ? (
                  <EvidenceLink
                    caseId={caseId}
                    sha256={evidence}
                    className="font-mono text-accent-foreground hover:underline"
                  >
                    evidence {shortHash(evidence)}
                  </EvidenceLink>
                ) : null}
              </div>
            </li>
          )
        })}
      </ul>
    </section>
  )
}
