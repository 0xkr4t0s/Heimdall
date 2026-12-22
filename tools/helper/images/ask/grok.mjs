// xAI's Grok Build, unmodified, over the Agent Client Protocol: the way xAI offers for other programs.

import { writeFileSync } from "node:fs"
import { createInterface } from "node:readline"

import { Failed, SCRATCH, SIGN_IN, objects, signInWith, start, words } from "./lib.mjs"

const PROGRAM = "/opt/ask/node_modules/.bin/grok"
const ENV = {
  GROK_HOME: `${SCRATCH}/grok`,
  // Only the sign-in is kept. Grok writes every conversation beside its settings.
  GROK_AUTH_PATH: `${SIGN_IN}/auth.json`,
  DISABLE_TELEMETRY: "1",
  DISABLE_ERROR_REPORTING: "1",
  GROK_DISABLE_AUTOUPDATER: "1",
  GROK_TELEMETRY_TRACE_UPLOAD: "false",
  GROK_TURN_SUMMARY: "0",
  GROK_SESSION_RECAP: "0",
  GROK_PROMPT_SUGGESTIONS: "0",
  GROK_WORKFLOWS: "0",
  GROK_GOAL: "0",
  GROK_MANAGED_MCPS_ENABLED: "0",
}
/** Every tool of this version. An empty list of allowed ones would allow them all. */
const TOOLS = [
  "Agent,run_terminal_cmd,read_file,search_replace,list_dir,grep,kill_task,todo_write,get_task_output,wait_tasks",
  "scheduler_create,scheduler_delete,scheduler_list,monitor,search_tool,use_tool,workflow,enter_plan_mode",
  "exit_plan_mode,ask_user_question,send_feedback,image_gen,image_edit,image_to_video,reference_to_video,write",
  "x_search,web_search,web_fetch,update_goal",
].join(",").split(",")

export async function models() {
  const child = start(PROGRAM, ["models"], ENV)
  const found = []
  let signedIn = true
  for await (const line of createInterface({ input: child.stdout })) {
    if (/not authenticated/i.test(line)) signedIn = false
    const id = line.match(/^\s+[*-]\s+(\S+)/)?.[1]
    if (id) found.push({ id, name: id, vision: true })
  }
  if (!signedIn) throw new Failed("not_signed_in", "Grok isn't signed in")
  if (!found.length) throw new Failed("container_failed", `Grok: ${words(child.errors) || "no models were listed"}`)
  return found
}

export async function ask({ model, system, prompt, pictures, effort }) {
  const profile = { name: "heimdall", description: "Answers one question", disallowedTools: TOOLS }
  // JSON is YAML too.
  writeFileSync(`${SCRATCH}/profile.md`, `---\n${JSON.stringify(profile)}\n---\n`)
  const child = start(
    PROGRAM,
    [
      ["--disable-web-search", "--no-memory", "--no-subagents", "--no-plan"],
      ["agent", "--no-leader", "--agent-profile", `${SCRATCH}/profile.md`, "--model", model],
      effort ? ["--reasoning-effort", effort] : [],
      ["stdio"],
    ].flat(),
    ENV
  )
  const waiting = new Map()
  let text = ""
  const send = (message) => child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`)
  const call = (method, params) =>
    new Promise((resolve, reject) => {
      const id = waiting.size + 1
      waiting.set(id, { resolve, reject })
      send({ id, method, params })
    })
  const listening = (async () => {
    for await (const message of objects(child.stdout)) {
      if (message.method && message.id !== undefined) {
        // It asks for a right or a file. There is none to give.
        send({ id: message.id, error: { code: -32601, message: "not available" } })
      } else if (message.method === "session/update") {
        const { update } = message.params ?? {}
        if (update?.sessionUpdate === "agent_message_chunk" && update.content?.type === "text") {
          text += update.content.text
        }
      } else if (waiting.has(message.id)) {
        const { resolve, reject } = waiting.get(message.id)
        if (message.error) reject(problem(message.error))
        else resolve(message.result)
      }
    }
    const end = await child.ended
    const why = new Failed("container_failed", `Grok ended early: ${words(end.message || child.errors)}`)
    for (const { reject } of waiting.values()) reject(why)
  })()
  try {
    const hello = await call("initialize", {
      protocolVersion: 1,
      clientCapabilities: { fs: { readTextFile: false, writeTextFile: false }, terminal: false },
      clientInfo: { name: "heimdall", version: "1" },
    })
    const kept = hello.authMethods?.find(({ id }) => id === "cached_token")
    if (!kept) throw new Failed("not_signed_in", "Grok isn't signed in")
    await call("authenticate", { methodId: kept.id, _meta: { headless: true } })
    const { sessionId } = await call("session/new", {
      cwd: SCRATCH,
      mcpServers: [],
      _meta: { systemPromptOverride: system || "Answer the question." },
    })
    const blocks = pictures.flatMap(({ label, media_type, data }) => [
      { type: "text", text: `Image: ${label}` },
      { type: "image", mimeType: media_type, data },
    ])
    const { stopReason, _meta: meta } = await call("session/prompt", {
      sessionId,
      prompt: [...blocks, { type: "text", text: prompt }],
    }).catch((e) => {
      // Grok calls an answer that got too long an error.
      if (/truncated by max_tokens/.test(e.message)) return { stopReason: "max_tokens" }
      throw e
    })
    const counted = meta?.usage
    const usage = counted
      ? { input_tokens: counted.inputTokens ?? 0, output_tokens: counted.outputTokens ?? 0 }
      : null
    if (stopReason === "refusal") throw new Failed("refused", "Grok declined the request", usage)
    if (stopReason === "cancelled") throw new Failed("container_failed", "Grok stopped before it answered", usage)
    const answered = Object.keys(meta?.modelUsage ?? counted?.modelUsage ?? {})[0] ?? meta?.modelId ?? null
    return { text, model: answered, usage, cut_off: stopReason === "max_tokens" }
  } finally {
    child.kill()
    await listening.catch(() => {})
  }
}

function problem({ code, message, data }) {
  const said = words([message, typeof data === "string" ? data : data?.message].filter(Boolean).join(": "))
  if (code === -32000 || /not signed in|unauthori[sz]ed|\b401\b/i.test(said)) {
    return new Failed("not_signed_in", "Grok isn't signed in")
  }
  if (/usage limit|rate limit|quota|out of credits|\b(402|429)\b/i.test(said)) return new Failed("plan_limit", said)
  return new Failed("container_failed", `Grok: ${said}`)
}

export const signIn = (answers) =>
  signInWith(start(PROGRAM, ["login", "--device-auth"], ENV), {
    address: /https:\/\/[a-z.]*x\.ai\/\S+/,
    code: /\b([A-Z0-9]{4}-?[A-Z0-9]{4})\b/,
  }, answers)
