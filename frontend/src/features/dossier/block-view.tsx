import type * as React from "react"
import { Link } from "@tanstack/react-router"
import {
  ArrowDownIcon,
  ArrowUpIcon,
  ExternalLinkIcon,
  GripVerticalIcon,
  PencilIcon,
  PlusIcon,
  Trash2Icon,
} from "lucide-react"

import { errorMessage } from "@/api/errors"
import type { DossierLiveBlock } from "@/api/gen/types.gen"
import { Button, buttonVariants } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Textarea } from "@/components/ui/textarea"
import { searchOf } from "@/features/connections/model"
import { cn } from "@/lib/utils"
import { AddMenu } from "./add-menu"
import { Changes } from "./changes"
import { LiveView } from "./live"
import { liveBlockKey } from "./live-query"
import {
  explorerSearch,
  KIND_LABEL,
  type Block,
  type Kind,
  type LiveKind,
} from "./model"
import { TextBlock } from "./text-block"

export type LiveState = {
  data: DossierLiveBlock | null | undefined
  error: unknown
  /** It is being read, or was changed and waits to be saved first. */
  waiting: boolean
}

export type BlockActions = {
  /** `delay`: more of it is still being typed. */
  onChange: (block: Block, delay?: boolean) => void
  onEdit: () => void
  onEditing: (editing: boolean) => void
  onInsert: (kind: LiveKind, text: string, at: number) => void
  onAddBelow: (kind: Kind) => void
  /** To the place before or after its neighbour. */
  onMove: (by: -1 | 1) => void
  onRemove: () => void
}

