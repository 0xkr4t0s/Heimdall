import type { QuestionOut, QuestionStep } from "@/api/gen/types.gen"
import { makeCase } from "@/test/msw"

// Test data for questions in plain words.

export const makeStep = (more: Partial<QuestionStep> = {}): QuestionStep => ({
  seq: 1,
  tool: "find",
  input: { set: { find: { where: [{ type: { is: ["Person"] } }] } } },
  by: "model",
  result: { items: [], total: 0, next_cursor: null },
  error: null,
  ran_at: "2026-12-22T10:00:05Z",
  ...more,
})

export function makeQuestion(more: Partial<QuestionOut> = {}): QuestionOut {
  const { id, title } = makeCase()
  const made: QuestionOut = {
    id: "Q1",
    text: "Who is Russian?",
    status: "done",
    answer_status: "answered",
    everywhere: false,
    root_id: "Q1",
    parent_id: null,
    changed_step: null,
    created_at: "2026-12-22T10:00:00Z",
    cases: [{ id, title }],
    left_out: [],
    steps: [makeStep()],
    answer: { status: "answered", sentences: [], missing: "", dropped: 0 },
    error_class: null,
    error: null,
    model: "claude-opus-5-6",
    cost: {
      calls: 3,
      input_tokens: 9000,
      output_tokens: 700,
      cost_micros: 50_000,
      unpriced_calls: 0,
    },
    started_at: "2026-12-22T10:00:01Z",
    ended_at: "2026-12-22T10:00:20Z",
    line: [],
    ...more,
  }
  // Every question is in its own line.
  return made.line.length ? made : { ...made, line: [made] }
}
