import * as React from "react"
import { useInfiniteQuery, useQuery } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  getEntityOptions,
  getTimelineOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { evidenceInfiniteOptions } from "@/api/infinite"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { usePresentProps } from "@/features/explore/facets"
import { autoColumns, entities } from "@/features/explore/model"
import { Choice } from "@/features/explore/parts"
import { useSavedSets } from "@/features/explore/saved-sets"
import { useVocabulary, useWords } from "@/features/explore/use-words"
import { propLabel } from "@/features/graph/model"
import { PickList } from "@/features/report/pick-list"
import { formatBytes, shortHash } from "@/lib/format"
import { EntitySearch } from "./entity-search"
import {
  KIND_HELP,
  KIND_LABEL,
  MAX_COLUMNS,
  MAX_ROWS,
  type Block,
  type BlockOf,
  type LiveKind,
  type NewBlock,
} from "./model"
import { readChoice, setFrom } from "./set-choice"
import { SetPick } from "./set-pick"

const DEFAULT_ROWS = 50
/** What the API takes when nothing else is said. */
const DEFAULT_LINKS = 5
const MOST_LINKS = 8

/**
 * Says what a block shows, for a new one or one that is there. The heading or caption stays as it
 * is: it is written on the page.
 */
export function BlockForm({
  caseId,
  kind,
  block,
  onClose,
  onDone,
}: {
  caseId: string
  kind: LiveKind
  block?: Block
  onClose: () => void
  onDone: (block: NewBlock) => void
}) {
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>
            {block ? "Change" : "Add"} {KIND_LABEL[kind].toLowerCase()}
          </DialogTitle>
          <DialogDescription>
            {KIND_HELP[kind]}. It shows what the case has now, and stays up to
            date.
          </DialogDescription>
        </DialogHeader>
        <Form
          caseId={caseId}
          kind={kind}
          block={block}
          onClose={onClose}
          onDone={onDone}
        />
      </DialogContent>
    </Dialog>
  )
}

type FormProps<K extends LiveKind> = {
  caseId: string
  block?: BlockOf<K>
  onClose: () => void
  onDone: (block: NewBlock) => void
}

function Form({
  kind,
  block,
  ...rest
}: Omit<FormProps<"entity">, "block"> & { kind: LiveKind; block?: Block }) {
  const is = <K extends LiveKind>(k: K) =>
    block?.kind === k ? (block as BlockOf<K>) : undefined
  switch (kind) {
    case "entity":
      return <EntityForm {...rest} block={is("entity")} />
    case "set":
      return <TableForm {...rest} block={is("set")} />
    case "chain":
      return <ChainForm {...rest} block={is("chain")} />
    case "map":
      return <MapForm {...rest} block={is("map")} />
    case "evidence":
      return <EvidenceForm {...rest} block={is("evidence")} />
    case "timeline":
      return <TimelineForm {...rest} block={is("timeline")} />
  }
}

function Shell({
  isNew,
  ready,
  onClose,
  onSubmit,
  children,
}: {
  isNew: boolean
  ready: boolean
  onClose: () => void
  onSubmit: () => void
  children: React.ReactNode
}) {
  return (
    <form
      className="flex min-w-0 flex-col gap-4"
      onSubmit={(e) => {
        e.preventDefault()
        // The page around it can have a form of its own.
        e.stopPropagation()
        if (ready) onSubmit()
      }}
    >
      {children}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onClose}>
          Cancel
        </Button>
        <Button type="submit" disabled={!ready}>
          {isNew ? "Add" : "Change"}
        </Button>
      </DialogFooter>
    </form>
  )
}

