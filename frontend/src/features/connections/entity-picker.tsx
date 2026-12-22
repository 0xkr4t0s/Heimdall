import * as React from "react"
import { useQuery } from "@tanstack/react-query"

import { errorMessage } from "@/api/errors"
import {
  listEntitiesOptions,
  searchOptions,
} from "@/api/gen/@tanstack/react-query.gen"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { useVocabulary } from "@/features/explore/use-words"
import { schemaLabel, schemaToken } from "@/features/graph/model"
import { useDebounced } from "@/hooks/use-debounced"

const MIN_SEARCH = 2
const ASKED = 50
const SHOWN = 8

type Hit = { id: string; caption: string; schema: string; case?: string }

/** Finds one entity by its name. This case's match on any part of it, other cases' on whole words. */
export function EntityPicker({
  caseId,
  onlyCase = false,
  label,
  accepts,
  exclude,
  onPick,
}: {
  caseId?: string
  /** Leave other cases out. */
  onlyCase?: boolean
  label: string
  /** Types it can be, with the kinds of them; none for any. */
  accepts?: string[]
  /** An entity that can't be chosen: the other end. */
  exclude?: string
  onPick: (id: string) => void
}) {
  const id = React.useId()
  const vocabulary = useVocabulary()
  const [text, setText] = React.useState("")
  const query = text.trim()
  const searched = useDebounced(query, 200)
  const long = searched.length >= MIN_SEARCH
  const here = useQuery({
    ...listEntitiesOptions({
      path: { case_id: caseId ?? "" },
      query: { q: searched.slice(0, 200), limit: ASKED },
    }),
    enabled: caseId !== undefined && long,
  })
  const everywhere = useQuery({
    ...searchOptions({
      query: { q: searched, kind: ["entity"], limit: ASKED },
    }),
    enabled: long && !onlyCase,
  })
  const types = new Map(vocabulary.data?.types.map((t) => [t.name, t]))
  const fits = (hit: Hit) => {
    const type = types.get(hit.schema)
    return (
      hit.id !== exclude &&
      // A relationship is a link, never one of the things it joins.
      !type?.link &&
      (!accepts?.length ||
        accepts.some((a) => a === hit.schema || type?.kind_of.includes(a)))
    )
  }
  const groups = [
    ...(caseId
      ? [
          {
            title: "In this case",
            result: here,
            hits: (here.data?.items ?? []) as Hit[],
          },
        ]
      : []),
    onlyCase
      ? null
      : {
          title: caseId ? "In other cases" : "In every case",
          result: everywhere,
          hits: (everywhere.data?.items ?? [])
            .filter((h) => h.case_id !== caseId)
            .map((h) => ({
              id: h.id,
              caption: h.title,
              schema: h.entity_schema ?? "Thing",
              case: h.case_title,
            })),
        },
  ].flatMap((g) => (g ? [{ ...g, hits: g.hits.filter(fits) }] : []))
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <Field>
        <FieldLabel htmlFor={id}>{label}</FieldLabel>
        <Input
          id={id}
          type="search"
          autoComplete="off"
          autoFocus
          value={text}
          onChange={(e) => setText(e.target.value)}
        />
        <FieldDescription>
          {accepts?.length
            ? `It has to be of this type: ${accepts.map(schemaLabel).join(" or ")}. `
            : ""}
          {onlyCase
            ? "Part of a name is enough."
            : caseId
              ? "Part of a name is enough in this case; other cases match whole words."
              : "Matches whole words."}
        </FieldDescription>
      </Field>
      {query.length < MIN_SEARCH ? null : (
        <div className="flex max-h-[40vh] flex-col gap-3 overflow-y-auto">
          {groups.map(({ title, result, hits }) => (
            <section key={title} className="flex flex-col gap-1">
              <h3 className="text-sm text-muted-foreground">{title}</h3>
              {/* Hits for an earlier text stay hidden, so that none is chosen by mistake. */}
              {searched !== query || result.isPending ? (
                <p className="text-muted-foreground">Searching…</p>
              ) : result.isError ? (
                <p className="text-destructive">{errorMessage(result.error)}</p>
              ) : hits.length === 0 ? (
                <p className="text-muted-foreground">None found.</p>
              ) : (
                <ul className="divide-y rounded-lg border">
                  {hits.slice(0, SHOWN).map((hit) => (
                    <li key={hit.id}>
                      <button
                        type="button"
                        onClick={() => onPick(hit.id)}
                        className="flex w-full min-w-0 items-center gap-2.5 px-3 py-2 text-left hover:bg-muted"
                      >
                        <span
                          aria-hidden
                          className="size-2.5 shrink-0 rounded-full"
                          style={{
                            background: `var(${schemaToken(hit.schema)})`,
                          }}
                        />
                        <span className="min-w-0 flex-1 truncate">
                          {hit.caption || schemaLabel(hit.schema)}
                        </span>
                        <span className="max-w-[50%] shrink-0 truncate text-sm text-muted-foreground">
                          {[schemaLabel(hit.schema), hit.case]
                            .filter(Boolean)
                            .join(", ")}
                        </span>
                      </button>
                    </li>
                  ))}
                  {hits.length > SHOWN ? (
                    <li className="px-3 py-2 text-sm text-muted-foreground">
                      There are more. Type more of the name.
                    </li>
                  ) : null}
                </ul>
              )}
            </section>
          ))}
        </div>
      )}
    </div>
  )
}
