import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { ExpandIcon, PlayIcon, Share2Icon, XIcon } from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  createJobMutation,
  getEntityOptions,
  listJobsQueryKey,
  listPivotsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { PivotOut, StatementOut } from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { EntityCrossCaseLinks } from "@/features/entities/cross-case-matches"
import { EntityResolution } from "@/features/entities/entity-resolution"
import { propLabel, schemaLabel } from "./model"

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
  onExpand: () => void
  onFocus: () => void
  onClose: () => void
}) {
  const entity = useQuery(getEntityOptions({ path: { entity_id: entityId } }))
  // A link can name an entity of another case (?root=): show it as such, and offer no pivots,
  // which would run in this case.
  const elsewhere = entity.data !== undefined && entity.data.case_id !== caseId
  const pivots = useQuery({
    ...listPivotsOptions({ path: { entity_id: entityId } }),
    enabled: entity.data?.case_id === caseId,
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
              <p className="text-[13px] text-muted-foreground">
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
          <Button variant="outline" size="sm" onClick={onExpand}>
            <ExpandIcon />
            Expand neighbours
          </Button>
          <Button variant="outline" size="sm" onClick={onFocus}>
            <Share2Icon />
            Show only its network
          </Button>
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
    <dl className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)] gap-x-3 gap-y-1.5 text-sm">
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

function Pivots({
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
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const run = useMutation({
    ...createJobMutation(),
    onSuccess: (job, vars) => {
      onJobStarted(job.job_id)
      void queryClient.invalidateQueries({
        queryKey: listJobsQueryKey({ path: { case_id: caseId } }),
      })
      const title =
        pivots?.find((p) => p.adapter === vars.body.adapters[0])?.title ?? "Job"
      toast.success(`Started ${title}`, {
        action: {
          label: "Open job",
          onClick: () =>
            void navigate({
              to: "/cases/$caseId/jobs/$jobId",
              params: { caseId, jobId: job.job_id },
            }),
        },
      })
    },
    onError: (e) => toast.error(errorMessage(e)),
  })

  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold">Pivots</h3>
      {loading ? (
        <Skeleton className="h-16 w-full" />
      ) : error ? (
        <p className="text-sm text-destructive">{error}</p>
      ) : !pivots?.length ? (
        <p className="text-sm text-muted-foreground">
          No tool takes this entity as input yet.
        </p>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {pivots.map((p) => {
            const blocked = !p.enabled
              ? (p.off_reason ?? "turned off")
              : p.noisy && !noisyActions
                ? "needs noisy actions on for this case"
                : null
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
                  <span className="text-sm font-medium">{p.title}</span>
                  <span
                    className="truncate font-mono text-[12px] text-muted-foreground"
                    title={p.value}
                  >
                    {/^[0-9a-f]{64}$/.test(p.value)
                      ? shortHash(p.value)
                      : p.value}
                  </span>
                  {blocked ? (
                    <span className="text-[12px] text-muted-foreground">
                      Off: {blocked}
                    </span>
                  ) : null}
                </div>
                <Button
                  size="sm"
                  variant="outline"
                  aria-label={`Run ${p.title} on ${p.value}`}
                  disabled={blocked !== null || run.isPending}
                  onClick={() =>
                    run.mutate({
                      path: { case_id: caseId },
                      body: { adapters: [p.adapter], input: p.input },
                    })
                  }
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
      <h3 className="text-sm font-semibold">
        Statements{" "}
        <span className="font-normal text-muted-foreground">
          {statements.length}
        </span>
      </h3>
      <ul className="flex flex-col divide-y rounded-lg border">
        {statements.map((st) => {
          const proposal = st.ai_status === "proposed"
          const rejected = st.ai_status === "rejected"
          return (
            <li
              key={st.id}
              className={cn(
                "flex flex-col gap-1 px-3 py-2 text-sm",
                (proposal || rejected) && "bg-ai-muted/50"
              )}
            >
              <div className="flex flex-wrap items-baseline gap-x-2">
                <span className="text-muted-foreground">
                  {propLabel(st.prop)}
                </span>
                <span
                  className={cn(
                    "min-w-0 break-words",
                    rejected && "line-through"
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
                  <Badge variant="outline" className="border-ai/40 text-ai">
                    {st.ai_status === "proposed"
                      ? "AI proposal"
                      : `AI, ${st.ai_status}`}
                  </Badge>
                ) : null}
              </div>
              <div className="flex flex-wrap gap-x-3 text-[12px] text-muted-foreground">
                <span>{sourceTitle(st.adapter ?? st.origin)}</span>
                <span>confidence {Math.round(st.confidence * 100)}%</span>
                <span>
                  seen <Time value={st.last_seen} />
                </span>
                {st.evidence_sha256 ? (
                  <Link
                    to="/cases/$caseId/evidence"
                    params={{ caseId }}
                    search={{ sha: st.evidence_sha256 }}
                    className="font-mono text-accent-foreground hover:underline"
                  >
                    evidence {shortHash(st.evidence_sha256)}
                  </Link>
                ) : null}
              </div>
            </li>
          )
        })}
      </ul>
    </section>
  )
}
