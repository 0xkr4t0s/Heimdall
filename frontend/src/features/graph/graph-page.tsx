import * as React from "react"
import { keepPreviousData, useQueries, useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { ChevronDownIcon, RouteIcon, XIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  getGraphFacetsOptions,
  getGraphOptions,
  listProposalsOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { GetGraphData, GraphOut } from "@/api/gen/types.gen"
import { StateMark } from "@/components/state-mark"
import { Button, buttonVariants } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { useSourceTitle } from "@/features/adapters/tool-titles"
import { cn } from "@/lib/utils"
import { CytoscapeView } from "./cytoscape-view"
import { EntityPanel } from "./entity-panel"
import {
  graphOfSet,
  mergeGraphs,
  schemaLabel,
  schemaToken,
  SINCE_PRESETS,
  sinceFor,
  uncheckedValues,
  type SincePreset,
} from "./model"
import { useJobsRefresh } from "./use-jobs-refresh"

const LIMIT = 300

type Filters = { schemata: string[]; sources: string[]; since: SincePreset }
const NO_FILTERS: Filters = { schemata: [], sources: [], since: "any" }

// GRAPH-005/007: the case's entities and how they connect. Start from the whole case or one
// entity's network (?root=), expand neighbours, filter by schema, source and time, and open an
// entity to see its statements and run a pivot. Or start from a set of the Explorer (?ids=): its
// entities, and the links between them.
export function GraphPage({
  caseId,
  root,
  ids,
}: {
  caseId: string
  root?: string
  ids?: string[]
}) {
  const navigate = useNavigate()
  const [filters, setFilters] = React.useState<Filters>(NO_FILTERS)
  // `since` is fixed when the operator picks a preset, so the query key stays stable.
  const [sinceIso, setSinceIso] = React.useState<string | undefined>()
  const [expanded, setExpanded] = React.useState<string[]>([])
  const [selected, setSelected] = React.useState<string | null>(root ?? null)
  // GRAPH-012: the entity whose connection to another is asked for; the next one chosen is the other.
  const [connecting, setConnecting] = React.useState<string | null>(null)
  // Pivot jobs started here: when one ends, the graph reloads to show what it found.
  const [pivotJobs, setPivotJobs] = React.useState<string[]>([])
  const followJob = React.useCallback(
    (id: string) => setPivotJobs((all) => [...all, id]),
    []
  )

  const kase = useQuery(getCaseOptions({ path: { case_id: caseId } }))
  const facets = useQuery(getGraphFacetsOptions({ path: { case_id: caseId } }))
  const sourceTitle = useSourceTitle()

  const query: NonNullable<GetGraphData["query"]> = {
    schema: filters.schemata.length ? filters.schemata : undefined,
    source: filters.sources.length ? filters.sources : undefined,
    since: sinceIso,
    limit: LIMIT,
  }
  // Keep the last graph on screen while a filter change loads, so the canvas stays mounted and
  // updates in place rather than laying out from scratch.
  const base = useQuery({
    ...getGraphOptions({
      path: { case_id: caseId },
      query: root ? { ...query, root, depth: 2 } : query,
    }),
    placeholderData: keepPreviousData,
    enabled: !ids,
  })
  const members = useQueries({
    queries: (ids ?? []).map((id) =>
      getGraphOptions({
        path: { case_id: caseId },
        query: { root: id, depth: 1, limit: LIMIT },
      })
    ),
    combine: combineMembers,
  })
  const loading = ids ? members.pending : base.isPending
  const error = ids ? members.error : base.error
  const expansions = useQueries({
    queries: expanded.map((id) =>
      getGraphOptions({
        path: { case_id: caseId },
        query: { ...query, root: id, depth: 1 },
      })
    ),
    combine: (results) => results.map((r) => r.data),
  })
  useJobsRefresh(pivotJobs)
  const view = React.useMemo(
    () =>
      mergeGraphs([
        // Drawn once everything is in: each part would lay the graph out again.
        ids
          ? members.pending
            ? undefined
            : graphOfSet(members.parts, ids)
          : base.data,
        ...expansions,
      ]),
    [base.data, expansions, ids, members]
  )

  const proposals = useQuery(
    listProposalsOptions({ path: { case_id: caseId } })
  )
  const unchecked = React.useMemo(
    () => uncheckedValues(proposals.data?.items, view.nodes),
    [proposals.data, view.nodes]
  )

  const changeFilters = (next: Filters) => {
    setFilters(next)
    setSinceIso(sinceFor(next.since, new Date()))
    setExpanded([])
  }
  const expand = (id: string) =>
    setExpanded((all) => (all.includes(id) ? all : [...all, id]))
  const focus = (id: string | undefined) => {
    setExpanded([])
    setSelected(id ?? null)
    void navigate({
      to: "/cases/$caseId/graph",
      params: { caseId },
      search: id ? { root: id } : {},
    })
  }
  const connect = (from: string[], to?: string) =>
    void navigate({
      to: "/cases/$caseId/graph/connections",
      params: { caseId },
      search: {
        from: { ids: from },
        ...(to ? { to: { ids: [to] } } : {}),
      },
    })
  const select = (id: string | null) => {
    if (connecting && id && id !== connecting) connect([connecting], id)
    else if (!connecting) setSelected(id)
  }
  const captionOf = (id: string) => view.nodes.find((n) => n.id === id)?.caption
  const rootNode = view.nodes.find((n) => n.id === root)
  const filtered =
    filters.schemata.length > 0 ||
    filters.sources.length > 0 ||
    filters.since !== "any"
  const caseEmpty =
    facets.data !== undefined && Object.keys(facets.data.schemata).length === 0

  if (caseEmpty)
    return (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>No entities yet</EmptyTitle>
          <EmptyDescription>
            Entities appear here as tools find them, or when you add them.
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Link
            to="/cases/$caseId/evidence/import"
            params={{ caseId }}
            className={buttonVariants({ variant: "outline" })}
          >
            Import a spreadsheet
          </Link>
        </EmptyContent>
      </Empty>
    )

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        {ids ? null : (
          <>
            <FilterMenu
              label="Types"
              options={Object.entries(facets.data?.schemata ?? {}).map(
                ([name, count]) => ({
                  value: name,
                  label: schemaLabel(name),
                  count,
                })
              )}
              picked={filters.schemata}
              onChange={(schemata) => changeFilters({ ...filters, schemata })}
            />
            <FilterMenu
              label="Sources"
              options={Object.entries(facets.data?.sources ?? {}).map(
                ([name, count]) => ({
                  value: name,
                  label: sourceTitle(name),
                  count,
                })
              )}
              picked={filters.sources}
              onChange={(sources) => changeFilters({ ...filters, sources })}
            />
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <Button variant="outline" size="sm">
                    {
                      SINCE_PRESETS.find((p) => p.value === filters.since)
                        ?.label
                    }
                    <ChevronDownIcon />
                  </Button>
                }
              />
              <DropdownMenuContent align="start">
                <DropdownMenuGroup>
                  <DropdownMenuLabel>Seen</DropdownMenuLabel>
                  <DropdownMenuRadioGroup
                    value={filters.since}
                    onValueChange={(since) =>
                      changeFilters({ ...filters, since: since as SincePreset })
                    }
                  >
                    {SINCE_PRESETS.map((p) => (
                      <DropdownMenuRadioItem key={p.value} value={p.value}>
                        {p.label}
                      </DropdownMenuRadioItem>
                    ))}
                  </DropdownMenuRadioGroup>
                </DropdownMenuGroup>
              </DropdownMenuContent>
            </DropdownMenu>
            {filtered ? (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => changeFilters(NO_FILTERS)}
              >
                Clear filters
              </Button>
            ) : null}
          </>
        )}
        <div className="flex-1" />
        {ids && ids.length > 1 ? (
          <Button variant="outline" size="sm" onClick={() => connect(ids)}>
            <RouteIcon />
            How are these connected?
          </Button>
        ) : null}
        {ids ? (
          <Button variant="outline" size="sm" onClick={() => focus(undefined)}>
            <XIcon />
            {ids.length} chosen {ids.length === 1 ? "entity" : "entities"}: show
            whole case
          </Button>
        ) : null}
        {root ? (
          <Button variant="outline" size="sm" onClick={() => focus(undefined)}>
            <XIcon />
            Network of {rootNode?.caption ?? "one entity"}: show whole case
          </Button>
        ) : null}
        {expanded.length > 0 ? (
          <Button variant="ghost" size="sm" onClick={() => setExpanded([])}>
            Collapse expansions
          </Button>
        ) : null}
      </div>
      {members.missing ? (
        <p className="text-base text-text-secondary">
          {members.missing} of the chosen entities could not be shown. They may
          have been merged or deleted since.
        </p>
      ) : null}
      {base.data?.truncated ? (
        <p className="text-base text-text-secondary">
          Showing the first {LIMIT} entities. Filter or open one entity&apos;s
          network to see the rest.
        </p>
      ) : view.truncated ? (
        <p className="text-base text-text-secondary">
          Some expanded neighbourhoods were cut at {LIMIT} entities.
        </p>
      ) : null}
      {error ? <p className="text-destructive">{errorMessage(error)}</p> : null}
      {connecting ? (
        <div
          role="status"
          className="flex flex-wrap items-center gap-2 rounded-xl border border-primary bg-card px-4 py-2.5"
        >
          <span className="min-w-0 flex-1 break-words">
            Choose what {captionOf(connecting) || "this entity"} should be
            connected to, in the graph or in the list.
          </span>
          <Button
            variant="outline"
            size="sm"
            onClick={() => connect([connecting])}
          >
            Search for it instead
          </Button>
          <Button variant="ghost" size="sm" onClick={() => setConnecting(null)}>
            Cancel
          </Button>
        </div>
      ) : null}
      <div className="flex flex-wrap items-start gap-4">
        <EntityList
          nodes={view.nodes}
          unchecked={unchecked}
          loading={loading}
          selected={selected}
          onSelect={select}
        />
        <div className="h-[clamp(420px,70vh,800px)] min-w-0 flex-[3_1_480px] overflow-hidden rounded-xl border bg-canvas">
          {loading ? (
            <Skeleton className="h-full w-full rounded-none" />
          ) : view.nodes.length === 0 ? (
            <div className="flex h-full items-center justify-center p-6 text-center text-muted-foreground">
              No entities match these filters.
            </div>
          ) : (
            <CytoscapeView
              nodes={view.nodes}
              edges={view.edges}
              unchecked={unchecked}
              selected={selected}
              onSelect={select}
              onExpand={expand}
            />
          )}
        </div>
        {selected ? (
          <div className="min-w-0 flex-[2_1_340px]">
            <EntityPanel
              key={selected}
              caseId={caseId}
              entityId={selected}
              noisyActions={kase.data?.noisy_actions ?? false}
              sourceTitle={sourceTitle}
              captionOf={captionOf}
              onOpen={setSelected}
              onJobStarted={followJob}
              onExpand={() => expand(selected)}
              onConnect={() => setConnecting(selected)}
              onFocus={() => focus(selected)}
              onClose={() => {
                setSelected(null)
                setConnecting(null)
              }}
            />
          </div>
        ) : null}
      </div>
    </div>
  )
}