/** What a block is called where it is only named. */
export function blockName(block: Block): string {
  const own =
    block.kind === "text"
      ? block.text
          .trim()
          .split("\n")[0]
          .replace(/^(#{1,3}|-) /, "")
      : "heading" in block
        ? block.heading
        : "caption" in block
          ? block.caption
          : undefined
  const label = KIND_LABEL[block.kind]
  return own ? `${label}: ${own.slice(0, 60)}` : label
}

const MAX_HEADING = 300
const MAX_CAPTION = 2_000

export function BlockView({
  caseId,
  dossierId,
  block,
  position,
  live,
  problem,
  editing,
  readOnly,
  dragHandle,
  actions,
}: {
  caseId: string
  dossierId: string
  block: Block
  position: { at: number; of: number }
  live: LiveState | undefined
  /** Why the API doesn't take it. */
  problem: string | undefined
  editing: boolean
  readOnly: boolean
  dragHandle: React.ComponentProps<"button">
  actions: BlockActions
}) {
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {readOnly ? null : (
        <Tools
          caseId={caseId}
          block={block}
          position={position}
          dragHandle={dragHandle}
          actions={actions}
        />
      )}
      {/* The block's own answer says the same, once there is one. */}
      {problem && !live?.data?.problem ? (
        <p role="alert" className="text-destructive">
          This block needs a change: {problem}
        </p>
      ) : null}
      {block.kind === "text" ? (
        <TextBlock
          text={block.text}
          editing={editing}
          readOnly={readOnly}
          onEditing={actions.onEditing}
          onChange={(text) => actions.onChange({ ...block, text }, true)}
          onInsert={actions.onInsert}
        />
      ) : (
        <>
          {block.kind === "entity" || block.kind === "evidence" ? null : (
            <Heading
              value={block.heading ?? ""}
              kind={block.kind}
              readOnly={readOnly}
              onChange={(heading) =>
                actions.onChange({ ...block, heading }, true)
              }
            />
          )}
          {live?.data ? (
            <>
              {live.data.problem ? (
                <p className="text-destructive">
                  {live.data.now
                    ? "This can't be exported"
                    : "This can't be shown"}
                  : {live.data.problem}
                </p>
              ) : null}
              {live.data.now ? (
                <Changes
                  dossierId={dossierId}
                  live={live.data}
                  queryKey={liveBlockKey(dossierId, block)}
                  canMark={!readOnly}
                />
              ) : null}
              <LiveView
                caseId={caseId}
                live={live.data}
                onViewChange={
                  readOnly || block.kind !== "map"
                    ? undefined
                    : (bounds) => {
                        const next = { ...block }
                        delete next.view
                        if (bounds) next.view = bounds
                        actions.onChange(next)
                      }
                }
              />
            </>
          ) : live?.error ? (
            <p className="text-destructive">
              Couldn't read this block: {errorMessage(live.error)}
            </p>
          ) : problem && live?.waiting ? null : (
            <Skeleton className="h-28 w-full" />
          )}
          {block.kind === "evidence" ? (
            readOnly ? (
              block.caption ? (
                <p dir="auto" className="whitespace-pre-wrap">
                  {block.caption}
                </p>
              ) : null
            ) : (
              <Textarea
                aria-label="Caption"
                placeholder="Caption"
                dir="auto"
                rows={1}
                maxLength={MAX_CAPTION}
                className="min-h-8 resize-none border-transparent bg-transparent px-0 shadow-none hover:border-input focus-visible:px-2.5"
                value={block.caption ?? ""}
                onChange={(e) =>
                  actions.onChange({ ...block, caption: e.target.value }, true)
                }
              />
            )
          ) : null}
        </>
      )}
    </div>
  )
}

function Heading({
  value,
  kind,
  readOnly,
  onChange,
}: {
  value: string
  kind: Kind
  readOnly: boolean
  onChange: (value: string) => void
}) {
  if (readOnly)
    return value ? (
      <h3 dir="auto" className="text-lg font-semibold break-words">
        {value}
      </h3>
    ) : null
  return (
    <input
      aria-label={`Heading of this ${KIND_LABEL[kind].toLowerCase()}`}
      placeholder="Heading"
      dir="auto"
      maxLength={MAX_HEADING}
      className="w-full rounded-sm bg-transparent text-lg font-semibold outline-none placeholder:font-normal placeholder:text-muted-foreground focus-visible:ring-2 focus-visible:ring-ring/50"
      value={value}
      onChange={(e) => onChange(e.target.value)}
    />
  )
}

function Tools({
  caseId,
  block,
  position: { at, of },
  dragHandle,
  actions,
}: {
  caseId: string
  block: Block
  position: { at: number; of: number }
  dragHandle: React.ComponentProps<"button">
  actions: BlockActions
}) {
  return (
    <div
      role="group"
      aria-label={`${blockName(block)}, ${at + 1} of ${of}`}
      className="absolute -top-4 right-3 z-10 flex items-center gap-0.5 rounded-lg border bg-popover p-0.5 opacity-0 shadow-sm group-focus-within/block:opacity-100 group-hover/block:opacity-100 pointer-coarse:static pointer-coarse:self-end pointer-coarse:opacity-100 pointer-coarse:shadow-none"
    >
      <span className="px-1.5 text-sm text-muted-foreground">
        {KIND_LABEL[block.kind]}
      </span>
      <Elsewhere caseId={caseId} block={block} />
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={block.kind === "text" ? "Edit" : "Change what it shows"}
        title={block.kind === "text" ? "Edit" : "Change what it shows"}
        onClick={
          block.kind === "text" ? () => actions.onEditing(true) : actions.onEdit
        }
      >
        <PencilIcon />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Move up"
        title="Move up"
        data-move="-1"
        disabled={at === 0}
        onClick={() => actions.onMove(-1)}
      >
        <ArrowUpIcon />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Move down"
        title="Move down"
        data-move="1"
        disabled={at === of - 1}
        onClick={() => actions.onMove(1)}
      >
        <ArrowDownIcon />
      </Button>
      <AddMenu
        trigger={
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="Add below"
            title="Add below"
          />
        }
        onAdd={actions.onAddBelow}
      >
        <PlusIcon />
      </AddMenu>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Remove"
        title="Remove"
        onClick={actions.onRemove}
      >
        <Trash2Icon />
      </Button>
      {/* For the mouse only: Move up and Move down do the same. */}
      <button
        type="button"
        tabIndex={-1}
        aria-hidden="true"
        title="Drag to move"
        className="grid size-7 cursor-grab place-items-center text-muted-foreground active:cursor-grabbing pointer-coarse:hidden"
        {...dragHandle}
      >
        <GripVerticalIcon className="size-4" />
      </button>
    </div>
  )
}

/** To the screen where what a block shows can be worked on. */
function Elsewhere({ caseId, block }: { caseId: string; block: Block }) {
  const className = cn(buttonVariants({ variant: "ghost", size: "icon-sm" }))
  const params = { caseId }
  switch (block.kind) {
    case "set":
    case "map":
      return (
        <Link
          to="/cases/$caseId/explore"
          params={params}
          search={explorerSearch(
            block.set,
            caseId,
            block.kind === "map"
              ? { view: "map" }
              : {
                  ...(block.columns?.length ? { columns: block.columns } : {}),
                  ...(block.sort?.length ? { sort: block.sort } : {}),
                }
          )}
          className={className}
          aria-label="Open in the Explorer"
          title="Open in the Explorer"
        >
          <ExternalLinkIcon />
        </Link>
      )
    case "chain": {
      // In this case alone, as the block looks.
      const search = searchOf({ ...block.chains, across: false })
      return search ? (
        <Link
          to="/cases/$caseId/graph/connections"
          params={params}
          search={search}
          className={className}
          aria-label="Open in Connections"
          title="Open in Connections"
        >
          <ExternalLinkIcon />
        </Link>
      ) : null
    }
    case "timeline":
      return (
        <Link
          to="/cases/$caseId/timeline"
          params={params}
          className={className}
          aria-label="Open the timeline"
          title="Open the timeline"
        >
          <ExternalLinkIcon />
        </Link>
      )
    // The others name what they show, with a link to it; a text has nowhere to go.
    default:
      return null
  }
}