function EntityForm({ caseId, block, onClose, onDone }: FormProps<"entity">) {
  const [ids, setIds] = React.useState(block ? [block.entity] : [])
  const [show, setShow] = React.useState(block?.props ? "some" : "all")
  const [props, setProps] = React.useState<ReadonlySet<string>>(
    new Set(block?.props ?? [])
  )
  const id = ids.at(0)
  const entity = useQuery({
    ...getEntityOptions({ path: { entity_id: id ?? "" } }),
    enabled: id !== undefined,
  })
  const has = Object.entries(entity.data?.properties ?? {})
  // Of a thing chosen before, one that this one hasn't got is left out.
  const chosen = [...props].filter(
    (p) => block?.props?.includes(p) || has.some(([name]) => name === p)
  )
  return (
    <Shell
      isNew={!block}
      ready={id !== undefined && (show === "all" || chosen.length > 0)}
      onClose={onClose}
      onSubmit={() =>
        id &&
        onDone({
          kind: "entity",
          entity: id,
          ...(show === "some" ? { props: chosen } : {}),
        })
      }
    >
      <EntitySearch
        caseId={caseId}
        label="Entity"
        ids={ids}
        onChange={setIds}
      />
      {id ? (
        <Choice
          label="Show"
          value={show}
          options={[
            { value: "all", label: "All its values" },
            { value: "some", label: "The values I choose" },
          ]}
          onChange={setShow}
        />
      ) : null}
      {id && show === "some" ? (
        entity.isPending ? (
          <Skeleton className="h-24 w-full" />
        ) : (
          <PickList
            label="Values"
            items={[
              ...has.map(([name, values]) => ({
                id: name,
                label: propLabel(name),
                detail:
                  values.length === 1 ? "1 value" : `${values.length} values`,
              })),
              ...chosen
                .filter((p) => !has.some(([name]) => name === p))
                .map((p) => ({
                  id: p,
                  label: propLabel(p),
                  detail: "no value now",
                })),
            ]}
            picked={new Set(chosen)}
            onChange={setProps}
            empty="It has no values yet."
          />
        )
      ) : null}
    </Shell>
  )
}

function TableForm({ caseId, block, onClose, onDone }: FormProps<"set">) {
  const id = React.useId()
  const [choice, setChoice] = React.useState(() =>
    readChoice(block?.set ?? setFrom(NO_SET, caseId, undefined), caseId)
  )
  /** None picked by hand: those that fit what is chosen. */
  const [picked, setPicked] = React.useState<string[] | null>(
    block ? (block.columns ?? []) : null
  )
  const [rows, setRows] = React.useState(String(block?.limit ?? DEFAULT_ROWS))
  const set = setFrom(choice, caseId, block?.set)
  const vocabulary = useVocabulary()
  const words = useWords([], caseId)
  const saved = useSavedSets(caseId, choice.from === "saved")
  const present = usePresentProps(set ?? { ids: [] })
  const fitting =
    choice.from === "saved"
      ? (saved.data?.items.find((s) => s.id === choice.saved)?.columns ?? [])
      : set && "find" in set
        ? autoColumns(set.find.where, vocabulary.data)
        : []
  const columns = (picked ?? fitting).slice(0, MAX_COLUMNS)
  const limit = Number(rows)
  const okRows = Number.isInteger(limit) && limit >= 1 && limit <= MAX_ROWS
  // The name is the first column anyway.
  const offered = new Map(
    present.filter((p) => p.name !== "name").map((p) => [p.name, p.n])
  )
  // An order that the Explorer gave it stays while it is about the same entities.
  const sort = choice.from === "search" ? block?.sort : undefined
  return (
    <Shell
      isNew={!block}
      ready={set !== undefined && okRows}
      onClose={onClose}
      onSubmit={() =>
        set &&
        onDone({
          kind: "set",
          set,
          columns,
          limit,
          ...(sort?.length ? { sort } : {}),
        })
      }
    >
      <SetPick
        caseId={caseId}
        label="Rows"
        offer={["type", "saved", "chosen"]}
        value={choice}
        was={block?.set}
        onChange={(next) => {
          setChoice(next)
          // Other entities have other columns.
          if (next.from !== "search") setPicked(null)
        }}
      />
      {set ? (
        <Field>
          <span className="text-sm font-medium">
            Columns beside name and type
          </span>
          <PickList
            label="Columns"
            items={[
              ...columns.filter((c) => !offered.has(c)),
              ...offered.keys(),
            ].map((name) => ({
              id: name,
              label: words.prop(name),
              detail: entities(offered.get(name) ?? 0),
            }))}
            picked={new Set(columns)}
            onChange={(next) => setPicked([...next].slice(0, MAX_COLUMNS))}
            empty="These entities have no values yet."
          />
          <FieldDescription>
            At most {MAX_COLUMNS}, in the order you tick them.
          </FieldDescription>
        </Field>
      ) : null}
      <Field>
        <FieldLabel htmlFor={`${id}-rows`}>Rows at most</FieldLabel>
        <Input
          id={`${id}-rows`}
          type="number"
          min={1}
          max={MAX_ROWS}
          className="w-28"
          value={rows}
          aria-invalid={!okRows}
          onChange={(e) => setRows(e.target.value)}
        />
      </Field>
    </Shell>
  )
}