/** The parts of a set's graph as they come in. An entity that is gone takes only itself away. */
function combineMembers(
  results: { data?: GraphOut; isPending: boolean; error: unknown }[]
) {
  const parts = results.map((r) => r.data)
  const missing = results.filter((r) => r.error).length
  return {
    parts,
    pending: results.some((r) => r.isPending),
    missing: missing < results.length ? missing : 0,
    error: missing && missing === results.length ? results[0].error : null,
  }
}

function FilterMenu({
  label,
  options,
  picked,
  onChange,
}: {
  label: string
  options: { value: string; label: string; count: number }[]
  picked: string[]
  onChange: (picked: string[]) => void
}) {
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            variant="outline"
            size="sm"
            disabled={options.length === 0}
            className={cn(picked.length > 0 && "border-primary")}
          >
            {label}
            {picked.length > 0 ? ` (${picked.length})` : ""}
            <ChevronDownIcon />
          </Button>
        }
      />
      <DropdownMenuContent align="start" className="min-w-56">
        <DropdownMenuGroup>
          <DropdownMenuLabel>{label}</DropdownMenuLabel>
          {options.map((o) => (
            <DropdownMenuCheckboxItem
              key={o.value}
              checked={picked.includes(o.value)}
              onCheckedChange={(on) =>
                onChange(
                  on
                    ? [...picked, o.value]
                    : picked.filter((p) => p !== o.value)
                )
              }
            >
              <span className="flex-1">{o.label}</span>
              <span className="text-muted-foreground tabular-nums">
                {o.count}
              </span>
            </DropdownMenuCheckboxItem>
          ))}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

