import { http, HttpResponse } from "msw"

import type {
  DossierBlock,
  DossierLiveBlock,
  DossierOut,
  DossierSave,
} from "@/api/gen/types.gen"
import { api, makeCase, server } from "@/test/msw"

export const CASE = makeCase().id
export const DOSSIER = "01K6DOSSIER000000000000001"

export function makeDossier(overrides: Partial<DossierOut> = {}): DossierOut {
  return {
    id: DOSSIER,
    case_id: CASE,
    title: "Who owns the ship",
    revision: 1,
    blocks: [],
    created_at: "2026-12-22T10:00:00Z",
    updated_at: "2026-12-22T10:00:00Z",
    ...overrides,
  }
}

/** What the API says of a block in these tests: a caption for an entity, an empty set otherwise. */
function liveOf(block: DossierBlock): DossierLiveBlock[] {
  const rest = {
    id: block.id ?? "",
    placed_at: "2026-12-22T10:00:00Z",
    changes: [],
    more_changes: 0,
    problem: null,
  }
  if (block.kind === "entity")
    return [
      {
        ...rest,
        kind: "entity",
        now: {
          id: block.entity,
          caption: `Entity ${block.entity}`,
          schema: "Person",
          kind: "Person",
          props: [],
          whole: true,
          location: null,
        },
      },
    ]
  if (block.kind === "set")
    return [
      {
        ...rest,
        kind: "set",
        now: { heading: "", columns: [], rows: [], total: 0 },
      },
    ]
  return []
}

/** A dossier that is kept and refused as the API does it: a save needs the newest revision. */
export function serveDossier(from: DossierOut) {
  const state = {
    dossier: from,
    saves: [] as DossierSave[],
    /** Blocks asked for, one request each. */
    read: [] as string[],
    live: {} as Record<string, Partial<DossierLiveBlock>>,
    /** Answers the next save instead. */
    refuse: null as Response | null,
  }
  const at = api(`/dossiers/${from.id}`)
  server.use(
    http.get(at, () => HttpResponse.json(state.dossier)),
    http.put(at, async ({ request }) => {
      const body = (await request.json()) as DossierSave
      state.saves.push(body)
      if (state.refuse) {
        const refused = state.refuse
        state.refuse = null
        return refused
      }
      if (body.revision !== state.dossier.revision)
        return HttpResponse.json(
          { title: "Conflict", status: 409, detail: "it was saved since" },
          { status: 409 }
        )
      state.dossier = {
        ...state.dossier,
        title: body.title,
        blocks: body.blocks,
        revision: body.revision + 1,
      }
      return HttpResponse.json(state.dossier)
    }),
    http.get(`${at}/live`, ({ request }) => {
      const asked = new URL(request.url).searchParams.getAll("block")
      state.read.push(...asked)
      return HttpResponse.json({
        id: from.id,
        revision: state.dossier.revision,
        computed_at: "2026-12-22T10:05:00Z",
        blocks: state.dossier.blocks
          .filter((b) => asked.includes(b.id ?? ""))
          .flatMap(liveOf)
          .map((b) => ({ ...b, ...state.live[b.id] })),
      })
    }),
    http.get(api(`/cases/${CASE}/exports`), () => HttpResponse.json([])),
    http.get(api(`/cases/${CASE}/dossiers`), () =>
      HttpResponse.json([
        {
          id: from.id,
          title: state.dossier.title,
          revision: state.dossier.revision,
          blocks: state.dossier.blocks.length,
          created_at: from.created_at,
          updated_at: from.updated_at,
          exported_at: null,
        },
      ])
    )
  )
  return state
}

/** A 422 about a block, as the API words it. */
export const refusal = (n: number, msg: string, from: "body" | "" = "body") =>
  HttpResponse.json(
    {
      title: "Unprocessable Content",
      status: 422,
      errors: [{ loc: [...(from ? [from] : []), "blocks", n], msg }],
    },
    { status: 422 }
  )
