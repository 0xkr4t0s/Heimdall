import type {
  CodeChangedFile,
  CodeChangeOut,
  CodeCheckReport,
} from "@/api/gen/types.gen"
import { allVisible } from "./model"

export type Area = CodeChangedFile["areas"][number]

/** Parts of Heimdall where a small change can do much, and what to look for. */
export const AREAS: Record<Area, { label: string; look: string }> = {
  egress: {
    label: "Network",
    look: "what leaves this computer, where to, and through which route",
  },
  sign_in: {
    label: "Sign-in and keys",
    look: "who gets in, and where keys are read or written",
  },
  evidence: {
    label: "Evidence",
    look: "that nothing stored is changed or deleted",
  },
  migrations: {
    label: "Database",
    look: "what happens to the data that is there",
  },
  dependencies: {
    label: "Dependencies",
    look: "what is new, and whether its name is the one you expect",
  },
  build: {
    label: "Build and checks",
    look: "what runs on your computer or on GitHub before anyone uses it",
  },
  agent_instructions: {
    label: "Agent instructions",
    look: "what later coding sessions are told to do",
  },
  helper: {
    label: "Local helper",
    look: "what it may do on your computer; it also makes this review",
  },
}

export type Row =
  | { kind: "hunk" | "note"; text: string }
  | { kind: "added"; now: number; text: string }
  | { kind: "removed"; was: number; text: string }
  | { kind: "same"; was: number; now: number; text: string }

/** Hunks as Git writes them, by line and with the lines' numbers. */
export function rows(diff: string): Row[] {
  const lines = diff.split("\n")
  // The text ends with a line break.
  if (lines.at(-1) === "") lines.pop()
  let [was, now] = [0, 0]
  return lines.map((line): Row => {
    const start = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line)
    if (start) {
      was = Number(start[1])
      now = Number(start[2])
      return { kind: "hunk", text: allVisible(line) }
    }
    const text = allVisible(line.slice(1))
    if (line.startsWith("+")) return { kind: "added", now: now++, text }
    if (line.startsWith("-")) return { kind: "removed", was: was++, text }
    if (line.startsWith("\\")) return { kind: "note", text: text.trim() }
    return { kind: "same", was: was++, now: now++, text }
  })
}

/** Whether a line of `diff` has a character that doesn't show. */
export const hidesSomething = (diff: string) => allVisible(diff) !== diff

/** The marked areas of a change, each with its files. */
export function marked(files: CodeChangedFile[]): [Area, CodeChangedFile[]][] {
  return (Object.keys(AREAS) as Area[])
    .map((area): [Area, CodeChangedFile[]] => [
      area,
      files.filter((file) => file.areas.includes(area)),
    ])
    .filter(([, inside]) => inside.length > 0)
}

/** The longest title the helper takes. */
export const TITLE_MAX = 200
export const TEXT_MAX = 50_000

/** Words for the pull request, from the session's commits. The operator reads and changes them. */
export function draft(
  change: CodeChangeOut,
  checks: CodeCheckReport | null
): { title: string; text: string } {
  const [first = "", ...others] = change.messages.map(allVisible)
  const [title, ...body] = first.split("\n")
  const parts = [body.join("\n").trim()]
  if (others.length)
    parts.push(
      [
        "Also in this change:",
        ...others.map((m) => `- ${m.split("\n")[0]}`),
      ].join("\n")
    )
  if (checks?.steps.length)
    parts.push(
      [
        "Checks in the coding container:",
        ...checks.steps.map(
          (s) => `- \`${s.name}\`: ${s.passed ? "passed" : "failed"}`
        ),
      ].join("\n")
    )
  parts.push("Written by Claude Code in Heimdall's Code panel.")
  return {
    title: title.trim().slice(0, TITLE_MAX),
    text: parts.filter(Boolean).join("\n\n").slice(0, TEXT_MAX),
  }
}
