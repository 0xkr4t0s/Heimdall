import * as React from "react"
import { BoldIcon, HeadingIcon, ListIcon } from "lucide-react"

import { Button } from "@/components/ui/button"
import { cn } from "@/lib/utils"
import { KIND_ICON, LIVE_KINDS } from "./kinds"
import {
  KIND_HELP,
  KIND_LABEL,
  MAX_TEXT,
  slashAt,
  type LiveKind,
} from "./model"
import { TextView } from "./text"

const TYPE = "text-base leading-relaxed whitespace-pre-wrap break-words"

const MARKS = [
  { label: "Heading", mark: "# " },
  { label: "Subheading", mark: "## " },
  { label: "List", mark: "- " },
]

type Offer =
  | { kind: LiveKind; label: string; help: string }
  | { mark: string; label: string; help: string }

const OFFERS: Offer[] = [
  ...LIVE_KINDS.map((kind) => ({
    kind,
    label: KIND_LABEL[kind],
    help: KIND_HELP[kind],
  })),
  ...MARKS.map((m) => ({
    ...m,
    help: `Starts the line with ${m.mark.trim()}`,
  })),
]

const offersFor = (words: string) =>
  OFFERS.filter((o) =>
    words
      .split(" ")
      .every((w) => `${o.label} ${o.help}`.toLowerCase().includes(w))
  ).sort(
    // What is called so comes before what is described so.
    (a, b) =>
      Number(b.label.toLowerCase().startsWith(words)) -
      Number(a.label.toLowerCase().startsWith(words))
  )

/** Text that reads as the report will show it, and turns into what was typed when it is clicked. */
export function TextBlock({
  text,
  editing,
  readOnly,
  onEditing,
  onChange,
  onInsert,
}: {
  text: string
  editing: boolean
  readOnly: boolean
  onEditing: (editing: boolean) => void
  onChange: (text: string) => void
  /** A block chosen with "/", to go in at this place of `text`, which no longer has the "/". */
  onInsert: (kind: LiveKind, text: string, at: number) => void
}) {
  const [caret, setCaret] = React.useState<number>()
  if (editing && !readOnly)
    return (
      <Editor
        text={text}
        caret={caret}
        onDone={() => {
          setCaret(undefined)
          onEditing(false)
        }}
        onChange={onChange}
        onInsert={onInsert}
      />
    )
  if (readOnly) return <TextView text={text} />
  return (
    // The block's Edit button does the same from the keyboard.
    <div
      className="min-h-7 cursor-text"
      onClick={(e) => {
        // Text that is being selected to copy stays as it is.
        if (window.getSelection()?.toString()) return
        const line = (e.target as Element).closest("[data-end]")
        setCaret(line ? Number(line.getAttribute("data-end")) : undefined)
        onEditing(true)
      }}
    >
      {text.trim() ? (
        <TextView text={text} />
      ) : (
        <p className="text-muted-foreground">
          Write here, or type / to put something in.
        </p>
      )}
    </div>
  )
}

