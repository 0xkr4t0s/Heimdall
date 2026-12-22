import * as React from "react"
import { useQuery } from "@tanstack/react-query"
import { useNavigate, useParams } from "@tanstack/react-router"
import {
  ArrowRightIcon,
  FolderIcon,
  LayersIcon,
  MessageCircleQuestionMarkIcon,
  PlayIcon,
  SearchIcon,
  Share2Icon,
} from "lucide-react"
import { toast } from "sonner"

import { errorMessage } from "@/api/errors"
import {
  getCaseOptions,
  listAdaptersOptions,
  listCasesOptions,
  listEntitiesOptions,
  listPivotsOptions,
  searchOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import type { CaseOut, PivotOut } from "@/api/gen/types.gen"
import {
  Command,
  CommandDialog,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command"
import { useAsk, useOpenQuestion } from "@/features/ask/use-questions"
import { errorText } from "@/features/explore/queries"
import { schemaLabel } from "@/features/graph/model"
import {
  pivotBlocked,
  pivotValue,
  useRunPivot,
} from "@/features/graph/use-run-pivot"
import { NewJobDialog } from "@/features/jobs/new-job-dialog"
import { useDebounced } from "@/hooks/use-debounced"
import { SelectionContext, type PaletteSelection } from "./selection"

const CASES_SHOWN = 6
const ENTITIES_SHOWN = 6
const MIN_SEARCH = 2
const SEARCH_DELAY_MS = 200

const PAGES = [
  { to: "/", label: "Waiting for you" },
  { to: "/cases", label: "Cases" },
  { to: "/explore", label: "Explorer" },
  { to: "/explore/connections", label: "Connections" },
  { to: "/ask", label: "Questions" },
  { to: "/search", label: "Search" },
  { to: "/map", label: "Map" },
  { to: "/monitors", label: "Monitors" },
  { to: "/adapters", label: "Adapter health" },
  { to: "/code", label: "Code" },
  { to: "/settings", label: "Settings" },
] as const

const CASE_PAGES = [
  { to: "/cases/$caseId", label: "Case overview" },
  { to: "/cases/$caseId/graph", label: "Case graph" },
  { to: "/cases/$caseId/explore", label: "Case explorer" },
  { to: "/cases/$caseId/graph/connections", label: "Case connections" },
  { to: "/cases/$caseId/ask", label: "Case questions" },
  { to: "/cases/$caseId/proposals", label: "Case proposals" },
  { to: "/cases/$caseId/map", label: "Case map" },
  { to: "/cases/$caseId/timeline", label: "Case timeline" },
  { to: "/cases/$caseId/incidents", label: "Case incidents" },
  { to: "/cases/$caseId/evidence", label: "Case evidence" },
  { to: "/cases/$caseId/jobs", label: "Case jobs" },
  { to: "/cases/$caseId/notes", label: "Case notes" },
  { to: "/cases/$caseId/dossiers", label: "Case dossiers" },
  { to: "/cases/$caseId/report", label: "Case report" },
  { to: "/cases/$caseId/reverse-search", label: "Reverse search" },
] as const

type Item = {
  /** Unique in the palette. */
  id: string
  icon: React.ComponentType
  label: string
  hint?: string
  disabled?: boolean
  run: () => void
}
type Group = { heading: string; items: Item[]; note?: string }

/** True when every word typed is somewhere in the text. */
function matches(query: string, ...text: string[]): boolean {
  const haystack = text.join(" ").toLowerCase()
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => haystack.includes(word))
}

// UI-004: ⌘K or Ctrl+K anywhere in the app. Jump to a case, a page or an entity, start a tool in
// the open case, run one on the entity open in the graph, or ask in plain words (AI-015).
export function CommandPaletteProvider({
  children,
}: {
  children: (openPalette: () => void) => React.ReactNode
}) {
  // Counts the openings: each one starts with an empty box, also while the last one fades out.
  const [opening, setOpening] = React.useState(0)
  const [open, setOpen] = React.useState(false)
  const [selection, setSelection] = React.useState<PaletteSelection | null>(
    null
  )
  // The tool whose form is open, in the case it was picked in.
  const [job, setJob] = React.useState<{
    caseId: string
    adapter: string
  } | null>(null)

  React.useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.key.toLowerCase() !== "k" ||
        !(event.metaKey || event.ctrlKey) ||
        event.altKey ||
        event.shiftKey ||
        event.defaultPrevented
      )
        return
      event.preventDefault()
      if (event.repeat) return
      // A dialog that is already open keeps the screen: the palette would leave it half done.
      const busy = document.querySelector(
        "[role=dialog]:not([data-closed]), [role=alertdialog]:not([data-closed])"
      )
      if (!busy) setOpening((n) => n + 1)
      setOpen((now) => !now && !busy)
    }
    window.addEventListener("keydown", onKeyDown)
    return () => window.removeEventListener("keydown", onKeyDown)
  }, [])

  return (
    <SelectionContext value={setSelection}>
      {children(() => {
        setOpening((n) => n + 1)
        setOpen(true)
      })}
      <CommandDialog
        open={open}
        onOpenChange={setOpen}
        description="Jump to a case, a page or an entity, run a tool, or ask a question"
        className="sm:max-w-xl"
      >
        <Palette
          key={opening}
          selection={selection}
          onClose={() => setOpen(false)}
          onNewJob={(caseId, adapter) => setJob({ caseId, adapter })}
        />
      </CommandDialog>
      {job ? (
        <NewJobDialog
          key={`${job.caseId}:${job.adapter}`}
          caseId={job.caseId}
          adapter={job.adapter}
          open
          onOpenChange={(next) => {
            if (!next) setJob(null)
          }}
        />
      ) : null}
    </SelectionContext>
  )
}

