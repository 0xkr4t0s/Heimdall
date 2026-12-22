import { ChevronDownIcon, XIcon } from "lucide-react"

import type { ExploreTest } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { invert, keyOf, testText, type Words } from "./model"

/** What the table is narrowed to, one chip a filter. */
export function FilterChips({
  where,
  words,
  onChange,
}: {
  where: ExploreTest[]
  words: Words
  onChange: (where: ExploreTest[]) => void
}) {
  if (!where.length) return null
  return (
    <ul aria-label="Filters" className="flex min-w-0 flex-wrap gap-1.5">
      {where.map((test, at) => {
        const text = testText(test, words)
        return (
          <li
            key={keyOf(test)}
            className="flex max-w-full min-w-0 items-center rounded-lg border bg-accent text-accent-foreground"
          >
            <DropdownMenu>
              <DropdownMenuTrigger
                render={
                  <Button
                    variant="ghost"
                    size="sm"
                    title={text}
                    className="max-w-96 min-w-0 shrink pr-1"
                  >
                    <span className="truncate">{text}</span>
                    <ChevronDownIcon />
                  </Button>
                }
              />
              <DropdownMenuContent align="start" className="min-w-52">
                <DropdownMenuItem
                  onClick={() =>
                    onChange(where.map((t, n) => (n === at ? invert(t) : t)))
                  }
                >
                  {"not" in test ? "Keep only these" : "Leave these out"}
                </DropdownMenuItem>
                {where.length > 1 ? (
                  <DropdownMenuItem onClick={() => onChange([test])}>
                    Remove the other filters
                  </DropdownMenuItem>
                ) : null}
              </DropdownMenuContent>
            </DropdownMenu>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={`Remove filter: ${text}`}
              onClick={() => onChange(where.filter((_, n) => n !== at))}
            >
              <XIcon />
            </Button>
          </li>
        )
      })}
    </ul>
  )
}
