// What the providers' modules share.

import { spawn } from "node:child_process"
import { createInterface } from "node:readline"

/** Where the sign-in is kept: a volume of its own for each provider. */
export const SIGN_IN = "/sign-in"
/** Everything else a program writes goes here, and is gone with the container. */
export const SCRATCH = "/tmp/ask"

export const say = (part) => process.stdout.write(`${JSON.stringify(part)}\n`)

/** Why there is no answer. `code` is one of the helper's failure codes. */
export class Failed extends Error {
  constructor(code, message, usage) {
    super(message)
    this.code = code
    this.usage = usage
  }
}

/**
 * Starts the provider's program. Only what is named here is in its environment, with the way out.
 */
export function start(command, args, env = {}, options = {}) {
  const { PATH, HTTPS_PROXY, HTTP_PROXY, https_proxy, http_proxy } = process.env
  const child = spawn(command, args, {
    cwd: SCRATCH,
    stdio: ["pipe", "pipe", "pipe"],
    env: { PATH, HOME: SCRATCH, HTTPS_PROXY, HTTP_PROXY, https_proxy, http_proxy, ...env },
    ...options,
  })
  child.stdin.on("error", () => {}) // it may end before it has read everything
  child.errors = ""
  child.stderr.setEncoding("utf8").on("data", (piece) => {
    child.errors = (child.errors + piece).slice(-4000)
  })
  child.ended = new Promise((resolve) => {
    child.on("error", (e) => resolve({ code: null, message: e.message }))
    child.on("close", (code) => resolve({ code }))
  })
  return child
}

/** Each line of `stream` that is a JSON object. */
export async function* objects(stream) {
  for await (const line of createInterface({ input: stream, crlfDelay: Infinity })) {
    try {
      const value = JSON.parse(line)
      if (value && typeof value === "object") yield value
    } catch {
      // Not every line is for programs.
    }
  }
}

/** Text a terminal would show, without its colours and links. */
export const plain = (text) =>
  text.replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)/g, "").replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, "")

/** The provider's words, short enough for a message to the operator. */
export const words = (text) => plain(String(text ?? "")).replace(/\s+/g, " ").trim().slice(0, 300)

/**
 * Signs in with a program that prints an address, and sees it through. `address` and `code` find the
 * address and the one-time code in what it prints; without `code` the operator brings one back.
 */
export async function signInWith(child, { address, code }, answers) {
  let shown = ""
  let asked = false
  const look = (piece) => {
    shown = (shown + piece).slice(-20_000)
    const text = plain(shown)
    const url = text.match(address)?.[0]
    const given = code && text.match(code)?.[1]
    if (asked || !url || (code && !given)) return
    asked = true
    say({ open: { url, code: given || null, wants_code: !code } })
    if (!code) {
      answers.next().then(({ value }) => {
        if (value) child.stdin.write(`${value.code}\n`)
      })
    }
  }
  child.stdout.setEncoding("utf8").on("data", look)
  child.stderr.on("data", look)
  const end = await child.ended
  if (end.code !== 0) {
    const last = plain(child.errors || shown).trim().split("\n").filter((line) => line.trim()).slice(-2).join(" ")
    throw new Failed("not_signed_in", `the sign-in didn't work: ${words(end.message || last)}`)
  }
}