function Palette({
  selection,
  onClose,
  onNewJob,
}: {
  selection: PaletteSelection | null
  onClose: () => void
  onNewJob: (caseId: string, adapter: string) => void
}) {
  const navigate = useNavigate()
  const { caseId, entityId } = useParams({ strict: false })
  const [input, setInput] = React.useState("")
  // The item the operator moved to. Until they move, the first one is highlighted, also when
  // entities arrive after the rest.
  const [picked, setPicked] = React.useState<string | null>(null)
  const moved = React.useRef(false)
  const query = input.trim()
  const searched = useDebounced(query, SEARCH_DELAY_MS)
  const searching = query.length >= MIN_SEARCH

  const cases = useQuery(listCasesOptions())
  const kase = useQuery({
    ...getCaseOptions({ path: { case_id: caseId ?? "" } }),
    enabled: caseId !== undefined,
  })
  const adapters = useQuery({
    ...listAdaptersOptions(),
    enabled: caseId !== undefined,
  })
  // On a page of no case (one thing across cases, the Explorer) the selection says which it is.
  const pivotCase = useQuery({
    ...getCaseOptions({ path: { case_id: selection?.caseId ?? "" } }),
    enabled: selection !== null,
  })
  const pivots = useQuery({
    ...listPivotsOptions({ path: { entity_id: selection?.entityId ?? "" } }),
    enabled: selection !== null,
  })
  // The open case's entities match on any part of the name; other cases' go through the global
  // search, which matches whole words. It can answer with this case's hits too, so in a case it is
  // asked for more.
  const entitiesHere = useQuery({
    ...listEntitiesOptions({
      path: { case_id: caseId ?? "" },
      query: { q: searched.slice(0, 200), limit: ENTITIES_SHOWN },
    }),
    enabled: caseId !== undefined && searched.length >= MIN_SEARCH,
  })
  const entities = useQuery({
    ...searchOptions({
      query: {
        q: searched,
        kind: ["entity"],
        limit: ENTITIES_SHOWN * (caseId ? 3 : 1),
      },
    }),
    enabled: searched.length >= MIN_SEARCH,
  })
  const pivot = useRunPivot(selection?.onJobStarted ?? (() => {}))

  const asking = useAsk()
  const openQuestion = useOpenQuestion()
  const ask = async (inCase?: string) => {
    try {
      const { id } = await asking.mutateAsync({
        body: { question: query, ...(inCase ? { case_ids: [inCase] } : {}) },
      })
      await openQuestion(id, inCase)
    } catch (e) {
      toast.error(`The question wasn't asked: ${errorText(e)}`)
    }
  }

  const archived = kase.data?.status === "archived"

  const caseItem = (c: CaseOut): Item => ({
    id: `case:${c.id}`,
    icon: FolderIcon,
    label: c.title,
    hint: c.status === "archived" ? "Archived" : undefined,
    run: () =>
      void navigate({ to: "/cases/$caseId", params: { caseId: c.id } }),
  })
  const pivotItem = (p: PivotOut): Item => {
    const blocked =
      pivotCase.data?.status === "archived"
        ? "reopen the case to run jobs"
        : pivotBlocked(p, pivotCase.data?.noisy_actions ?? false)
    return {
      id: `pivot:${p.adapter}:${p.kind}:${p.value}`,
      icon: PlayIcon,
      label: p.title,
      hint: blocked ? `Off: ${blocked}` : pivotValue(p),
      disabled: blocked !== null || !pivotCase.data,
      run: () => {
        if (selection) void pivot.run(selection.caseId, p)
      },
    }
  }
  const entityItem = (
    entity: { id: string; caption: string; schema: string; caseId: string },
    caseTitle?: string
  ): Item => ({
    id: `entity:${entity.id}`,
    // The open case's in its graph; any other on its own page, which has every case that knows it.
    icon: entity.caseId === caseId ? Share2Icon : LayersIcon,
    label: entity.caption || schemaLabel(entity.schema),
    hint: [schemaLabel(entity.schema), caseTitle].filter(Boolean).join(", "),
    run: () =>
      entity.caseId === caseId
        ? void navigate({
            to: "/cases/$caseId/graph",
            params: { caseId: entity.caseId },
            search: { root: entity.id },
          })
        : void navigate({
            to: "/entities/$entityId",
            params: { entityId: entity.id },
          }),
  })
  // What to say when a search shows no entities.
  const entityNote = (
    result: { isPending: boolean; isError: boolean; error: unknown },
    found: number,
    none: string
  ): string | undefined => {
    if (found > 0) return undefined
    if (searched !== query || result.isPending) return "Searching…"
    if (result.isError) return errorMessage(result.error)
    return none
  }

  const allCases = cases.data?.items ?? []
  const foundCases = [
    ...allCases.filter((c) => c.status !== "archived"),
    ...allCases.filter((c) => c.status === "archived" && query),
  ].filter((c) => c.id !== caseId && matches(query, c.title, ...c.tags))

  const groups: Group[] = []
  if (selection) {
    const items = (pivots.data ?? [])
      // By the tool's name only: typing the entity's own name must not leave Enter on a lookup.
      .filter((p) => matches(query, "run", p.title, p.adapter))
      .map(pivotItem)
    groups.push({
      heading: `Run on ${selection.caption}`,
      items,
      note:
        query || items.length
          ? undefined
          : pivots.isPending
            ? "Loading tools…"
            : pivots.isError
              ? errorMessage(pivots.error)
              : "No tool takes this entity as input yet.",
    })
    if (selection.entityId !== entityId && matches(query, "see across cases"))
      groups.push({
        heading: "Open entity",
        items: [
          {
            id: "across",
            icon: LayersIcon,
            label: `See ${selection.caption} across cases`,
            run: () =>
              void navigate({
                to: "/entities/$entityId",
                params: { entityId: selection.entityId },
              }),
          },
        ],
      })
  }
  groups.push({
    heading: "Cases",
    items: foundCases.slice(0, CASES_SHOWN).map(caseItem),
    note: cases.isError ? errorMessage(cases.error) : undefined,
  })
  if (searching) {
    // Hits for an earlier query stay hidden, so Enter never opens one of them.
    const fresh = searched === query
    if (caseId) {
      const here = fresh ? (entitiesHere.data?.items ?? []) : []
      groups.push({
        heading: "Entities in this case",
        items: here.map((e) => entityItem({ ...e, caseId })),
        note: entityNote(entitiesHere, here.length, "None found."),
      })
    }
    const others = (fresh ? (entities.data?.items ?? []) : [])
      .filter((hit) => hit.case_id !== caseId)
      .slice(0, ENTITIES_SHOWN)
    groups.push({
      heading: caseId ? "Entities in other cases" : "Entities",
      items: others.map((hit) =>
        entityItem(
          {
            id: hit.id,
            caption: hit.title,
            schema: hit.entity_schema ?? "Entity",
            caseId: hit.case_id,
          },
          hit.case_title
        )
      ),
      note: caseId
        ? undefined
        : entityNote(
            entities,
            others.length,
            "None found. Entities match on whole words here."
          ),
    })
  }
  if (caseId) {
    groups.push({
      heading: "This case",
      items: CASE_PAGES.filter((p) => matches(query, p.label)).map((p) => ({
        id: `page:${p.to}`,
        icon: ArrowRightIcon,
        label: p.label,
        run: () => void navigate({ to: p.to, params: { caseId } }),
      })),
    })
    // Every tool would bury the rest, so they show once the operator types.
    if (query && kase.data && !archived)
      groups.push({
        heading: "Run a tool in this case",
        items: (adapters.data ?? [])
          .filter((a) => a.enabled && matches(query, "run", a.title, a.name))
          .map((a) => ({
            id: `tool:${a.name}`,
            icon: PlayIcon,
            label: a.title,
            run: () => onNewJob(caseId, a.name),
          })),
      })
  }
  groups.push({
    heading: "Go to",
    items: PAGES.filter((p) => matches(query, p.label)).map((p) => ({
      id: `page:${p.to}`,
      icon: ArrowRightIcon,
      label: p.label,
      run: () => void navigate({ to: p.to }),
    })),
  })
  // Asking costs money, so Enter does it only for what is written as a question; anything else has
  // to be moved to, after the search for its words.
  // Nor may it ask every case, which goes to a hosted model, when the open case isn't for one.
  const askable = !caseId || kase.data?.llm_policy === "hosted"
  const asksFirst = askable && query.endsWith("?")
  const asks: Group = {
    heading: "Ask",
    items: [
      ...(caseId
        ? [
            {
              id: "ask:case",
              icon: MessageCircleQuestionMarkIcon,
              label: `Ask this case “${query}”`,
              hint:
                kase.data && kase.data.llm_policy !== "hosted"
                  ? "Off: its AI choice"
                  : undefined,
              disabled: !askable,
              run: () => void ask(caseId),
            },
          ]
        : []),
      {
        id: "ask:all",
        icon: MessageCircleQuestionMarkIcon,
        label: `Ask every case “${query}”`,
        run: () => void ask(),
      },
    ],
  }
  if (asksFirst) groups.unshift(asks)
  if (query)
    groups.push({
      heading: "Search",
      items: [
        {
          id: "search",
          icon: SearchIcon,
          label: `Search everything for “${query}”`,
          run: () => void navigate({ to: "/search", search: { q: query } }),
        },
      ],
    })

  if (!asksFirst && /\s/.test(query)) groups.push(asks)

  const enabled = groups.flatMap((g) => g.items).filter((i) => !i.disabled)
  const highlighted =
    enabled.find((i) => i.id === picked)?.id ?? enabled[0]?.id ?? ""

  return (
    <Command
      label="Command palette"
      shouldFilter={false}
      // Ctrl+K closes the palette; cmdk's vim keys would also move the highlight.
      vimBindings={false}
      loop
      value={highlighted}
      onValueChange={(id) => {
        // cmdk also reports its own resets to the first item.
        if (moved.current) setPicked(id)
      }}
      onKeyDownCapture={(e) => {
        if (["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key))
          moved.current = true
      }}
      onPointerMoveCapture={() => {
        moved.current = true
      }}
    >
      <CommandInput
        autoFocus
        maxLength={500}
        placeholder="Jump to a case, find an entity, run a tool, ask"
        value={input}
        onValueChange={(next) => {
          moved.current = false
          setPicked(null)
          setInput(next)
        }}
      />
      <CommandList className="max-h-[min(26rem,60vh)]">
        {groups
          .filter((g) => g.items.length > 0 || g.note)
          .map((g) => (
            <CommandGroup key={g.heading} heading={g.heading}>
              {g.items.map(({ icon: Icon, ...item }) => (
                <CommandItem
                  key={item.id}
                  value={item.id}
                  disabled={item.disabled}
                  onSelect={() => {
                    onClose()
                    item.run()
                  }}
                >
                  <Icon />
                  <span className="min-w-0 flex-1 truncate">{item.label}</span>
                  {item.hint ? (
                    <span className="max-w-[45%] shrink-0 truncate text-xs text-muted-foreground">
                      {item.hint}
                    </span>
                  ) : null}
                </CommandItem>
              ))}
              {g.note ? (
                <p className="px-2 py-1.5 text-base text-muted-foreground">
                  {g.note}
                </p>
              ) : null}
            </CommandGroup>
          ))}
      </CommandList>
    </Command>
  )
}