const NO_SET = {
  from: "type",
  type: "",
  saved: "",
  ids: [],
} as const satisfies {
  from: "type"
  type: string
  saved: string
  ids: never[]
}

function MapForm({ caseId, block, onClose, onDone }: FormProps<"map">) {
  const [choice, setChoice] = React.useState(() =>
    readChoice(block?.set ?? setFrom(NO_SET, caseId, undefined), caseId)
  )
  const set = setFrom(choice, caseId, block?.set)
  return (
    <Shell
      isNew={!block}
      ready={set !== undefined}
      onClose={onClose}
      onSubmit={() =>
        set &&
        onDone({
          kind: "map",
          set,
          ...(block?.view ? { view: block.view } : {}),
        })
      }
    >
      <SetPick
        caseId={caseId}
        label="Places"
        offer={["type", "saved", "chosen"]}
        value={choice}
        was={block?.set}
        onChange={setChoice}
      />
      <p className="text-muted-foreground">
        Only entities with coordinates of their own are on the map.
      </p>
    </Shell>
  )
}

function ChainForm({ caseId, block, onClose, onDone }: FormProps<"chain">) {
  const was = block?.chains
  const [from, setFromEnd] = React.useState(() =>
    readChoice(was?.from ?? { ids: [] }, caseId)
  )
  const [to, setTo] = React.useState(() =>
    readChoice(was ? was.to : { ids: [] }, caseId)
  )
  const [links, setLinks] = React.useState(
    String(was?.max_links ?? DEFAULT_LINKS)
  )
  const start = setFrom(from, caseId, was?.from)
  const end = setFrom(to, caseId, was?.to)
  return (
    <Shell
      isNew={!block}
      ready={
        start !== undefined &&
        (end !== undefined ||
          // One thing alone has nothing to be linked with.
          (to.from === "none" && !("ids" in start && start.ids.length < 2)))
      }
      onClose={onClose}
      onSubmit={() => {
        if (!start) return
        // What another screen set, such as the links it goes by, stays.
        const rest = { ...was }
        delete rest.to
        onDone({
          kind: "chain",
          chains: {
            ...rest,
            from: start,
            ...(end ? { to: end } : {}),
            max_links: Number(links),
          },
        })
      }}
    >
      <SetPick
        caseId={caseId}
        label="From"
        offer={["chosen", "saved"]}
        value={from}
        was={was?.from}
        onChange={setFromEnd}
      />
      <SetPick
        caseId={caseId}
        label="To"
        offer={["chosen", "saved", "none"]}
        value={to}
        was={was?.to}
        onChange={setTo}
      />
      <Choice
        label="Links between them, at most"
        value={links}
        options={Array.from({ length: MOST_LINKS }, (_, n) => ({
          value: String(n + 1),
          label: String(n + 1),
        }))}
        onChange={setLinks}
      />
      <p className="text-muted-foreground">
        The shortest chains are shown. One end can be several entities.
      </p>
    </Shell>
  )
}

