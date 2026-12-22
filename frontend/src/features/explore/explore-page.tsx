import * as React from "react"
import { useInfiniteQuery, useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import {
  ChevronDownIcon,
  Columns3Icon,
  FilterIcon,
  PlayIcon,
  RouteIcon,
  Share2Icon,
  WaypointsIcon,
} from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import { getCaseOptions } from "@/api/gen/@tanstack/react-query.gen"
import { explore } from "@/api/gen/sdk.gen"
import type {
  EntitySetOut,
  ExploreItem,
  ExploreSet,
  ExploreTest,
} from "@/api/gen/types.gen"
import { Segmented } from "@/components/segmented"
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
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Skeleton } from "@/components/ui/skeleton"
import { MAX_ENDS } from "@/features/connections/model"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import { MAX_COLUMNS as DOSSIER_COLUMNS } from "@/features/dossier/model"
import { EntityPanel } from "@/features/graph/entity-panel"
import { MAX_GRAPH_IDS } from "@/features/graph/model"
import { useJobsRefresh } from "@/features/graph/use-jobs-refresh"
import { PickList } from "@/features/report/pick-list"
import { useDensity } from "@/hooks/use-density"
import { bucketsOf, Facets, useFacetCounts, usePresentProps } from "./facets"
import { FilterChips } from "./filter-chips"
import { FilterDialog } from "./filter-dialog"
import { FollowDialog } from "./follow-dialog"
import {
  autoColumns,
  endsOf,
  entities,
  keyOf,
  MAX_COLUMNS,
  MAX_PICKED,
  nameOf,
  openedSet,
  placedSet,
  setOf,
  toggleTest,
  type ExploreSearch,
  type Words,
} from "./model"
import { errorText, exploreOptions } from "./queries"
import { ResultsTable } from "./results-table"
import { RunDialog } from "./run-dialog"
import {
  SavedSetsDialog,
  SaveMenu,
  SaveSetDialog,
  useSavedSets,
} from "./saved-sets"
import { SetMap } from "./set-map"
import { StartDialog } from "./start-dialog"
import { startedFrom } from "./starts"
import { useVocabulary, useWords } from "./use-words"

const ROWS = 100
const NONE: ReadonlyMap<string, ExploreItem> = new Map()

type Open = "filter" | "follow" | "columns" | "save" | "sets" | "run" | null

