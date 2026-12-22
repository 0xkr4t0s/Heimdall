import * as React from "react"
import { Link } from "@tanstack/react-router"
import { CopyIcon } from "lucide-react"
import { toast } from "sonner"

import type {
  ExploreChain,
  ExploreLink,
  ExploreThing,
} from "@/api/gen/types.gen"
import { Time } from "@/components/time"
import { Button } from "@/components/ui/button"
import { shortHash } from "@/lib/format"
import { cn } from "@/lib/utils"
import { chainText, links, nameOfThing, sentenceOf } from "./model"

/** Links between two things that show before "more". */
const SHOWN = 3
const EVIDENCE_SHOWN = 3

/** One chain written out: a sentence for each link, with who says so and the evidence. */
export function ChainCard({
  chain,
  caseId,
  on,
  selected,
  sourceTitle,
  onToggle,
  onOpen,
  onAvoid,
}: {
  chain: ExploreChain
  /** The case of the page: things of other cases say theirs. */
  caseId?: string
  /** Brought out in the picture. */
  on: boolean
  selected: string | null
  sourceTitle: (source: string) => string
  onToggle: () => void
  onOpen: (thing: ExploreThing) => void
  onAvoid: (thing: ExploreThing) => void
}) {
  const { things } = chain
  const inner = things.slice(1, -1)
  const title = `${nameOfThing(things[0])} to ${nameOfThing(things[things.length - 1])}`
  const cases = [...new Map(things.map((t) => [t.case.id, t.case])).values()]
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(chainText(chain, sourceTitle))
      toast.success("Copied, with its evidence")
    } catch {
      toast.error("The browser didn't allow copying")
    }
  }
  return (
    <li
      className={cn(
        "flex min-w-0 flex-col gap-2.5 px-4 py-3",
        on && "bg-selection shadow-[inset_3px_0_0_var(--primary)]"
      )}
    >
      <div className="flex items-start gap-2">
        <button
          type="button"
          aria-pressed={on}
          title="Show it in the picture"
          onClick={onToggle}
          className="group flex min-w-0 flex-1 flex-col text-left"
        >
          <span className="font-semibold break-words group-hover:underline">
            {title}
          </span>
          <span className="text-sm text-muted-foreground">
            {links(chain.length)}
            {cases.some((c) => c.id !== caseId)
              ? `, in ${cases.map((c) => c.title).join(" and ")}`
              : ""}
          </span>
        </button>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={`Copy as text: ${title}`}
          onClick={() => void copy()}
        >
          <CopyIcon />
        </Button>
      </div>
      <ol className="flex flex-col gap-2">
        {chain.links.map((between, n) => (
          <Step
            key={things[n].id}
            between={between}
            from={things[n]}
            to={things[n + 1]}
            selected={selected}
            sourceTitle={sourceTitle}
            onOpen={onOpen}
          />
        ))}
      </ol>
      {inner.length ? (
        <div className="flex flex-wrap items-center gap-1.5 text-sm text-muted-foreground">
          Look again without
          {inner.map((thing) => (
            <Button
              key={thing.id}
              variant="outline"
              size="sm"
              className="max-w-56 min-w-0"
              onClick={() => onAvoid(thing)}
            >
              <span className="truncate">{nameOfThing(thing)}</span>
            </Button>
          ))}
        </div>
      ) : null}
    </li>
  )
}

function Step({
  between,
  from,
  to,
  selected,
  sourceTitle,
  onOpen,
}: {
  between: ExploreLink[]
  from: ExploreThing
  to: ExploreThing
  selected: string | null
  sourceTitle: (source: string) => string
  onOpen: (thing: ExploreThing) => void
}) {
  const [all, setAll] = React.useState(false)
  const shown = all ? between : between.slice(0, SHOWN)
  return (
    <li className="flex flex-col gap-1.5 border-l-2 pl-3">
      {shown.map((link, n) => {
        const s = sentenceOf(link, from, to)
        return (
          <div key={n} className="flex min-w-0 flex-col">
            <p className="break-words">
              <Name thing={s.first} selected={selected} onOpen={onOpen} />{" "}
              {s.verb}{" "}
              <Name thing={s.second} selected={selected} onOpen={onOpen} />
              {s.rest}.
            </p>
            <Said link={link} caseId={from.case.id} sourceTitle={sourceTitle} />
          </div>
        )
      })}
      {between.length > SHOWN ? (
        <Button
          variant="ghost"
          size="sm"
          className="w-fit"
          aria-expanded={all}
          onClick={() => setAll(!all)}
        >
          {all ? "Show fewer" : `${between.length - SHOWN} more between them`}
        </Button>
      ) : null}
    </li>
  )
}

function Name({
  thing,
  selected,
  onOpen,
}: {
  thing: ExploreThing
  selected: string | null
  onOpen: (thing: ExploreThing) => void
}) {
  return (
    <button
      type="button"
      aria-pressed={thing.id === selected}
      onClick={() => onOpen(thing)}
      className={cn(
        "text-left font-medium text-accent-foreground hover:underline",
        thing.id === selected && "underline"
      )}
    >
      {nameOfThing(thing)}
    </button>
  )
}

/** Who says so, when, and the evidence, which is in the case of the link. */
function Said({
  link,
  caseId,
  sourceTitle,
}: {
  link: ExploreLink
  caseId: string
  sourceTitle: (source: string) => string
}) {
  const [all, setAll] = React.useState(false)
  if (link.kind === "same")
    return (
      <p className="text-xs text-muted-foreground">
        A match between cases, not a statement in either.
      </p>
    )
  const more = link.evidence.length - EVIDENCE_SHOWN
  return (
    <div className="flex flex-wrap items-baseline gap-x-3 text-xs text-muted-foreground">
      <span>{link.sources.map(sourceTitle).join(", ")}</span>
      {link.last_seen ? (
        <span>
          seen <Time value={link.last_seen} />
        </span>
      ) : null}
      {link.evidence.length === 0 ? <span>no evidence file</span> : null}
      {(all ? link.evidence : link.evidence.slice(0, EVIDENCE_SHOWN)).map(
        (sha) => (
          <Link
            key={sha}
            to="/cases/$caseId/evidence"
            params={{ caseId }}
            search={{ sha }}
            className="font-mono text-accent-foreground hover:underline"
          >
            evidence {shortHash(sha)}
          </Link>
        )
      )}
      {more > 0 && !all ? (
        <button
          type="button"
          onClick={() => setAll(true)}
          className="text-accent-foreground hover:underline"
        >
          {more} more
        </button>
      ) : null}
    </div>
  )
}
