import type { AcrossPart } from "@/api/gen/types.gen"
import { Choice } from "@/features/explore/parts"
import { captionOf } from "./model"

/** Which case something is done in; nothing to choose when only one knows the thing. */
export function PartChoice({
  label,
  parts,
  value,
  onChange,
}: {
  label: string
  parts: AcrossPart[]
  value: string
  onChange: (entityId: string) => void
}) {
  if (parts.length < 2) return null
  // One case can hold two entities that another case shows to be one thing.
  const twice = (id: string) => parts.filter((p) => p.case.id === id).length > 1
  return (
    <Choice
      label={label}
      value={value}
      options={parts.map((p) => ({
        value: p.id,
        label: twice(p.case.id)
          ? `${p.case.title}: ${captionOf(p)}`
          : p.case.title,
      }))}
      onChange={onChange}
    />
  )
}