// GRAPH-011: one table over the graph. Clicking a value or a count narrows it; what is left, or the
// rows chosen, can be followed to what it links to, kept as a set, drawn, mapped, or given to a tool.
export function ExplorePage({
  caseId,
  search,
  onSearchChange,
}: {
  caseId?: string
  search: ExploreSearch
  onSearchChange: (next: ExploreSearch) => void
}) {
  const navigate = useNavigate()
  const vocabulary = useVocabulary()
  const words = useWords(search.where, caseId)
  const [density, setDensity] = useDensity("explorer")
  const [dialog, setDialog] = React.useState<Open>(null)
  const [opened, setOpened] = React.useState<{
    id: string
    caseId: string
  } | null>(null)
  // A saved search that was opened and asks what to start from.
  const [starting, setStarting] = React.useState<EntitySetOut | null>(null)
  const [jobs, setJobs] = React.useState<string[]>([])
  const followJob = React.useCallback(
    (id: string) => setJobs((all) => [...all, id]),
    []
  )
  useJobsRefresh(jobs)

  const where = search.where ?? []
  const counts = search.counts ?? []
  const set = setOf(search, caseId)
  const links = search.of === "links"
  const facetCounts = useFacetCounts(set, counts, caseId !== undefined)
  const present = bucketsOf(facetCounts, "type").map((b) => b.value)
  const columns =
    search.columns ??
    autoColumns(where, vocabulary.data, links ? present : undefined)
  // A relationship has no name of its own: its row says what it joins.
  const ends = links ? endsOf(vocabulary.data, present) : []
  const askedFor = [...new Set([...columns, ...ends])].slice(0, MAX_COLUMNS)
  const page = useInfiniteQuery({
    ...exploreOptions({
      set,
      limit: ROWS,
      ...(askedFor.length ? { columns: askedFor } : {}),
      ...(search.sort ? { sort: search.sort } : {}),
    }),
    // The columns that fit a type are only known with the vocabulary, and what relationships join
    // only with the types there are.
    enabled: links
      ? !vocabulary.isPending &&
        !facetCounts.isPending &&
        !facetCounts.isPlaceholderData
      : search.columns !== undefined || !vocabulary.isPending,
  })
  const items = React.useMemo(() => {
    // A row that moved while the pages were read can be on two of them.
    const all = page.data?.pages.flatMap((p) => p.items) ?? []
    return [...new Map(all.map((i) => [i.id, i])).values()]
  }, [page.data])
  const total = page.data?.pages.at(-1)?.total ?? 0
  const stale = page.isPlaceholderData

  // Rows chosen by hand belong to one search; another starts with none.
  const asked = keyOf(set)
  const [choice, setChoice] = React.useState({ asked, rows: NONE })
  const picked = choice.asked === asked ? choice.rows : NONE
  const pick = (rows: ExploreItem[], on: boolean) => {
    const next = new Map(picked)
    for (const row of rows)
      if (on) next.set(row.id, row)
      else next.delete(row.id)
    setChoice({ asked, rows: next })
  }
  const pickedIds = [...picked.keys()]
  const chosen = picked.size > 0
  const subject: ExploreSet = chosen ? { ids: pickedIds } : set
  const subjectTotal = chosen ? picked.size : total

  const types = chosen
    ? [...new Set([...picked.values()].map((i) => i.schema))]
    : present

  const saved = useSavedSets(caseId)
  const openSet = saved.data?.items.find((s) => s.id === search.set)
  const shape = (s: ExploreSearch) =>
    keyOf([s.where ?? [], s.of ?? "", s.columns ?? [], s.sort ?? []])
  const changed =
    openSet !== undefined && shape(search) !== shape(openedSet(openSet, caseId))

  const change = (next: Partial<ExploreSearch>) => {
    const merged = { ...search, ...next }
    if (!merged.where?.length) delete merged.where
    if (!merged.counts?.length) delete merged.counts
    onSearchChange(
      Object.fromEntries(
        Object.entries(merged).filter(([, v]) => v !== undefined)
      )
    )
  }
  const filter = (test: ExploreTest) =>
    change({ where: toggleTest(where, test) })

  const panelCase = useQuery({
    ...getCaseOptions({ path: { case_id: opened?.caseId ?? "" } }),
    enabled: opened !== null,
  })
  const captions = React.useMemo(() => {
    const names = new Map<string, string>()
    for (const item of items) {
      names.set(item.id, item.caption)
      for (const cell of Object.values(item.values))
        for (const { entity } of cell.values)
          if (entity) names.set(entity.id, entity.caption)
    }
    return names
  }, [items])

  const openGraph = async (inCase: string) => {
    let ids = [...picked.values()]
      .filter((i) => i.case.id === inCase)
      .map((i) => i.id)
    if (!chosen)
      try {
        // In the order of the table, so that a cut keeps what is on top.
        const { data } = await explore({
          body: {
            set: setOf(search, inCase),
            limit: MAX_GRAPH_IDS,
            ...(search.sort ? { sort: search.sort } : {}),
          },
          throwOnError: true,
        })
        ids = data.items.map((i) => i.id)
        if (data.total > ids.length)
          toast.info(
            `The graph shows the first ${ids.length} of ${entities(data.total)}.`
          )
      } catch (e) {
        toast.error(errorMessage(e))
        return
      }
    if (ids.length)
      void navigate({
        to: "/cases/$caseId/graph",
        params: { caseId: inCase },
        search: { ids: ids.slice(0, MAX_GRAPH_IDS) },
      })
  }
  const connect = () => {
    const ends = { from: subject }
    if (caseId)
      void navigate({
        to: "/cases/$caseId/graph/connections",
        params: { caseId },
        search: ends,
      })
    else void navigate({ to: "/explore/connections", search: ends })
  }
  const graphCases = caseId
    ? [{ id: caseId, title: "" }]
    : chosen
      ? [
          ...new Map(
            [...picked.values()].map((i) => [i.case.id, i.case])
          ).values(),
        ]
      : bucketsOf(facetCounts, "case").map((b) => ({
          id: b.value,
          title: b.label ?? b.value,
        }))

  const idle = stale || page.isPending || subjectTotal === 0
  const tooManyPicked = picked.size > MAX_PICKED
  const tooManyForGraph = picked.size > MAX_GRAPH_IDS
  const tooManyColumns =
    search.view !== "map" && askedFor.length > DOSSIER_COLUMNS
  const unfiltered = where.length === 0 && !links

  if (page.isSuccess && !stale && unfiltered && total === 0)
    return (
      <Empty className="border bg-card">
        <EmptyHeader>
          <EmptyTitle>No entities yet</EmptyTitle>
          <EmptyDescription>
            Entities appear here as tools find them, or when you add or import
            them.
          </EmptyDescription>
        </EmptyHeader>
      </Empty>
    )

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <Segmented
          label="List"
          value={links ? "links" : "things"}
          options={[
            { value: "things", label: "Entities" },
            { value: "links", label: "Relationships" },
          ]}
          // The filters of one say little about the other.
          onChange={(of) =>
            onSearchChange({
              ...(of === "links" ? { of } : {}),
              ...(search.view ? { view: search.view } : {}),
            })
          }
        />
        <Segmented
          label="Show as"
          value={search.view ?? "table"}
          options={[
            { value: "table", label: "Table" },
            { value: "map", label: "Map" },
          ]}
          onChange={(view) =>
            change({ view: view === "map" ? "map" : undefined })
          }
        />
        <Segmented
          label="Density"
          value={density}
          options={[
            { value: "comfortable", label: "Comfortable" },
            { value: "console", label: "Console" },
          ]}
          onChange={setDensity}
        />
        <div className="flex-1" />
        {openSet ? (
          <span className="min-w-0 truncate text-sm text-muted-foreground">
            {openSet.name}
            {changed ? ", changed" : ""}
          </span>
        ) : null}
        <Button variant="outline" size="sm" onClick={() => setDialog("sets")}>
          Saved sets
        </Button>
        <SaveMenu
          saved={saved.data?.items ?? []}
          open={openSet}
          changed={changed}
          set={
            // A set that wasn't limited to this case stays so.
            openSet && !openSet.case_id
              ? withoutCase(openSet, search, set)
              : set
          }
          columns={search.columns}
          sort={search.sort}
          picked={pickedIds}
          disabled={stale}
          onSaveNew={() => setDialog("save")}
        />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" size="sm" onClick={() => setDialog("filter")}>
          <FilterIcon />
          Add filter
        </Button>
        <FilterChips
          where={where}
          words={words}
          onChange={(next) => change({ where: next })}
        />
        {where.length > 1 ? (
          <Button
            variant="ghost"
            size="sm"
            onClick={() => change({ where: [], set: undefined })}
          >
            Clear filters
          </Button>
        ) : null}
      </div>
      <div className="flex flex-wrap items-start gap-4">
        <Facets
          // Beside an open entity, a narrow window has room for the table or the counts.
          className={opened ? "max-xl:hidden" : undefined}
          set={set}
          where={where}
          counts={counts}
          oneCase={caseId !== undefined}
          words={words}
          onToggle={filter}
          onCountsChange={(next) => change({ counts: next })}
        />
        <section
          aria-label="Results"
          className="min-w-0 flex-[4_1_480px] overflow-hidden rounded-xl border bg-card"
        >
          <div className="flex flex-wrap items-center gap-2 border-b px-4 py-2.5">
            <p role="status" className="mr-1 text-sm font-semibold">
              {page.isPending
                ? "Searching…"
                : chosen
                  ? `${picked.size.toLocaleString("en")} of ${total.toLocaleString("en")} chosen`
                  : links
                    ? `${total.toLocaleString("en")} ${total === 1 ? "relationship" : "relationships"}`
                    : entities(total)}
            </p>
            {chosen ? (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => setChoice({ asked, rows: NONE })}
              >
                Choose none
              </Button>
            ) : null}
            <div className="flex-1" />
            {links ? null : (
              <>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={idle || tooManyPicked}
                  title={
                    tooManyPicked
                      ? `Choose at most ${MAX_PICKED}, or none for all`
                      : undefined
                  }
                  onClick={() => setDialog("follow")}
                >
                  <WaypointsIcon />
                  Follow links
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={idle || tooManyPicked || subjectTotal > MAX_ENDS}
                  title={
                    tooManyPicked
                      ? `Choose at most ${MAX_PICKED}, or none for all`
                      : subjectTotal > MAX_ENDS
                        ? `At most ${entities(MAX_ENDS)}: narrow the search first`
                        : undefined
                  }
                  onClick={connect}
                >
                  <RouteIcon />
                  How connected?
                </Button>
                <GraphButton
                  cases={graphCases}
                  disabled={idle || tooManyForGraph}
                  title={
                    tooManyForGraph
                      ? `The graph opens at most ${MAX_GRAPH_IDS} chosen entities`
                      : undefined
                  }
                  onOpen={(id) => void openGraph(id)}
                />
              </>
            )}
            <Button
              variant="outline"
              size="sm"
              disabled={idle}
              onClick={() => setDialog("run")}
            >
              <PlayIcon />
              Run a tool
            </Button>
            {caseId ? (
              <AddToDossier
                caseId={caseId}
                disabled={idle || tooManyColumns}
                title={
                  tooManyColumns
                    ? `A dossier's table has at most ${DOSSIER_COLUMNS} columns`
                    : undefined
                }
                block={
                  search.view === "map"
                    ? { kind: "map", set: subject }
                    : {
                        kind: "set",
                        set: subject,
                        // With what a relationship joins: it has no name.
                        columns: askedFor,
                        ...(search.sort ? { sort: search.sort } : {}),
                      }
                }
              />
            ) : null}
            {search.view === "map" ? null : (
              <Button
                variant="outline"
                size="sm"
                onClick={() => setDialog("columns")}
              >
                <Columns3Icon />
                Columns
              </Button>
            )}
          </div>
          {page.isError ? (
            <p className="p-4 text-destructive">
              This search can't run: {errorText(page.error)}
            </p>
          ) : page.isPending ? (
            <Skeleton className="m-4 h-48" />
          ) : total === 0 && !stale ? (
            <p className="p-6 text-center text-muted-foreground">
              Nothing passes all of these filters. Remove one to see more.
            </p>
          ) : search.view === "map" ? (
            <SetMap
              set={placedSet(search, caseId)}
              total={total}
              selected={opened?.id ?? null}
              onOpen={(i) => setOpened({ id: i.id, caseId: i.case.id })}
            />
          ) : (
            <>
              <ResultsTable
                items={items}
                columns={columns}
                sort={search.sort}
                showCase={caseId === undefined}
                nameOf={(item) => nameOf(item, vocabulary.data)}
                words={words}
                density={density}
                stale={stale}
                selected={opened?.id ?? null}
                picked={picked}
                onOpen={(i) => setOpened({ id: i.id, caseId: i.case.id })}
                onPick={pick}
                onFilter={filter}
                onSort={(sort) => change({ sort })}
              />
              {page.hasNextPage ? (
                <div className="flex items-center gap-3 border-t p-3">
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={page.isFetchingNextPage}
                    onClick={() => void page.fetchNextPage()}
                  >
                    Show more
                  </Button>
                  <span className="text-sm text-muted-foreground">
                    {items.length.toLocaleString("en")} of{" "}
                    {total.toLocaleString("en")} shown
                  </span>
                </div>
              ) : null}
            </>
          )}
        </section>
        {opened ? (
          <div className="sticky top-4 max-h-[calc(100svh-2rem)] min-w-0 flex-[2_1_340px] overflow-y-auto rounded-xl">
            <EntityPanel
              key={opened.id}
              caseId={opened.caseId}
              entityId={opened.id}
              noisyActions={panelCase.data?.noisy_actions ?? false}
              sourceTitle={words.source}
              captionOf={(id) => captions.get(id)}
              onOpen={(id) => setOpened({ ...opened, id })}
              onJobStarted={followJob}
              onFocus={() =>
                void navigate({
                  to: "/cases/$caseId/graph",
                  params: { caseId: opened.caseId },
                  search: { root: opened.id },
                })
              }
              onClose={() => setOpened(null)}
            />
          </div>
        ) : null}
      </div>
      <FilterDialog
        open={dialog === "filter"}
        onOpenChange={(open) => setDialog(open ? "filter" : null)}
        set={set}
        caseId={caseId}
        types={present}
        sources={bucketsOf(facetCounts, "source").map((b) => b.value)}
        words={words}
        onAdd={(test) => change({ where: [...where, test] })}
      />
      {dialog === "follow" ? (
        <FollowDialog
          open
          onOpenChange={() => setDialog(null)}
          // In a case its own limit already holds: links never leave a case.
          from={chosen ? subject : setOf(search)}
          total={subjectTotal}
          types={types}
          onFollow={(test) =>
            onSearchChange({
              where: [test],
              ...(search.view ? { view: search.view } : {}),
            })
          }
        />
      ) : null}
      {dialog === "columns" ? (
        <ColumnsDialog
          set={set}
          columns={columns}
          chosen={search.columns !== undefined}
          words={words}
          onClose={() => setDialog(null)}
          onChange={(next) => {
            change({ columns: next })
            setDialog(null)
          }}
        />
      ) : null}
      <SaveSetDialog
        open={dialog === "save"}
        onOpenChange={(open) => setDialog(open ? "save" : null)}
        set={set}
        everywhere={setOf(search)}
        picked={pickedIds}
        total={total}
        columns={search.columns}
        sort={search.sort}
        caseId={caseId}
        onSaved={(s) => {
          // With its start open it is no longer the search on screen.
          if (s.kind === "query" && !s.starts_from) change({ set: s.id })
        }}
      />
      <SavedSetsDialog
        open={dialog === "sets"}
        onOpenChange={(open) => setDialog(open ? "sets" : null)}
        caseId={caseId}
        current={search.set}
        onOpen={(s) =>
          s.starts_from
            ? setStarting(s)
            : onSearchChange({
                ...openedSet(s, caseId),
                ...(search.view ? { view: search.view } : {}),
              })
        }
        onDeleted={(id) => {
          if (id !== search.set) return
          // A list that is gone can't be searched in any more.
          const gone = keyOf({ in: { saved: id } })
          change({
            set: undefined,
            where: where.filter((t) => keyOf(t) !== gone),
          })
        }}
      />
      {starting ? (
        <StartDialog
          saved={starting}
          caseId={caseId}
          chosen={tooManyPicked || links ? [] : pickedIds}
          onStart={(ids) => {
            setStarting(null)
            onSearchChange({
              ...startedFrom(starting, ids),
              ...(search.view ? { view: search.view } : {}),
            })
          }}
          onClose={() => setStarting(null)}
        />
      ) : null}
      {dialog === "run" ? (
        <RunDialog
          set={subject}
          total={subjectTotal}
          onClose={() => setDialog(null)}
          onJobStarted={followJob}
        />
      ) : null}
    </div>
  )
}

