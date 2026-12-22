import type {
  TableEntity,
  TableMapping,
  TablePreview,
} from "@/api/gen/types.gen"
import { schemaLabel } from "@/features/graph/model"
import { count, type Model } from "./model"
import { Problems } from "./result"
import { ThingDot } from "./things"

/** What an import would do, before it does it. */
export function PreviewView({
  preview,
  mapping,
  model,
}: {
  preview: TablePreview
  /** The mapping it is of. */
  mapping: TableMapping
  model: Model
}) {
  const types = Object.entries(preview.schemata).sort((a, b) => b[1] - a[1])
  // Things before the links between them, each type together.
  const rank = new Map(
    types
      .map(([schema]) => schema)
      .sort((a, b) => Number(!!model.ends(a)) - Number(!!model.ends(b)))
      .map((schema, i) => [schema, i])
  )
  const entities = [...preview.entities].sort(
    (a, b) => (rank.get(a.schema) ?? 0) - (rank.get(b.schema) ?? 0)
  )
  /** A link is known by what it joins. */
  const caption = (entity: TableEntity) => {
    const ends = model.ends(entity.schema)?.map((end) => entity.props[end]?.[0])
    return ends?.every(Boolean)
      ? ends.join(" → ")
      : entity.caption || schemaLabel(entity.schema)
  }
  const schemaOf = new Map(mapping.things.map((t) => [t.key, t.schema]))
  return (
    <section
      aria-label="Preview"
      className="flex flex-col gap-4 rounded-xl border bg-card px-5 py-4"
    >
      <div className="flex flex-col gap-1.5">
        <p>
          <span className="font-semibold">
            {count(preview.rows, "row")} would add{" "}
            {count(preview.created, "entity", "entities")}
          </span>{" "}
          with {count(preview.statements, "value")}.
          {preview.updated
            ? ` ${count(preview.updated, "entity", "entities")} the case already has would get more.`
            : ""}
          {preview.unchanged
            ? ` ${count(preview.unchanged, "entity", "entities")} would stay as they are.`
            : ""}
        </p>
        <ul className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
          {types.map(([schema, n]) => (
            <li key={schema} className="flex items-center gap-1.5">
              <ThingDot schema={schema} />
              {schemaLabel(schema)}{" "}
              <span className="text-muted-foreground">
                {n.toLocaleString("en-US")}
              </span>
            </li>
          ))}
        </ul>
      </div>
      {preview.left_out.length ? (
        <div className="overflow-x-auto">
          <h4 className="pb-1 text-sm font-semibold">Values left out</h4>
          <table className="w-full min-w-[480px] text-left text-sm">
            <thead className="text-muted-foreground">
              <tr>
                <th className="py-1 pr-3 font-normal">For</th>
                <th className="py-1 pr-3 font-normal">Why</th>
                <th className="py-1 pr-3 font-normal">Example</th>
                <th className="py-1 text-right font-normal">Times</th>
              </tr>
            </thead>
            <tbody>
              {preview.left_out.map((left, i) => (
                <tr key={i} className="border-t align-top">
                  <td className="py-1.5 pr-3">
                    {left.column ?? left.thing}
                    {left.prop ? (
                      <span className="text-muted-foreground">
                        {" "}
                        as{" "}
                        {model
                          .label(schemaOf.get(left.thing) ?? "", left.prop)
                          .toLowerCase()}
                      </span>
                    ) : null}
                  </td>
                  <td className="py-1.5 pr-3">{left.reason}</td>
                  <td className="max-w-48 truncate py-1.5 pr-3">
                    {left.example ?? ""}
                    {left.lines.length ? (
                      <span className="text-muted-foreground">
                        {" "}
                        row {left.lines[0]}
                      </span>
                    ) : null}
                  </td>
                  <td className="py-1.5 text-right tabular-nums">
                    {left.count.toLocaleString("en-US")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}
      {preview.unused_columns.length ? (
        <p className="text-sm text-muted-foreground">
          Not used: {preview.unused_columns.join(", ")}.
        </p>
      ) : null}
      <Problems problems={preview.problems} total={preview.problems_total} />
      {entities.length ? (
        <div className="flex flex-col gap-1.5">
          <h4 className="text-sm font-semibold">The first of each type</h4>
          <ul className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
            {entities.map((entity, i) => (
              <li
                key={i}
                className="flex min-w-0 flex-col gap-1 rounded-lg border px-3 py-2 text-sm"
              >
                <span className="flex items-center gap-1.5">
                  <ThingDot schema={entity.schema} />
                  <span className="truncate font-medium">
                    {caption(entity)}
                  </span>
                  {entity.known ? (
                    <span className="ml-auto shrink-0 text-xs text-muted-foreground">
                      In the case
                    </span>
                  ) : null}
                </span>
                <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2">
                  {Object.entries(entity.props)
                    .filter(
                      ([prop]) => !model.ends(entity.schema)?.includes(prop)
                    )
                    .map(([prop, values]) => (
                      <div key={prop} className="contents">
                        <dt className="text-muted-foreground">
                          {model.label(entity.schema, prop)}
                        </dt>
                        <dd className="break-words">{values.join(", ")}</dd>
                      </div>
                    ))}
                </dl>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </section>
  )
}
