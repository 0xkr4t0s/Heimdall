import type {
  ExploreChain,
  ExploreLink,
  ExploreThing,
} from "@/api/gen/types.gen"
import { makeCase } from "@/test/msw"

// Test data for the Connections screen.

const here = { id: makeCase().id, title: makeCase().title }

export const thing = (
  id: string,
  caption: string,
  schema = "Person",
  inCase = here
): ExploreThing => ({ id, caption, schema, case: inCase })

export const makeLink = (more: Partial<ExploreLink> = {}): ExploreLink => ({
  kind: "relation",
  name: "Ownership",
  label: "owns",
  forward: null,
  relation: "rel",
  value: null,
  values: {},
  sources: ["operator"],
  evidence: [],
  first_seen: "2026-12-20T10:00:00Z",
  last_seen: "2026-12-21T10:00:00Z",
  ...more,
})

/** One link between each two things. */
export const chainOf = (
  things: ExploreThing[],
  links: ExploreLink[]
): ExploreChain => ({
  things,
  links: links.map((l) => [l]),
  length: links.length,
})
