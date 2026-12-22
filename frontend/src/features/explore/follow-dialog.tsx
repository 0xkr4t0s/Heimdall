import * as React from "react"

import type { ExploreSet, ExploreTest } from "@/api/gen/types.gen"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Field, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { entities, relationsOf } from "./model"
import { Choice } from "./parts"
import { useVocabulary } from "./use-words"

// GRAPH-011: from some entities to what they are linked to. The answer is a new search ("linked to
// these"), which can be narrowed, saved and followed further.
export function FollowDialog({
  open,
  onOpenChange,
  from,
  total,
  types,
  onFollow,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  from: ExploreSet
  total: number
  /** The types in `from`, to offer only links they can have. */
  types: string[]
  onFollow: (test: ExploreTest) => void
}) {
  const vocabulary = useVocabulary()
  const [by, setBy] = React.useState("")
  const [direction, setDirection] = React.useState("either")
  const [least, setLeast] = React.useState("1")
  const id = React.useId()
  const relations = vocabulary.data ? relationsOf(vocabulary.data, types) : []
  const relation = relations.find((r) => r.by === by)
  const n = Number(least)
  const valid = Number.isInteger(n) && n >= 1
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <form
          className="flex flex-col gap-4"
          onSubmit={(e) => {
            e.preventDefault()
            if (!valid) return
            onFollow({
              linked: {
                to: from,
                ...(relation ? { by: [relation.by] } : {}),
                ...(relation?.directed && direction !== "either"
                  ? { direction: direction as "in" | "out" }
                  : {}),
                ...(n > 1 ? { at_least: n } : {}),
              },
            })
            onOpenChange(false)
          }}
        >
          <DialogHeader>
            <DialogTitle>Follow links</DialogTitle>
            <DialogDescription>
              Shows what{" "}
              {total === 1 ? "this entity is" : `these ${entities(total)} are`}{" "}
              linked to, in place of the table. Go back to return here.
            </DialogDescription>
          </DialogHeader>
          <Choice
            label="By"
            value={relation ? by : ""}
            onChange={(next) => {
              setBy(next)
              setDirection("either")
            }}
            options={[
              { value: "", label: "Any link" },
              ...relations.map((r) => ({ value: r.by, label: r.label })),
            ]}
          />
          {relation?.directed ? (
            <Choice
              label="Show"
              value={direction}
              onChange={setDirection}
              options={[
                { value: "either", label: "Both ends" },
                { value: "out", label: relation.from },
                { value: "in", label: relation.to },
              ]}
            />
          ) : null}
          {total > 1 ? (
            <Field>
              <FieldLabel htmlFor={id}>
                Linked to at least this many of them
              </FieldLabel>
              <Input
                id={id}
                type="number"
                min={1}
                max={total}
                value={least}
                onChange={(e) => setLeast(e.target.value)}
              />
            </Field>
          ) : null}
          <DialogFooter>
            <Button type="submit" disabled={!valid}>
              Show what is linked
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