/** The search as a set of every case, when that is what the saved one was. */
function withoutCase(
  saved: EntitySetOut,
  search: ExploreSearch,
  here: ExploreSet
): ExploreSet {
  const tests =
    saved.set && "find" in saved.set ? (saved.set.find.where ?? []) : []
  return tests.some((t) => "case" in t) ? here : setOf(search)
}

function GraphButton({
  cases,
  disabled,
  title,
  onOpen,
}: {
  cases: { id: string; title: string }[]
  disabled: boolean
  title?: string
  onOpen: (caseId: string) => void
}) {
  if (cases.length < 2)
    return (
      <Button
        variant="outline"
        size="sm"
        disabled={disabled || cases.length === 0}
        title={title}
        onClick={() => onOpen(cases[0].id)}
      >
        <Share2Icon />
        Open in graph
      </Button>
    )
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button variant="outline" size="sm" disabled={disabled} title={title}>
            <Share2Icon />
            Open in graph
            <ChevronDownIcon />
          </Button>
        }
      />
      <DropdownMenuContent align="end" className="min-w-56">
        {cases.map((c) => (
          <DropdownMenuItem key={c.id} onClick={() => onOpen(c.id)}>
            {c.title}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function ColumnsDialog({
  set,
  columns,
  chosen,
  words,
  onClose,
  onChange,
}: {
  set: ExploreSet
  columns: string[]
  /** The operator picked these, rather than the type. */
  chosen: boolean
  words: Words
  onClose: () => void
  onChange: (columns: string[] | undefined) => void
}) {
  const present = usePresentProps(set)
  const [picked, setPicked] = React.useState<ReadonlySet<string>>(
    new Set(columns)
  )
  const offered = new Map(present.map((p) => [p.name, p.n]))
  const items = [
    // A column that nothing here has a value of can still be taken away.
    ...columns.filter((c) => !offered.has(c)),
    ...offered.keys(),
  ].map((name) => ({
    id: name,
    label: words.prop(name),
    detail: entities(offered.get(name) ?? 0),
  }))
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Columns</DialogTitle>
          <DialogDescription>
            What the entities in the table have values of. They show in the
            order you tick them.
          </DialogDescription>
        </DialogHeader>
        <PickList
          label="Columns"
          items={items}
          picked={picked}
          onChange={setPicked}
          empty="Nothing here has a value yet."
        />
        <DialogFooter>
          {chosen ? (
            <Button variant="outline" onClick={() => onChange(undefined)}>
              Use the usual ones
            </Button>
          ) : null}
          <Button
            disabled={picked.size > MAX_COLUMNS}
            onClick={() => onChange([...picked])}
          >
            {picked.size > MAX_COLUMNS
              ? `At most ${MAX_COLUMNS}`
              : "Show columns"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
