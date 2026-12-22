// Claude Code, unmodified, asked in its print mode with no tool of its own.

import { writeFileSync } from "node:fs"

import { Failed, SCRATCH, SIGN_IN, objects, signInWith, start, words } from "./lib.mjs"

const PROGRAM = "/opt/ask/node_modules/.bin/claude"
const ENV = {
  CLAUDE_CONFIG_DIR: SIGN_IN,
  CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  DISABLE_AUTOUPDATER: "1",
  // A plan that is used up stays so for hours.
  CLAUDE_CODE_MAX_RETRIES: "3",
}

/** Claude Code doesn't list models. These names always mean the newest of their kind. */
export const models = async () => [
  { id: "opus", name: "Opus, the newest", vision: true },
  { id: "sonnet", name: "Sonnet, the newest", vision: true },
  { id: "haiku", name: "Haiku, the newest", vision: true },
  { id: "fable", name: "Fable, the newest", vision: true },
]

export async function ask({ model, system, prompt, pictures, effort }) {
  const content = pictures.flatMap(({ label, media_type, data }) => [
    { type: "text", text: `Image: ${label}` },
    { type: "image", source: { type: "base64", media_type, data } },
  ])
  content.push({ type: "text", text: prompt })
  writeFileSync(`${SCRATCH}/system.txt`, system || "Answer the question.")
  const child = start(
    PROGRAM,
    [
      ["--print", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json"],
      ["--include-partial-messages", "--no-session-persistence"],
      // Nothing but the model: no tool, no setting, no extension.
      ["--tools", "", "--strict-mcp-config", "--safe-mode", "--setting-sources", "", "--disable-slash-commands"],
      ["--permission-prompts", "none", "--max-turns", "1"],
      ["--system-prompt-file", `${SCRATCH}/system.txt`, "--model", model],
      effort ? ["--effort", effort] : [],
    ].flat(),
    ENV
  )
  child.stdin.end(`${JSON.stringify({ type: "user", message: { role: "user", content } })}\n`)
  let answered = null
  let result = null
  let stop = null
  for await (const line of objects(child.stdout)) {
    const event = line.type === "stream_event" ? line.event : null
    if (event?.type === "message_start") answered = event.message?.model ?? answered
    if (event?.type === "message_delta") stop = event.delta?.stop_reason ?? stop
    if (line.type === "result") result = line
  }
  const end = await child.ended
  if (!result) throw new Failed("container_failed", words(end.message || child.errors || "Claude Code gave no answer"))
  const { usage = {} } = result
  const counted = {
    input_tokens:
      (usage.input_tokens ?? 0) + (usage.cache_creation_input_tokens ?? 0) + (usage.cache_read_input_tokens ?? 0),
    output_tokens: usage.output_tokens ?? 0,
  }
  const spent = counted.input_tokens + counted.output_tokens > 0 ? counted : null
  if (stop === "refusal" || result.stop_reason === "refusal") {
    throw new Failed("refused", "Claude declined the request", spent)
  }
  const cutOff = (stop ?? result.stop_reason) === "max_tokens"
  if (result.is_error && !cutOff) throw problem(result, spent)
  return { text: result.result ?? "", model: answered, usage: spent, cut_off: cutOff }
}

function problem(result, spent) {
  const said = words(result.result || result.api_error || "no reason was given")
  const status = result.api_error_status
  if (result.api_error === "no_credential" || status === 401 || /not logged in|\/login/i.test(said)) {
    return new Failed("not_signed_in", "Claude Code isn't signed in", spent)
  }
  if (status === 429 || /\b(usage|session|weekly|hourly|5-hour) limit|hit your limit/i.test(said)) {
    return new Failed("plan_limit", said, spent)
  }
  return new Failed("container_failed", `Claude Code: ${said}`, spent)
}

export const signIn = (answers) =>
  signInWith(start(PROGRAM, ["auth", "login", "--claudeai"], { ...ENV, BROWSER: "false" }), {
    address: /https:\/\/claude\.(?:ai|com)\/\S+/,
  }, answers)