function EvidenceForm({
  caseId,
  block,
  onClose,
  onDone,
}: FormProps<"evidence">) {
  const name = React.useId()
  const [sha, setSha] = React.useState(block?.sha256)
  const [filter, setFilter] = React.useState("")
  const evidence = useInfiniteQuery(evidenceInfiniteOptions(caseId))
  const items = (evidence.data?.pages ?? [])
    .flatMap((p) => p.items)
    // A report isn't evidence for one.
    .filter((i) => i.adapter !== "case_export")
  const wanted = filter.trim().toLowerCase()
  const shown = items.filter((i) =>
    `${i.original_name ?? ""} ${i.mime} ${i.sha256} ${i.source_url ?? ""}`
      .toLowerCase()
      .includes(wanted)
  )
  return (
    <Shell
      isNew={!block}
      ready={sha !== undefined}
      onClose={onClose}
      onSubmit={() => sha && onDone({ kind: "evidence", sha256: sha })}
    >
      {evidence.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : evidence.isError ? (
        <p className="text-destructive">{errorMessage(evidence.error)}</p>
      ) : items.length === 0 && !evidence.hasNextPage ? (
        <p className="text-muted-foreground">
          The case has no evidence files yet. Upload one in the Evidence tab.
        </p>
      ) : (
        <>
          <Input
            type="search"
            aria-label="Filter evidence"
            placeholder="Filter"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.preventDefault()
            }}
          />
          <ul
            aria-label="Evidence"
            className="max-h-80 divide-y overflow-y-auto rounded-lg border"
          >
            {shown.map((item) => (
              <li key={item.sha256}>
                <label className="flex cursor-pointer items-center gap-3 px-3 py-2 hover:bg-muted/50">
                  <input
                    type="radio"
                    name={name}
                    className="size-4 shrink-0 accent-primary"
                    checked={sha === item.sha256}
                    onChange={() => setSha(item.sha256)}
                  />
                  {item.mime.startsWith("image/") ? (
                    <img
                      src={`/api/evidence/${item.sha256}/content?case_id=${encodeURIComponent(caseId)}`}
                      alt=""
                      loading="lazy"
                      className="size-10 shrink-0 rounded-md bg-media object-cover"
                    />
                  ) : null}
                  <span className="min-w-0 flex-1 truncate">
                    {item.original_name ?? shortHash(item.sha256)}
                  </span>
                  <span className="shrink-0 text-sm text-muted-foreground">
                    {item.mime}, {formatBytes(item.size)}
                  </span>
                </label>
              </li>
            ))}
            {shown.length === 0 ? (
              <li className="px-3 py-2 text-muted-foreground">
                Nothing matches the filter.
              </li>
            ) : null}
          </ul>
          {evidence.hasNextPage ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="w-fit"
              disabled={evidence.isFetchingNextPage}
              onClick={() => void evidence.fetchNextPage()}
            >
              Show more
            </Button>
          ) : null}
        </>
      )}
    </Shell>
  )
}

function TimelineForm({
  caseId,
  block,
  onClose,
  onDone,
}: FormProps<"timeline">) {
  const [show, setShow] = React.useState(block?.media ? "some" : "all")
  const [media, setMedia] = React.useState<ReadonlySet<string>>(
    new Set(block?.media ?? [])
  )
  const timeline = useQuery(getTimelineOptions({ path: { case_id: caseId } }))
  return (
    <Shell
      isNew={!block}
      ready={show === "all" || media.size > 0}
      onClose={onClose}
      onSubmit={() =>
        onDone({
          kind: "timeline",
          ...(show === "some" ? { media: [...media] } : {}),
        })
      }
    >
      <Choice
        label="Show"
        value={show}
        options={[
          { value: "all", label: "All images and videos of the case" },
          { value: "some", label: "The ones I choose" },
        ]}
        onChange={setShow}
      />
      {show === "all" ? null : timeline.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : timeline.isError ? (
        <p className="text-destructive">{errorMessage(timeline.error)}</p>
      ) : (
        <PickList
          label="Images and videos"
          items={timeline.data.items.map((i) => ({
            id: i.sha256,
            label: i.name ?? shortHash(i.sha256),
            detail: i.mime,
          }))}
          picked={media}
          onChange={setMedia}
          empty="The case has no images or videos yet."
        />
      )}
    </Shell>
  )
}
