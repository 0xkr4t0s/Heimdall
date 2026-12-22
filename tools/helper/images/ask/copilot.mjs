// GitHub's Copilot SDK, which runs GitHub's own Copilot CLI: the way GitHub offers for other apps.

import { copyFileSync, existsSync, mkdirSync, writeFileSync } from "node:fs"

import { CopilotClient, RuntimeConnection } from "@github/copilot-sdk"

import { Failed, SCRATCH, SIGN_IN, signInWith, start, words } from "./lib.mjs"

const PROGRAM = "/opt/ask/node_modules/.bin/copilot"
const HOME = `${SCRATCH}/copilot`
/** The sign-in, beside which the CLI would keep every conversation. Only this file is kept. */
const KEPT = "config.json"
const ENV = {
  COPILOT_HOME: HOME,
  // Unpacked when the image was built: nothing can be run from the scratch space.
  COPILOT_CACHE_HOME: "/opt/ask/cache",
  COPILOT_AUTO_UPDATE: "false",
  COPILOT_ALLOW_PROCESS_SPAWN: "0",
  DO_NOT_TRACK: "1",
}

function makeHome() {
  mkdirSync(HOME, { recursive: true })
  // There is no keychain in a container, and without this the CLI drops the sign-in once it has it.
  writeFileSync(`${HOME}/settings.json`, JSON.stringify({ storeTokenPlaintext: true }))
}

async function connected(work) {
  makeHome()
  if (!existsSync(`${SIGN_IN}/${KEPT}`)) throw new Failed("not_signed_in", "Copilot isn't signed in")
  copyFileSync(`${SIGN_IN}/${KEPT}`, `${HOME}/${KEPT}`)
  const { PATH, HTTPS_PROXY, HTTP_PROXY } = process.env
  const client = new CopilotClient({
    connection: RuntimeConnection.forStdio({ path: PROGRAM }),
    baseDirectory: HOME,
    workingDirectory: SCRATCH,
    useLoggedInUser: true,
    logLevel: "none",
    env: { PATH, HTTPS_PROXY, HTTP_PROXY, HOME: SCRATCH, ...ENV },
  })
  try {
    await client.start()
    if (!(await client.getAuthStatus()).isAuthenticated) {
      throw new Failed("not_signed_in", "Copilot isn't signed in")
    }
    return await work(client)
  } finally {
    await client.stop().catch(() => {})
  }
}

export const models = () =>
  connected(async (client) =>
    (await client.listModels()).map(({ id, name, capabilities }) => ({
      id,
      name: name || id,
      vision: Boolean(capabilities?.supports?.vision),
    }))
  )

export const ask = ({ model, system, prompt, pictures, effort }) =>
  connected(async (client) => {
    const session = await client.createSession({
      model,
      ...(effort ? { reasoningEffort: effort } : {}),
      // Nothing but the model: no tool, no extension, none of the CLI's own words.
      availableTools: [],
      systemMessage: { mode: "replace", content: system || "Answer the question." },
      enableConfigDiscovery: false,
      enableSessionTelemetry: false,
      infiniteSessions: { enabled: false },
      onPermissionRequest: () => ({ kind: "reject" }),
    })
    let answer = null
    let answered = null
    let usage = null
    let stop = null
    const over = new Promise((resolve, reject) => {
      session.on(({ type, data }) => {
        if (type === "assistant.message") answer = data.content ?? answer
        if (type === "assistant.usage") {
          answered = data.responseModel || data.model || answered
          stop = data.finishReason ?? stop
          usage = {
            input_tokens: (usage?.input_tokens ?? 0) + (data.inputTokens ?? 0),
            output_tokens: (usage?.output_tokens ?? 0) + (data.outputTokens ?? 0),
          }
        }
        if (type === "session.error") reject(problem(data, usage))
        if (type === "session.idle") resolve()
      })
    })
    const attachments = pictures.map(({ label, media_type, data }) => ({
      type: "blob",
      data,
      mimeType: media_type,
      displayName: `Image: ${label}`,
    }))
    await Promise.all([over, session.send({ prompt, attachments })])
    if (stop === "content_filter") throw new Failed("refused", "Copilot declined the request", usage)
    if (answer === null) throw new Failed("container_failed", "Copilot gave no answer", usage)
    return { text: answer, model: answered, usage, cut_off: stop === "length" }
  })

function problem({ errorType, statusCode, message }, usage) {
  const said = words(message)
  if (errorType === "authentication" || statusCode === 401 || /No GitHub OAuth token/.test(said)) {
    return new Failed("not_signed_in", "Copilot isn't signed in", usage)
  }
  if (errorType === "quota" || statusCode === 402 || /quota|premium request|AI credits|usage limit/i.test(said)) {
    return new Failed("plan_limit", said, usage)
  }
  return new Failed("container_failed", `Copilot: ${said}`, usage)
}

export async function signIn(answers) {
  makeHome()
  await signInWith(
    start(PROGRAM, ["login", "--device-code"], ENV),
    { address: /https:\/\/github\.com\/login\/device\S*/, code: /\b([A-Z0-9]{4}-[A-Z0-9]{4})\b/ },
    answers
  )
  if (!existsSync(`${HOME}/${KEPT}`)) throw new Failed("not_signed_in", "Copilot didn't keep the sign-in")
  copyFileSync(`${HOME}/${KEPT}`, `${SIGN_IN}/${KEPT}`)
}