function Editor({
  text,
  caret: startAt,
  onDone,
  onChange,
  onInsert,
}: {
  text: string
  caret: number | undefined
  onDone: () => void
  onChange: (text: string) => void
  onInsert: (kind: LiveKind, text: string, at: number) => void
}) {
  const id = React.useId()
  const area = React.useRef<HTMLTextAreaElement>(null)
  /** Where the caret goes once the changed text is in the field. */
  const next = React.useRef<[number, number] | null>(null)
  const [caret, setCaret] = React.useState(startAt ?? text.length)
  const [at, setAt] = React.useState(0)
  /** The "/" the operator closed the menu of. */
  const [closed, setClosed] = React.useState<number | null>(null)

  const slash = slashAt(text, caret)
  const offers = slash && slash.start !== closed ? offersFor(slash.words) : []
  const open = offers.length > 0
  const active = Math.min(at, offers.length - 1)

  React.useLayoutEffect(() => {
    const el = area.current
    if (!el) return
    el.style.height = "auto"
    el.style.height = `${el.scrollHeight}px`
    if (next.current) {
      el.setSelectionRange(...next.current)
      next.current = null
    }
  }, [text])
  React.useEffect(() => {
    const el = area.current
    el?.focus()
    if (el)
      el.setSelectionRange(
        startAt ?? el.value.length,
        startAt ?? el.value.length
      )
  }, [startAt])

  const write = (value: string, from: number, to = from) => {
    next.current = [from, to]
    setCaret(to)
    onChange(value)
  }
  const choose = (offer: Offer) => {
    if (!slash) return
    const without = text.slice(0, slash.start) + text.slice(caret)
    if ("kind" in offer) onInsert(offer.kind, without, slash.start)
    else
      write(
        text.slice(0, slash.start) + offer.mark + text.slice(caret),
        slash.start + offer.mark.length
      )
  }
  /** Puts a mark before the line the caret is in, or takes it away. */
  const markLine = (mark: string) => {
    const pos = area.current?.selectionStart ?? caret
    const start = text.lastIndexOf("\n", pos - 1) + 1
    const line = text.slice(start)
    const had = /^(#{1,3}|-) /.exec(line)?.[0] ?? ""
    const put = had === mark ? "" : mark
    write(
      text.slice(0, start) + put + line.slice(had.length),
      Math.max(start + put.length, pos + put.length - had.length)
    )
  }
  const bold = () => {
    const el = area.current
    if (!el) return
    const [from, to] = [el.selectionStart, el.selectionEnd]
    write(
      `${text.slice(0, from)}**${text.slice(from, to)}**${text.slice(to)}`,
      from + 2,
      to + 2
    )
  }

  return (
    <div className="flex flex-col gap-1.5">
      <div className="relative">
        <textarea
          ref={area}
          aria-label="Text"
          aria-describedby={`${id}-help`}
          role="combobox"
          aria-autocomplete="list"
          aria-haspopup="listbox"
          aria-expanded={open}
          aria-controls={open ? `${id}-menu` : undefined}
          aria-activedescendant={open ? `${id}-${active}` : undefined}
          dir="auto"
          rows={1}
          maxLength={MAX_TEXT}
          placeholder="Write here, or type / to put something in."
          className={cn(
            TYPE,
            "block w-full resize-none overflow-hidden bg-transparent outline-none placeholder:text-muted-foreground"
          )}
          value={text}
          onChange={(e) => {
            setCaret(e.target.selectionStart)
            setAt(0)
            if (!slashAt(e.target.value, e.target.selectionStart))
              setClosed(null)
            onChange(e.target.value)
          }}
          onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
          onBlur={(e) => {
            // Another window came to the front: the field still has the focus of this one.
            if (document.activeElement !== e.currentTarget) onDone()
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return
            if (open) {
              const step =
                e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0
              if (step) {
                e.preventDefault()
                setAt((active + step + offers.length) % offers.length)
              } else if (e.key === "Enter" || e.key === "Tab") {
                e.preventDefault()
                choose(offers[active])
              } else if (e.key === "Escape") {
                e.preventDefault()
                setClosed(slash?.start ?? null)
              }
            } else if (e.key === "Escape") {
              e.preventDefault()
              onDone()
            } else if ((e.ctrlKey || e.metaKey) && e.key === "b") {
              e.preventDefault()
              bold()
            }
          }}
        />
        {open && slash ? (
          <div className="pointer-events-none absolute inset-x-0 top-0 z-20">
            {/* As tall as the text down to the caret, so that the menu opens under its line. */}
            <div aria-hidden="true" className={cn(TYPE, "invisible")}>
              {text.slice(0, caret)}
            </div>
            <ul
              id={`${id}-menu`}
              role="listbox"
              aria-label="Put in"
              className="pointer-events-auto mt-1 max-h-72 w-88 max-w-full overflow-y-auto rounded-lg border bg-popover p-1 text-popover-foreground shadow-md"
            >
              {offers.map((offer, n) => {
                const Icon = "kind" in offer ? KIND_ICON[offer.kind] : null
                return (
                  <li
                    key={offer.label}
                    id={`${id}-${n}`}
                    role="option"
                    aria-selected={n === active}
                    ref={
                      n === active
                        ? (el) => el?.scrollIntoView?.({ block: "nearest" })
                        : undefined
                    }
                    // The field keeps the focus.
                    onMouseDown={(e) => e.preventDefault()}
                    onMouseMove={() => setAt(n)}
                    onClick={() => choose(offer)}
                    className={cn(
                      "flex cursor-pointer items-center gap-3 rounded-md px-2.5 py-1.5",
                      n === active && "bg-accent text-accent-foreground"
                    )}
                  >
                    <span className="grid size-5 shrink-0 place-items-center font-mono text-sm">
                      {Icon ? (
                        <Icon className="size-4" />
                      ) : (
                        "mark" in offer && offer.mark.trim()
                      )}
                    </span>
                    <span className="flex min-w-0 flex-col">
                      <span className="font-medium">{offer.label}</span>
                      <span className="text-sm text-muted-foreground">
                        {offer.help}
                      </span>
                    </span>
                  </li>
                )
              })}
            </ul>
          </div>
        ) : null}
      </div>
      <div
        className="flex flex-wrap items-center gap-1"
        onMouseDown={(e) => e.preventDefault()}
      >
        <Button
          variant="ghost"
          size="icon-xs"
          aria-label="Heading"
          title="Heading"
          tabIndex={-1}
          onClick={() => markLine("# ")}
        >
          <HeadingIcon />
        </Button>
        <Button
          variant="ghost"
          size="icon-xs"
          aria-label="List"
          title="List"
          tabIndex={-1}
          onClick={() => markLine("- ")}
        >
          <ListIcon />
        </Button>
        <Button
          variant="ghost"
          size="icon-xs"
          aria-label="Bold"
          title="Bold"
          tabIndex={-1}
          onClick={bold}
        >
          <BoldIcon />
        </Button>
        <span id={`${id}-help`} className="text-xs text-muted-foreground">
          / on a new line puts something in. # and ## make headings, - a list,
          **two stars** bold text.
        </span>
      </div>
    </div>
  )
}
