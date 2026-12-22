import * as React from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { XIcon } from "lucide-react"

import { errorMessage } from "@/api/errors"
import { listEntitiesOptions } from "@/api/gen/@tanstack/react-query.gen"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { namesOptions } from "@/features/explore/queries"
import { useVocabulary } from "@/features/explore/use-words"
import { schemaLabel } from "@/features/graph/model"

const LISTED = 100
const DELAY_MS = 200

/** Finds entities of a case by name and takes one, or several. */
export function EntitySearch({
  caseId,
  label,
  ids,
  many,
  onChange,
}: {
  caseId: string
  label: string
  ids: string[]
  many?: boolean
  onChange: (ids: string[]) => void
}) {
  const [typed, setTyped] = React.useState("")
  const [asked, setAsked] = React.useState("")
  React.useEffect(() => {
    const timer = setTimeout(() => setAsked(typed.trim()), DELAY_MS)
    return () => clearTimeout(timer)
  }, [typed])
  const vocabulary = useVocabulary()
  const chosen = useQuery(namesOptions(ids))
  const found = useQuery({
    ...listEntitiesOptions({
      path: { case_id: caseId },
      query: { limit: LISTED, ...(asked ? { q: asked } : {}) },
    }),
    placeholderData: keepPreviousData,
  })
  // A relationship has no name to be found by; it shows with what it joins.
  const links = new Set(
    vocabulary.data?.types.flatMap((t) => (t.link ? [t.name] : []))
  )
  const items = (found.data?.items ?? []).filter((e) => !links.has(e.schema))
  const name = React.useId()

  return (
    <div className="flex min-w-0 flex-col gap-2">
      {ids.length > 0 ? (
        <ul aria-label={`${label}: chosen`} className="flex flex-wrap gap-1.5">
          {ids.map((id) => {
            const item = chosen.data?.find((e) => e.id === id)
            const text = item
              ? item.caption || schemaLabel(item.schema)
              : chosen.isSuccess
                ? "An entity that is gone"
                : "…"
            return (
              <li
                key={id}
                className="flex max-w-full items-center gap-1 rounded-md bg-secondary py-0.5 pr-1 pl-2.5"
              >
                <span dir="auto" className="min-w-0 truncate">
                  {text}
                </span>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={`Take out ${text}`}
                  onClick={() => onChange(ids.filter((i) => i !== id))}
                >
                  <XIcon />
                </Button>
              </li>
            )
          })}
        </ul>
      ) : null}
      <Input
        type="search"
        aria-label={`${label}: search by name`}
        placeholder="Search by name"
        value={typed}
        onChange={(e) => setTyped(e.target.value)}
        onKeyDown={(e) => {
          // It would send the form around it.
          if (e.key === "Enter") e.preventDefault()
        }}
      />
      {found.isPending ? (
        <Skeleton className="h-24 w-full" />
      ) : found.isError ? (
        <p className="text-destructive">{errorMessage(found.error)}</p>
      ) : items.length === 0 ? (
        <p className="text-muted-foreground">
          {asked ? "No entity has that name." : "The case has no entities yet."}
        </p>
      ) : (
        <ul
          aria-label={label}
          className="max-h-52 divide-y overflow-y-auto rounded-lg border"
        >
          {items.map((item) => (
            <li key={item.id}>
              <label className="flex cursor-pointer items-center gap-3 px-3 py-2 hover:bg-muted/50">
                <input
                  type={many ? "checkbox" : "radio"}
                  name={name}
                  className="size-4 shrink-0 accent-primary"
                  checked={ids.includes(item.id)}
                  onChange={() =>
                    onChange(
                      !many
                        ? [item.id]
                        : ids.includes(item.id)
                          ? ids.filter((i) => i !== item.id)
                          : [...ids, item.id]
                    )
                  }
                />
                <span dir="auto" className="min-w-0 flex-1 truncate">
                  {item.caption || schemaLabel(item.schema)}
                </span>
                <span className="shrink-0 text-sm text-muted-foreground">
                  {schemaLabel(item.schema)}
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
