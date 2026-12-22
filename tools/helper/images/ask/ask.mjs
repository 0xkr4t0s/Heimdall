// What runs in a subscription's container (card S2, AI-014). It puts one question to the provider's own
// program, which the operator signed in to, or signs it in, and tells the helper what came of it.
//
// The helper writes one JSON object on a line of stdin, and for a sign-in a second one with the code the
// operator was given. The answers are JSON objects on lines of stdout: {open} when signing in, and at
// the end {done} or {failed}. Whatever the provider's program writes itself never gets there.

import { mkdirSync } from "node:fs"

import { Failed, SCRATCH, objects, words } from "./lib.mjs"
import * as provider from "./provider.mjs"

async function main() {
  process.umask(0o077)
  mkdirSync(SCRATCH, { recursive: true })
  const answers = objects(process.stdin)
  const { value: asked } = await answers.next()
  switch (asked?.do) {
    case "ask":
      return provider.ask(asked)
    case "models":
      return { models: await provider.models() }
    case "sign_in":
      await provider.signIn(answers)
      return {}
    default:
      throw new Failed("bad_input", "the container doesn't know that request")
  }
}

main().then(
  (done) => finish({ done }),
  (e) =>
    finish({
      failed: {
        code: e instanceof Failed ? e.code : "container_failed",
        message: words(e.message),
        usage: e.usage ?? null,
      },
    })
)

function finish(part) {
  process.stdout.write(`${JSON.stringify(part)}\n`, () => process.exit(0))
}
