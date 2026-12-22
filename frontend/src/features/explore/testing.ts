import type {
  ExploreItem,
  ExploreVocabulary,
  PivotOut,
} from "@/api/gen/types.gen"
import { makeCase } from "@/test/msw"

// Test data for the Explorer: a small piece of the model, and rows of the table.

const type = (
  name: string,
  kind_of: string[],
  more: Partial<ExploreVocabulary["types"][number]> = {}
) => ({
  name,
  label: name,
  plural: `${name}s`,
  kind_of,
  is_abstract: false,
  featured: [],
  link: null,
  ...more,
})
const prop = (
  name: string,
  label: string,
  of: string,
  kind: string,
  range: string | null = null
) => ({ name, label, of, kind, range })

export const vocabulary: ExploreVocabulary = {
  types: [
    type("Company", ["Asset", "LegalEntity", "Thing"]),
    type("Domain", ["Thing"]),
    type("Ownership", ["Interval"], {
      link: { from: "owner", to: "asset", directed: true },
    }),
    type("Person", ["LegalEntity", "Thing"], {
      featured: ["name", "country", "birthDate"],
    }),
    type("UserAccount", ["Thing"], { featured: ["username", "service"] }),
  ],
  properties: [
    prop("asset", "Asset", "Ownership", "entity", "Asset"),
    prop("birthDate", "Birth date", "Person", "date"),
    prop("country", "Country", "Thing", "country"),
    prop("email", "Email", "LegalEntity", "email"),
    prop("name", "Name", "Thing", "name"),
    prop("owner", "Owner", "Ownership", "entity", "LegalEntity"),
    prop("owner", "Owner", "UserAccount", "entity", "LegalEntity"),
  ],
}

export function makeItem(
  id: string,
  caption: string,
  schema: string,
  {
    values = {},
    ...more
  }: Omit<Partial<ExploreItem>, "values"> & {
    values?: Record<string, string[]>
  } = {}
): ExploreItem {
  const { id: caseId, title } = makeCase()
  return {
    id,
    caption,
    schema,
    case: { id: caseId, title },
    marks: [],
    sources: ["operator"],
    first_seen: "2026-12-20T10:00:00Z",
    last_seen: "2026-12-21T10:00:00Z",
    updated_at: "2026-12-21T10:00:00Z",
    values: Object.fromEntries(
      Object.entries(values).map(([name, all]) => [
        name,
        {
          total: all.length,
          values: all.map((value) => ({
            value,
            cut: false,
            entity: null,
            sources: ["operator"],
            evidence: [],
          })),
        },
      ])
    ),
    ...more,
  }
}

export function makePivot(value: string, more: Partial<PivotOut> = {}) {
  return {
    adapter: "ti_rdap",
    title: "Domain registration",
    kind: "Url",
    value,
    input: { domain: value },
    enabled: true,
    off_reason: null,
    noisy: false,
    ...more,
  } satisfies PivotOut
}
