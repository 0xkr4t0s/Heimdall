import * as React from "react"
import { keepPreviousData, queryOptions, useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { ArrowLeftRightIcon, XIcon } from "lucide-react"

import { getCaseOptions } from "@/api/gen/@tanstack/react-query.gen"
import { exploreChains } from "@/api/gen/sdk.gen"
import type {
  ExploreChains,
  ExploreChainsIn,
  ExploreSet,
  ExploreThing,
} from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import { Spinner } from "@/components/ui/spinner"
import { AddToDossier } from "@/features/dossier/add-to-dossier"
import { relationsOf, setText } from "@/features/explore/model"
import { Choice } from "@/features/explore/parts"
import { errorText, namesOptions } from "@/features/explore/queries"
import { useVocabulary, useWords } from "@/features/explore/use-words"
import { CytoscapeView } from "@/features/graph/cytoscape-view"
import { EntityPanel } from "@/features/graph/entity-panel"
import { edgeKey, schemaLabel } from "@/features/graph/model"
import { useJobsRefresh } from "@/features/graph/use-jobs-refresh"
import { cn } from "@/lib/utils"
import { ChainCard } from "./chain-card"
import { EndDialog } from "./end-dialog"
import {
  askOf,
  chainKey,
  CHAINS,
  DEFAULT_HUB,
  DEFAULT_LINKS,
  graphOfChains,
  links,
  MAX_CHAINS,
  MAX_LINKS,
  nameOfThing,
  partsOf,
  resultText,
  tidy,
  type ConnectionsSearch,
} from "./model"

const HUBS = [25, DEFAULT_HUB, 500, 5000]
const NONE_UNCHECKED: ReadonlyMap<string, number> = new Map()

function chainsOptions(body: ExploreChainsIn | null) {
  return queryOptions({
    queryKey: [{ _id: "exploreChains", body }] as const,
    queryFn: async ({ signal }) => {
      if (!body) throw new Error("an end is missing")
      return (await exploreChains({ body, signal, throwOnError: true })).data
    },
    enabled: body !== null,
    // It can take the server 20 seconds, so it isn't asked again for a look at another window.
    staleTime: 5 * 60_000,
    refetchOnWindowFocus: false,
    // Only while more of the same are fetched: chains between other ends would mislead.
    placeholderData: (previous, query) => {
      const before = query?.queryKey[0].body
      return before &&
        body &&
        JSON.stringify({ ...before, limit: 0 }) ===
          JSON.stringify({ ...body, limit: 0 })
        ? keepPreviousData(previous)
        : undefined
    },
  })
}

// GRAPH-012: how two things, or two sets, are connected: the shortest chains between them, drawn
// and written out with the evidence of every link.
export function ConnectionsPage({
  caseId,
  search,
  onSearchChange,
}: {
  caseId?: string
  search: ConnectionsSearch
  onSearchChange: (next: ConnectionsSearch) => void
}) {
  const navigate = useNavigate()
  const vocabulary = useVocabulary()
  const { from, to } = search
  const words = useWords(
    React.useMemo(
      () => [from, to].flatMap((set) => (set ? [{ in: set }] : [])),
      [from, to]
    ),
    caseId
  )
  const [picking, setPicking] = React.useState<"from" | "to" | null>(null)
  const change = (next: Partial<ConnectionsSearch>) =>
    onSearchChange(tidy({ ...search, ...next }))

  // What belongs to one question: how many of its chains to list, the one brought out, the entity
  // that is open.
  const question = JSON.stringify(search)
  const [state, setState] = React.useState<{
    question: string
    all?: boolean
    lit?: string
    open?: ExploreThing
  }>({ question })
  const now = state.question === question ? state : { question }
  const set = (next: Omit<typeof state, "question">) =>
    setState({ ...now, ...next })

  const [jobs, setJobs] = React.useState<string[]>([])
  const followJob = React.useCallback(
    (id: string) => setJobs((before) => [...before, id]),
    []
  )
  useJobsRefresh(jobs)

  const body = askOf(search, now.all ? MAX_CHAINS : CHAINS)
  const answer = useQuery(chainsOptions(body))
  const found = answer.data
  const graph = React.useMemo(
    () => graphOfChains(found?.chains ?? [], to !== undefined),
    [found, to]
  )
  const lit = found?.chains.find((c) => chainKey(c) === now.lit)
  const litParts = React.useMemo(() => {
    if (!lit) return null
    const { nodes, edges } = partsOf(lit, graph)
    return new Set([...nodes, ...[...edges].map(edgeKey)])
  }, [lit, graph])
  const things = React.useMemo(
    () =>
      new Map(
        found?.chains.flatMap((c) => c.things).map((t) => [t.id, t]) ?? []
      ),
    [found]
  )
  const elsewhere = [...things.values()].some((t) => t.case.id !== caseId)
  const openCase = useQuery({
    ...getCaseOptions({ path: { case_id: now.open?.case.id ?? "" } }),
    enabled: now.open !== undefined,
  })

  const named = [...(search.through ?? []), ...(search.avoid ?? [])]
  const names = useQuery(namesOptions(named))
  const nameOf = (id: string) => {
    const item = names.data?.find((i) => i.id === id)
    return item ? item.caption || schemaLabel(item.schema) : "one entity"
  }
  const relations = vocabulary.data
    ? relationsOf(
        vocabulary.data,
        vocabulary.data.types.map((t) => t.name)
      )
    : []
  const by = search.by?.join(",") ?? ""
  const max = search.max ?? DEFAULT_LINKS
  const hub = search.hub ?? DEFAULT_HUB
  const goThrough = (id: string) =>
    change({
      through: [...new Set([...(search.through ?? []), id])],
      avoid: search.avoid?.filter((a) => a !== id),
    })
  const goRound = (id: string) =>
    change({
      avoid: [...new Set([...(search.avoid ?? []), id])],
      through: search.through?.filter((t) => t !== id),
    })

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-stretch gap-2">
        <End
          label="From"
          text={from ? setText(from, words) : null}
          onChoose={() => setPicking("from")}
        />
        <Button
          variant="ghost"
          size="icon"
          className="self-center"
          aria-label="Swap the ends"
          disabled={!from || !to}
          onClick={() => change({ from: to, to: from })}
        >
          <ArrowLeftRightIcon />
        </Button>
        <End
          label="To"
          text={to ? setText(to, words) : null}
          empty={
            from && body ? "Each other: links among them" : "Not chosen yet"
          }
          onChoose={() => setPicking("to")}
          onClear={to ? () => change({ to: undefined }) : undefined}
        />
      </div>
      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-5">
        <Choice
          label="Chains of up to"
          value={String(max)}
          onChange={(v) =>
            change({ max: Number(v) === DEFAULT_LINKS ? undefined : Number(v) })
          }
          options={Array.from({ length: MAX_LINKS }, (_, n) => ({
            value: String(n + 1),
            label: links(n + 1),
          }))}
        />
        <Choice
          label="Show"
          value={String(search.longer ?? 0)}
          onChange={(v) => change({ longer: Number(v) || undefined })}
          options={[
            { value: "0", label: "The shortest chains" },
            { value: "1", label: "Also 1 link longer" },
            { value: "2", label: "Also 2 links longer" },
          ]}
        />
        <Choice
          label="Linked by"
          value={by}
          onChange={(v) => change({ by: v ? [v] : undefined })}
          options={[
            { value: "", label: "Any link or shared detail" },
            // An address can name several; the list here offers one at a time.
            ...(by && !relations.some((r) => r.by === by)
              ? [{ value: by, label: (search.by ?? []).join(", ") }]
              : []),
            ...relations.map((r) => ({ value: r.by, label: r.label })),
          ]}
        />
        <Choice
          label="Go round what has"
          value={String(hub)}
          onChange={(v) =>
            change({ hub: Number(v) === DEFAULT_HUB ? undefined : Number(v) })
          }
          options={[...new Set([...HUBS, hub])]
            .sort((a, b) => a - b)
            .map((n) => ({
              value: String(n),
              label: `Over ${links(n)}`,
            }))}
        />
        <Choice
          label="Other cases"
          value={search.within ? "no" : "yes"}
          onChange={(v) => change({ within: v === "no" || undefined })}
          options={[
            { value: "yes", label: "Go on over matches" },
            { value: "no", label: "Stay in one case" },
          ]}
        />
      </div>
      {named.length ? (
        <ul aria-label="Limits" className="flex flex-wrap gap-1.5">
          {search.through?.map((id) => (
            <Limit
              key={id}
              text={`Through ${nameOf(id)}`}
              onRemove={() =>
                change({ through: search.through?.filter((t) => t !== id) })
              }
            />
          ))}
          {search.avoid?.map((id) => (
            <Limit
              key={id}
              text={`Without ${nameOf(id)}`}
              onRemove={() =>
                change({ avoid: search.avoid?.filter((a) => a !== id) })
              }
            />
          ))}
        </ul>
      ) : null}
      {!body ? (
        <p className="rounded-xl border bg-card p-6 text-center text-muted-foreground">
          {from
            ? "Choose what it should be connected to."
            : "Choose two entities or sets to see the shortest chains of links between them."}
        </p>
      ) : (
        <div className="flex flex-wrap items-start gap-4">
          <section
            aria-label="Chains"
            className="min-w-0 flex-[2_1_380px] overflow-hidden rounded-xl border bg-card"
          >
            <div className="flex flex-wrap items-center gap-2 border-b px-4 py-2.5">
              <p
                role="status"
                className="flex flex-1 items-center gap-2 text-sm font-semibold"
              >
                {answer.isPending ? (
                  <>
                    <Spinner /> Looking for chains…
                  </>
                ) : answer.isError ? (
                  "This can't be looked up"
                ) : (
                  resultText(answer.data)
                )}
              </p>
              {caseId ? (
                <AddToDossier
                  caseId={caseId}
                  disabled={!answer.isSuccess}
                  block={{ kind: "chain", chains: { ...body, across: false } }}
                  note={
                    elsewhere
                      ? "A dossier stays in its case: chains that go through another case won't be in it."
                      : undefined
                  }
                />
              ) : null}
            </div>
            {answer.isError ? (
              <p className="p-4 text-destructive">{errorText(answer.error)}</p>
            ) : found ? (
              <>
                <Notes
                  found={found}
                  twoEnds={to !== undefined}
                  max={max}
                  onLonger={() => change({ max: MAX_LINKS })}
                />
                {found.chains.length ? (
                  <ul className="divide-y">
                    {found.chains.map((chain) => {
                      const key = chainKey(chain)
                      return (
                        <ChainCard
                          key={key}
                          chain={chain}
                          caseId={caseId}
                          on={key === now.lit}
                          selected={now.open?.id ?? null}
                          sourceTitle={words.source}
                          onToggle={() =>
                            set({ lit: key === now.lit ? undefined : key })
                          }
                          onOpen={(open) => set({ open })}
                          onAvoid={(thing) => goRound(thing.id)}
                        />
                      )
                    })}
                  </ul>
                ) : null}
                {found.total > found.chains.length ? (
                  <div className="flex items-center gap-3 border-t p-3">
                    {now.all ? null : (
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => set({ all: true })}
                      >
                        Show more
                      </Button>
                    )}
                    <span className="text-sm text-muted-foreground">
                      {found.chains.length} of{" "}
                      {found.total.toLocaleString("en")} shown
                      {now.all ? ". Narrow the ends or the links." : ""}
                    </span>
                  </div>
                ) : null}
                <Hubs found={found} onThrough={goThrough} />
              </>
            ) : null}
          </section>
          {graph.nodes.length || now.open ? (
            <div className="sticky top-4 flex max-h-[calc(100svh-2rem)] min-w-0 flex-[3_1_460px] flex-col gap-4">
              {graph.nodes.length ? (
                <div
                  className={cn(
                    "shrink-0 overflow-hidden rounded-xl border bg-canvas",
                    // Room for the open entity under it.
                    now.open ? "h-[38svh]" : "h-[clamp(420px,70vh,800px)]"
                  )}
                >
                  <CytoscapeView
                    nodes={graph.nodes}
                    edges={graph.edges}
                    positions={graph.positions}
                    lit={litParts}
                    unchecked={NONE_UNCHECKED}
                    selected={now.open?.id ?? null}
                    onSelect={(id) =>
                      set({ open: id ? things.get(id) : undefined })
                    }
                  />
                </div>
              ) : null}
              {now.open ? (
                <div className="min-h-0 overflow-y-auto rounded-xl">
                  <EntityPanel
                    key={now.open.id}
                    caseId={now.open.case.id}
                    entityId={now.open.id}
                    noisyActions={openCase.data?.noisy_actions ?? false}
                    sourceTitle={words.source}
                    captionOf={(id) => things.get(id)?.caption}
                    onOpen={(id) =>
                      set({
                        open: things.get(id) ?? {
                          id,
                          caption: "",
                          schema: "",
                          // What a panel links to is in the same case.
                          case: now.open!.case,
                        },
                      })
                    }
                    onJobStarted={followJob}
                    onFocus={() =>
                      void navigate({
                        to: "/cases/$caseId/graph",
                        params: { caseId: now.open!.case.id },
                        search: { root: now.open!.id },
                      })
                    }
                    onClose={() => set({ open: undefined })}
                  />
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      )}
      {picking ? (
        <EndDialog
          title={picking === "from" ? "Start from" : "Connected to"}
          description={
            picking === "from"
              ? "What chains start from."
              : "What chains lead to."
          }
          caseId={caseId}
          exclude={onlyId(picking === "from" ? to : from)}
          onPick={(chosen) => change({ [picking]: chosen })}
          onClose={() => setPicking(null)}
        />
      ) : null}
    </div>
  )
}

const onlyId = (set: ExploreSet | undefined) =>
  set && "ids" in set && set.ids.length === 1 ? set.ids[0] : undefined

function End({
  label,
  text,
  empty = "Not chosen yet",
  onChoose,
  onClear,
}: {
  label: string
  text: string | null
  empty?: string
  onChoose: () => void
  onClear?: () => void
}) {
  return (
    <div
      role="group"
      aria-label={label}
      className="flex min-w-0 flex-[1_1_280px] items-center gap-2 rounded-xl border bg-card py-2 pr-2 pl-4"
    >
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="text-sm text-muted-foreground">{label}</span>
        <span
          title={text ?? undefined}
          className={cn(
            "line-clamp-2 break-words",
            text ? "font-semibold" : "text-muted-foreground"
          )}
        >
          {text ? text.charAt(0).toUpperCase() + text.slice(1) : empty}
        </span>
      </div>
      <Button variant="outline" size="sm" onClick={onChoose}>
        {text ? "Change" : "Choose"}
      </Button>
      {onClear ? (
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={`Clear ${label.toLowerCase()}`}
          onClick={onClear}
        >
          <XIcon />
        </Button>
      ) : null}
    </div>
  )
}

function Limit({ text, onRemove }: { text: string; onRemove: () => void }) {
  return (
    <li className="flex max-w-full min-w-0 items-center rounded-lg border bg-accent pl-3 text-accent-foreground">
      <span className="truncate">{text}</span>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={`Remove: ${text}`}
        onClick={onRemove}
      >
        <XIcon />
      </Button>
    </li>
  )
}

/** What the answer leaves open, so that "no chain" is never taken for more than it says. */
function Notes({
  found,
  twoEnds,
  max,
  onLonger,
}: {
  found: ExploreChains
  twoEnds: boolean
  max: number
  onLonger: () => void
}) {
  const notes: React.ReactNode[] = []
  if (found.from === 0 || (twoEnds && found.to === 0))
    notes.push(
      `${found.from === 0 ? "The start" : "The other end"} has no entities now, so nothing can be connected to it.`
    )
  else if (!twoEnds && found.from === 1)
    notes.push(
      "There is only one entity here. Choose what it should be connected to."
    )
  if (found.both)
    notes.push(
      `At both ends already: ${found.in_both.map(nameOfThing).join(", ")}${
        found.both > found.in_both.length
          ? ` and ${(found.both - found.in_both.length).toLocaleString("en")} more`
          : ""
      }.`
    )
  if (found.stopped)
    notes.push(
      `${
        found.stopped === "size"
          ? "The search stopped, because too much lies between them."
          : "The search stopped after 20 seconds."
      } ${
        found.searched
          ? `Every chain of up to ${links(found.searched)} was looked at; longer ones can exist.`
          : "Not even all direct links were looked at."
      } Narrow the ends, choose one kind of link, or go round more.`
    )
  const longer =
    !found.stopped && !found.chains.length && found.from > 0 && max < MAX_LINKS
  if (!notes.length && !longer) return null
  return (
    <div className="flex flex-col items-start gap-2 border-b px-4 py-3 text-text-secondary">
      {notes.map((note, n) => (
        <p key={n}>{note}</p>
      ))}
      {longer ? (
        <Button variant="outline" size="sm" onClick={onLonger}>
          Look for up to {links(MAX_LINKS)}
        </Button>
      ) : null}
    </div>
  )
}

/** What connects so much that chains went round it, to go through after all. */
function Hubs({
  found,
  onThrough,
}: {
  found: ExploreChains
  onThrough: (id: string) => void
}) {
  if (!found.hubs.length) return null
  const more = found.hubs_total - found.hubs.length
  return (
    <details className="-mt-px border-t" open={found.chains.length === 0}>
      <summary className="cursor-pointer px-4 py-2.5 text-sm font-semibold">
        Went round {found.hubs_total.toLocaleString("en")} that{" "}
        {found.hubs_total === 1 ? "connects" : "connect"} too much
      </summary>
      <ul className="divide-y border-t">
        {found.hubs.map(({ thing, value, n }) => (
          <li
            key={
              thing?.id ?? `${value?.case_id} ${value?.kind} ${value?.value}`
            }
            className="flex items-center gap-3 px-4 py-2"
          >
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="break-words">
                {thing ? nameOfThing(thing) : value?.value}
              </span>
              <span className="text-sm text-muted-foreground">
                {thing
                  ? `${schemaLabel(thing.schema)}, ${links(n)}`
                  : `${value?.kind}, shared by ${n.toLocaleString("en")} entities`}
              </span>
            </span>
            {thing ? (
              <Button
                variant="outline"
                size="sm"
                aria-label={`Go through ${nameOfThing(thing)}`}
                onClick={() => onThrough(thing.id)}
              >
                Go through it
              </Button>
            ) : null}
          </li>
        ))}
      </ul>
      {more > 0 ? (
        <p className="border-t px-4 py-2 text-sm text-muted-foreground">
          And {more.toLocaleString("en")} more, less connected ones.
        </p>
      ) : null}
    </details>
  )
}