// The same entities as the canvas, as buttons: keyboard and screen-reader access to the graph.
function EntityList({
  nodes,
  unchecked,
  loading,
  selected,
  onSelect,
}: {
  nodes: { id: string; caption: string; schema: string; depth: number }[]
  unchecked: ReadonlyMap<string, number>
  loading: boolean
  selected: string | null
  onSelect: (id: string) => void
}) {
  const sorted = [...nodes].sort(
    (a, b) =>
      a.depth - b.depth ||
      (a.caption || a.schema).localeCompare(b.caption || b.schema)
  )
  return (
    <nav
      aria-label="Entities in view"
      className="flex max-h-[clamp(420px,70vh,800px)] min-w-0 flex-[1_1_220px] flex-col overflow-y-auto rounded-xl border bg-card"
    >
      <p className="border-b px-4 py-2.5 text-sm text-muted-foreground">
        {nodes.length} {nodes.length === 1 ? "entity" : "entities"}
      </p>
      {loading ? (
        <Skeleton className="m-4 h-24" />
      ) : (
        <ul>
          {sorted.map((n) => (
            <li key={n.id}>
              <button
                type="button"
                aria-pressed={n.id === selected}
                onClick={() => onSelect(n.id)}
                className={cn(
                  "flex w-full items-center gap-2.5 px-4 py-2 text-left text-base hover:bg-muted",
                  n.id === selected &&
                    "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
                )}
              >
                <span
                  aria-hidden
                  className="size-2.5 shrink-0 rounded-full"
                  style={{ background: `var(${schemaToken(n.schema)})` }}
                />
                <span className="flex min-w-0 flex-1 flex-col items-start">
                  <span className="max-w-full truncate">
                    {n.caption || schemaLabel(n.schema)}
                  </span>
                  {unchecked.has(n.id) ? (
                    <StateMark
                      state="not_checked"
                      label={`${unchecked.get(n.id)} not checked`}
                    />
                  ) : null}
                </span>
                <span className="shrink-0 text-xs text-muted-foreground">
                  {schemaLabel(n.schema)}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </nav>
  )
}
