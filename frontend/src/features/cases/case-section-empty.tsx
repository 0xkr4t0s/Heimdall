import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"

// Empty states for case tabs until each tab is built (docs/12-ui-design.md §9: an empty screen invites action).
const SECTIONS = {
  overview: {
    title: "Nothing in this case yet",
    description:
      "Run a tool or upload a file. Findings, notes and summaries show up here.",
  },
  graph: {
    title: "No entities yet",
    description: "Entities appear here as tools find them.",
  },
  map: {
    title: "Nothing to map yet",
    description: "Entities, evidence and tracks with coordinates appear here.",
  },
  evidence: {
    title: "No evidence yet",
    description:
      "Upload a file or capture a page. Every item is hashed when it is saved.",
  },
  jobs: {
    title: "No jobs yet",
    description: "Start a job with New job. Progress streams in live.",
  },
  notes: {
    title: "No notes yet",
    description: "Write Markdown notes about the case or any entity.",
  },
} as const

export type CaseSection = keyof typeof SECTIONS

export function CaseSectionEmpty({ section }: { section: CaseSection }) {
  const { title, description } = SECTIONS[section]
  return (
    <Empty className="border bg-card">
      <EmptyHeader>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{description}</EmptyDescription>
      </EmptyHeader>
    </Empty>
  )
}
