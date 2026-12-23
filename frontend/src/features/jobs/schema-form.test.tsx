import * as React from "react"
import { render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { describe, expect, it } from "vitest"

import { SchemaForm, fieldsOf, type FormValues } from "./schema-form"

const optional = (schema: object, title: string) => ({
  anyOf: [schema, { type: "null" }],
  default: null,
  title,
})

const schema = {
  type: "object",
  properties: {
    bbox: optional({ type: "array", items: { type: "number" } }, "Box"),
    scenes: optional({ type: "array", items: { type: "string" } }, "Scenes"),
    from: optional({ type: "string", format: "date" }, "From"),
    polygon: optional({ type: "object" }, "Polygon"),
  },
}

function Form({ onValues }: { onValues: (v: FormValues) => void }) {
  const [values, setValues] = React.useState<FormValues>({})
  return (
    <SchemaForm
      caseId="C1"
      schema={schema}
      values={values}
      errors={{}}
      onChange={(next) => {
        setValues(next)
        onValues(next)
      }}
    />
  )
}

describe("SchemaForm", () => {
  it("leaves out an optional field it has no control for", () => {
    expect(fieldsOf(schema).map((f) => f.name)).toEqual([
      "bbox",
      "scenes",
      "from",
    ])
    expect(fieldsOf({ ...schema, required: ["polygon"] })).toHaveLength(4)
  })

  it("reads lists separated by commas, and days", async () => {
    let values: FormValues = {}
    render(<Form onValues={(v) => (values = v)} />)
    const user = userEvent.setup()
    const box = screen.getByLabelText(/Box/)
    await user.type(box, "13.4, -52.5, x,")
    expect(box).toHaveValue("13.4, -52.5, x,")
    await user.type(screen.getByLabelText(/Scenes/), "S2A_1 , S2B_2")
    await user.type(screen.getByLabelText(/From/), "2026-06-01")
    expect(values).toEqual({
      bbox: [13.4, -52.5, "x"],
      scenes: ["S2A_1", "S2B_2"],
      from: "2026-06-01",
    })
    await user.clear(box)
    expect(values).not.toHaveProperty("bbox")
  })
})
