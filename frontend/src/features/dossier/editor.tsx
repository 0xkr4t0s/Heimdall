import * as React from "react"
import { useQueries } from "@tanstack/react-query"
import { PlusIcon } from "lucide-react"
import { toast } from "sonner"

import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { AddMenu } from "./add-menu"
import { BlockForm } from "./block-form"
import { blockName, BlockView } from "./block-view"
import { TYPING_MS, type Draft, type DraftState } from "./draft"
import { liveBlockOptions } from "./live-query"
import {
  MAX_BLOCKS,
  moved,
  putInText,
  shows,
  withId,
  type Block,
  type Kind,
  type LiveKind,
  type NewBlock,
} from "./model"

/** What the form is open for. */
type Asking =
  | { kind: LiveKind; block: Block }
  | { kind: LiveKind; below: number }
  | { kind: LiveKind; text: string; at: number }

const domId = (blockId: string) => `block-${blockId}`

const changedIn = (
  data: { changes: unknown[]; more_changes: number } | null | undefined
) => !!data && data.changes.length + data.more_changes > 0

// CORE-017: the blocks of a dossier, in the order they are read. Everything can be done from the
// keyboard; dragging is a shortcut for the mouse.
export function Editor({
  caseId,
  draft,
  state,
  readOnly,
}: {
  caseId: string
  draft: Draft
  state: DraftState
  readOnly: boolean
}) {
  const { blocks } = state.doc
  const root = React.useRef<HTMLDivElement>(null)
  const [editing, setEditing] = React.useState<string | null>(null)
  const [asking, setAsking] = React.useState<Asking | null>(null)
  const [said, setSaid] = React.useState("")
  const [drag, setDrag] = React.useState<{ from: number; to: number } | null>(
    null
  )
  /** The button that keeps the focus when its block changes place. */
  const refocus = React.useRef<{ id: string; by: -1 | 1 } | null>(null)

  const liveBlocks = blocks.filter((b) => b.kind !== "text")
  const answers = useQueries({
    queries: liveBlocks.map((b) =>
      liveBlockOptions(draft.id, b, state.known[b.id] === shows(b))
    ),
  })
  const live = new Map(liveBlocks.map((b, n) => [b.id, answers[n]]))
  const changed = liveBlocks.filter((b) => changedIn(live.get(b.id)?.data))

  React.useLayoutEffect(() => {
    const want = refocus.current
    if (!want) return
    refocus.current = null
    const buttons = document
      .getElementById(domId(want.id))
      ?.querySelectorAll<HTMLButtonElement>("[data-move]")
    const all = [...(buttons ?? [])].filter((b) => !b.disabled)
    // At the end of the list there is only the way back.
    ;(all.find((b) => b.dataset.move === String(want.by)) ?? all[0])?.focus()
  }, [blocks])

  const edit = (change: (blocks: Block[]) => Block[], delay = 0) =>
    draft.change((doc) => {
      const next = change(doc.blocks)
      return next === doc.blocks ? doc : { ...doc, blocks: next }
    }, delay)
  const replace = (block: Block, delay = 0) =>
    edit((all) => all.map((b) => (b.id === block.id ? block : b)), delay)
  const show = (id: string) =>
    // Once it is on the page.
    setTimeout(() =>
      document
        .getElementById(domId(id))
        ?.scrollIntoView?.({ block: "nearest", behavior: "smooth" })
    )

  const insert = (block: Block, below: number) => {
    edit((all) => [...all.slice(0, below), block, ...all.slice(below)])
    show(block.id)
  }
  const add = (kind: Kind, below: number) => {
    if (blocks.length >= MAX_BLOCKS) {
      toast.error(`A dossier holds at most ${MAX_BLOCKS} blocks.`)
      return
    }
    if (kind !== "text") return setAsking({ kind, below })
    const block = withId({ kind: "text", text: "" })
    insert(block, below)
    setEditing(block.id)
  }
  const move = (from: number, to: number) => {
    const block = blocks[from]
    const next = moved(blocks, from, to)
    if (next === blocks) return
    edit(() => next)
    setSaid(
      `${blockName(block)} is now ${next.indexOf(block) + 1} of ${next.length}`
    )
    show(block.id)
  }
  const remove = (at: number) => {
    const block = blocks[at]
    edit((all) => all.filter((b) => b.id !== block.id))
    setEditing(null)
    // An empty text is nothing to miss.
    if (block.kind !== "text" || block.text.trim())
      toast(`Removed ${blockName(block)}`, {
        action: {
          label: "Undo",
          onClick: () =>
            edit((all) =>
              all.some((b) => b.id === block.id)
                ? all
                : [...all.slice(0, at), block, ...all.slice(at)]
            ),
        },
      })
    // The button that was pressed is gone.
    setTimeout(() =>
      root.current?.querySelector<HTMLElement>("[data-add]")?.focus({
        preventScroll: true,
      })
    )
  }
  const done = (made: NewBlock) => {
    if (!asking) return
    setAsking(null)
    if ("block" in asking) {
      const was = asking.block
      const own = {
        id: was.id,
        ...("heading" in was && was.heading ? { heading: was.heading } : {}),
        ...("caption" in was && was.caption ? { caption: was.caption } : {}),
      }
      return replace({ ...made, ...own } as Block)
    }
    const block = withId(made)
    if ("below" in asking) return insert(block, asking.below)
    const { text, at } = asking
    const next = putInText(blocks, text, at, block)
    edit(() => next)
    show(block.id)
    const after = next[next.indexOf(block) + 1]
    if (after?.kind === "text" && !after.text) setEditing(after.id)
  }

  return (
    <div ref={root} className="flex flex-col gap-4">
      <p role="status" className="sr-only">
        {said}
      </p>
      {changed.length > 0 ? (
        <div className="flex flex-wrap items-center gap-3">
          <p>
            {changed.length === 1
              ? "1 block has changed"
              : `${changed.length} blocks have changed`}{" "}
            since you last looked.
          </p>
          <NextChange ids={changed.map((b) => b.id)} />
        </div>
      ) : null}
      {blocks.length === 0 && readOnly ? (
        <p className="text-muted-foreground">Nothing is written here.</p>
      ) : null}
      <ol
        aria-label="Blocks"
        className="flex flex-col rounded-xl border bg-card py-3 empty:hidden"
        onDragOver={(e) => {
          if (!drag) return
          e.preventDefault()
          const item = (e.target as Element).closest("li[data-at]")
          if (!item) return
          const box = item.getBoundingClientRect()
          const at = Number(item.getAttribute("data-at"))
          const to = e.clientY < box.top + box.height / 2 ? at : at + 1
          if (to !== drag.to) setDrag({ ...drag, to })
        }}
        onDrop={(e) => {
          if (!drag) return
          e.preventDefault()
          move(drag.from, drag.to)
          setDrag(null)
        }}
      >
        {blocks.map((block, at) => {
          const answer = live.get(block.id)
          return (
            <li
              key={block.id}
              id={domId(block.id)}
              data-at={at}
              aria-label={blockName(block)}
              className={cn(
                "group/block relative scroll-my-8 border-y-2 border-transparent px-6 py-3 focus-within:bg-muted/30 hover:bg-muted/30",
                drag?.from === at && "opacity-50",
                drag?.to === at && "border-t-primary",
                drag?.to === blocks.length &&
                  at === blocks.length - 1 &&
                  "border-b-primary"
              )}
            >
              <BlockView
                caseId={caseId}
                dossierId={draft.id}
                block={block}
                position={{ at, of: blocks.length }}
                live={
                  answer && {
                    data: answer.data,
                    error: answer.error,
                    waiting: answer.isPending,
                  }
                }
                problem={state.problems[block.id]}
                editing={editing === block.id}
                readOnly={readOnly}
                dragHandle={{
                  draggable: true,
                  onDragStart: (e) => {
                    e.dataTransfer.effectAllowed = "move"
                    // Firefox drags nothing without data.
                    e.dataTransfer.setData("text/plain", "")
                    const item = document.getElementById(domId(block.id))
                    if (item) e.dataTransfer.setDragImage(item, 24, 24)
                    setDrag({ from: at, to: at })
                  },
                  onDragEnd: () => setDrag(null),
                }}
                actions={{
                  onChange: (next, delay) =>
                    replace(next, delay ? TYPING_MS : 0),
                  onEdit: () =>
                    block.kind !== "text" &&
                    setAsking({ kind: block.kind, block }),
                  onEditing: (on) =>
                    setEditing((was) =>
                      on ? block.id : was === block.id ? null : was
                    ),
                  onInsert: (kind, text, caret) => {
                    if (block.kind !== "text") return
                    replace({ ...block, text }, TYPING_MS)
                    setAsking({ kind, text: block.id, at: caret })
                  },
                  onAddBelow: (kind) => add(kind, at + 1),
                  onMove: (by) => {
                    refocus.current = { id: block.id, by }
                    move(at, by < 0 ? at - 1 : at + 2)
                  },
                  onRemove: () => remove(at),
                }}
              />
            </li>
          )
        })}
      </ol>
      {readOnly ? null : (
        <div className="flex flex-wrap items-center gap-3">
          <Button
            variant="outline"
            data-add=""
            onClick={() => add("text", blocks.length)}
          >
            Write
          </Button>
          <AddMenu
            trigger={<Button variant="outline" />}
            onAdd={(kind) => add(kind, blocks.length)}
          >
            <PlusIcon />
            Add block
          </AddMenu>
          <span className="text-sm text-muted-foreground">
            In a text, type / on a new line to put something in there.
          </span>
        </div>
      )}
      {asking ? (
        <BlockForm
          caseId={caseId}
          kind={asking.kind}
          block={"block" in asking ? asking.block : undefined}
          onClose={() => {
            setAsking(null)
            if ("text" in asking) setEditing(asking.text)
          }}
          onDone={done}
        />
      ) : null}
    </div>
  )
}

/** Goes through the changed blocks one after another. */
function NextChange({ ids }: { ids: string[] }) {
  const [last, setLast] = React.useState<string | null>(null)
  return (
    <Button
      variant="outline"
      size="sm"
      onClick={() => {
        const id = ids[(ids.indexOf(last ?? "") + 1) % ids.length]
        setLast(id)
        const block = document.getElementById(domId(id))
        block?.scrollIntoView?.({ block: "start", behavior: "smooth" })
        block
          ?.querySelector<HTMLElement>("section[aria-label=Changes] button")
          ?.focus({ preventScroll: true })
      }}
    >
      {last && ids.length > 1 ? "Show next" : "Show"}
    </Button>
  )
}
