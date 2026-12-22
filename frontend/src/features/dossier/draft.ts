import { ApiError, errorMessage } from "@/api/errors"
import { getDossier, saveDossier } from "@/api/gen/sdk.gen"
import type { DossierOut } from "@/api/gen/types.gen"
import { shows, type Block } from "./model"

// A dossier being written. Every save sends the whole document with the revision it was made from,
// one at a time, a moment after the last change: each one is a row in the audit log. It lives
// outside React, so that a change made just before the operator leaves the page is still saved.

export type Document = { title: string; blocks: Block[] }

export type DraftState = {
  doc: Document
  /**
   * `saved`; `changed` and about to be saved; `saving`; `refused`, because a block can't be shown;
   * `failed`, and tried again; `behind`, because it was saved from somewhere else.
   */
  status: "saved" | "changed" | "saving" | "refused" | "failed" | "behind"
  message: string | null
  /** What is wrong with a block, by its id. */
  problems: Record<string, string>
  /** What the API has of each block (`shows`), by its id. */
  known: Record<string, string>
}

const RETRY_MS = 5_000
const MAX_RETRY_MS = 60_000
/** After typing stops. */
export const TYPING_MS = 1_200

const drafts = new Map<string, Draft>()

/** The document of a dossier someone has open here, or that isn't saved yet. */
export const openDraft = (id: string) => drafts.get(id)

export class Draft {
  readonly id: string
  private state: DraftState
  private revision: number
  /** The document as it was last saved, and the title it was saved with. */
  private savedDoc: Document
  private savedTitle: string
  private listeners = new Set<() => void>()
  private timer: ReturnType<typeof setTimeout> | undefined
  private running: Promise<void> | null = null
  private failures = 0
  private onSaved: (saved: DossierOut) => void

  constructor(from: DossierOut, onSaved: (saved: DossierOut) => void) {
    const doc = documentOf(from)
    this.id = from.id
    this.revision = from.revision
    this.savedDoc = doc
    this.savedTitle = doc.title
    this.onSaved = onSaved
    this.state = {
      doc,
      status: "saved",
      message: null,
      problems: {},
      known: knownOf(doc),
    }
    drafts.set(this.id, this)
  }

  readonly get = () => this.state

  readonly subscribe = (listener: () => void) => {
    this.listeners.add(listener)
    drafts.set(this.id, this)
    return () => {
      this.listeners.delete(listener)
      if (this.listeners.size === 0) void this.flush().then(() => this.leave())
    }
  }

  /** Without a page that shows it, a document that is saved needs no keeping. */
  private leave() {
    if (this.listeners.size === 0 && this.state.status === "saved")
      drafts.delete(this.id)
  }

  /** The dossier is gone. */
  drop() {
    clearTimeout(this.timer)
    this.savedDoc = this.state.doc
    this.set({ status: "saved" })
    drafts.delete(this.id)
  }

  private set(next: Partial<DraftState>) {
    this.state = { ...this.state, ...next }
    this.listeners.forEach((listener) => listener())
  }

  /** Changes the document, and saves it after `delay` without another change. */
  change(edit: (doc: Document) => Document, delay = 0) {
    const doc = edit(this.state.doc)
    if (doc === this.state.doc) return
    const problems = { ...this.state.problems }
    // What was wrong with a block that was changed or removed isn't any more.
    for (const id of Object.keys(problems)) {
      const was = this.state.doc.blocks.find((b) => b.id === id)
      const is = doc.blocks.find((b) => b.id === id)
      if (!was || !is || shows(was) !== shows(is)) delete problems[id]
    }
    if (this.state.status === "behind") return this.set({ doc, problems })
    this.set({
      doc,
      problems,
      status: this.running ? "saving" : "changed",
      message: null,
    })
    this.later(delay)
  }

  private later(delay: number) {
    clearTimeout(this.timer)
    this.timer = setTimeout(() => void this.save(), delay)
  }

  /** Saves what isn't saved yet; true when all of it is. */
  async flush(): Promise<boolean> {
    if (this.running) await this.running
    if (this.state.doc !== this.savedDoc && this.state.status !== "behind")
      await this.save()
    return this.state.status === "saved"
  }

  private save(): Promise<void> {
    clearTimeout(this.timer)
    this.running ??= this.send().finally(() => {
      this.running = null
    })
    return this.running
  }

  private async send() {
    while (this.state.doc !== this.savedDoc) {
      const sent = this.state.doc
      this.set({ status: "saving", message: null })
      try {
        const { data } = await saveDossier({
          path: { dossier_id: this.id },
          body: {
            revision: this.revision,
            // It has to have one; until it does, it keeps the last.
            title: sent.title.trim() || this.savedTitle,
            blocks: sent.blocks,
          },
          throwOnError: true,
        })
        this.failures = 0
        this.revision = data.revision
        this.savedDoc = sent
        this.savedTitle = data.title
        this.set({ known: knownOf(sent), problems: {} })
        this.onSaved(data)
      } catch (e) {
        return this.refuse(e, sent)
      }
    }
    this.set({ status: "saved", message: null })
    // Saved by a later try, after the page was left.
    this.leave()
  }

  private refuse(e: unknown, sent: Document) {
    const status = e instanceof ApiError ? e.status : 0
    if (status === 409)
      return this.set({ status: "behind", message: errorMessage(e) })
    if (status === 422) {
      const { problems, rest } = blockProblems(e, sent.blocks)
      return this.set({
        status: "refused",
        problems,
        message: rest ?? null,
      })
    }
    this.set({ status: "failed", message: errorMessage(e) })
    // Gone or signed out: trying again changes nothing.
    if (status >= 400 && status < 500 && status !== 429) return
    this.failures += 1
    this.later(Math.min(RETRY_MS * 2 ** (this.failures - 1), MAX_RETRY_MS))
  }

  /** Marks blocks that an export was refused for. */
  blame(problems: Record<string, string>) {
    this.set({ problems: { ...this.state.problems, ...problems } })
  }

  /** After it was saved from somewhere else: goes on with that document, or puts this one over it. */
  async catchUp(keep: "mine" | "theirs") {
    const { data } = await getDossier({
      path: { dossier_id: this.id },
      throwOnError: true,
    })
    this.revision = data.revision
    const theirs = documentOf(data)
    this.savedDoc = theirs
    this.savedTitle = theirs.title
    this.onSaved(data)
    if (keep === "theirs") {
      this.set({
        doc: theirs,
        status: "saved",
        message: null,
        problems: {},
        known: knownOf(theirs),
      })
    } else {
      this.set({ status: "changed", message: null, known: knownOf(theirs) })
      await this.flush()
    }
  }
}

function documentOf(from: DossierOut): Document {
  // The API gives every block its id.
  return { title: from.title, blocks: from.blocks as Block[] }
}

const knownOf = (doc: Document) =>
  Object.fromEntries(doc.blocks.map((b) => [b.id, shows(b)]))

/** The errors of a 422 at the blocks they are about, and the first that is about none. */
export function blockProblems(e: unknown, blocks: Block[]) {
  const problems: Record<string, string> = {}
  let rest: string | undefined
  for (const { loc, msg } of (e instanceof ApiError && e.problem.errors) ||
    []) {
    const at = loc.indexOf("blocks")
    const block = at < 0 ? undefined : blocks[Number(loc[at + 1])]
    if (block)
      problems[block.id] = problems[block.id]
        ? `${problems[block.id]}; ${msg}`
        : msg
    else rest ??= msg
  }
  if (Object.keys(problems).length === 0) rest ??= errorMessage(e)
  return { problems, rest }
}
