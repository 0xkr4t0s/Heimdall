import type {
  Across,
  AcrossEntity,
  AcrossPart,
  AcrossProperty,
  AcrossStatement,
} from "@/api/gen/types.gen"
import { makeCase } from "@/test/msw"

// Test data for one thing across cases: a person known in two of them.

export const FIRE = { id: makeCase().id, title: makeCase().title }
export const CRANE = {
  id: "01K6CASE000000000000000002",
  title: "Harbour crane",
}
export const SHA = "9f2c".padEnd(64, "0")

export const makeEntity = (
  id: string,
  caption: string,
  schema = "Person",
  kase = FIRE
): AcrossEntity => ({ id, caption, schema, case: kase })

export const jane: AcrossPart = {
  ...makeEntity("e-jane", "Jane Doe"),
  merged: [],
  known_since: "2026-12-01T10:00:00Z",
}
export const janet: AcrossPart = {
  ...makeEntity("e-janet", "Janet Doe", "Person", CRANE),
  merged: [],
  known_since: "2026-12-10T10:00:00Z",
}

let nextId = 1
export const said = (
  of: AcrossPart,
  more: Partial<AcrossStatement> = {}
): AcrossStatement => ({
  id: nextId++,
  entity_id: of.id,
  case_id: of.case.id,
  source: "operator",
  origin: "operator",
  run_id: null,
  evidence_sha256: null,
  confidence: 1,
  known_since: "2026-12-01T10:00:00Z",
  last_seen: "2026-12-20T10:00:00Z",
  retracted_at: null,
  ...more,
})

export function makeProperty(
  name: string,
  label: string,
  values: [string, AcrossStatement[]][],
  more: Partial<AcrossProperty> = {}
): AcrossProperty {
  return {
    name,
    label,
    type: "string",
    disagree: false,
    total: values.length,
    values: values.map(([value, by]) => ({
      value,
      cut: false,
      entity: null,
      total: by.length,
      said: by,
    })),
    ...more,
  }
}

export function makeAcross(more: Partial<Across> = {}): Across {
  return {
    at: null,
    known: true,
    entity: makeEntity("e-jane", "Jane Doe"),
    entities: [jane, janet],
    links: [{ a: "e-jane", b: "e-janet", why: "email" }],
    words: [],
    properties: [
      makeProperty("name", "Name", [
        ["Jane Doe", [said(jane)]],
        ["Janet Doe", [said(janet)]],
      ]),
      makeProperty("email", "E-Mail", [
        [
          "jane@example.org",
          [
            said(jane),
            said(janet, {
              source: "demo_echo",
              origin: "adapter",
              confidence: 0.6,
              evidence_sha256: SHA,
            }),
          ],
        ],
      ]),
      makeProperty(
        "birthDate",
        "Birth date",
        [
          ["1980-05-02", [said(jane)]],
          ["1981", [said(janet)]],
        ],
        { type: "date", disagree: true }
      ),
    ],
    linked: [],
    notes: [],
    changes: null,
    truncated: false,
    ...more,
  }
}
