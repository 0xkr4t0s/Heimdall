import { expect, test } from "@playwright/test"

import { seeded, signIn } from "./login.ts"
import { openSection } from "./sections.ts"

// UI-013: the overview starts from the case's question, lists what waits with the way to its
// action, reads what the case says without a failure, and says what changed since the last visit.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")

test("a case's overview: question, what waits, what it says, what changed", async ({
  page,
}) => {
  test.setTimeout(150_000) // signing in can wait 30 s for a fresh code, and two jobs follow
  await signIn(page)
  const me = await (await page.request.get("/api/auth/me")).json()
  const headers = { "X-CSRF-Token": me.csrf_token as string }
  const created = await page.request.post("/api/cases", {
    headers,
    data: {
      title: `Overview ${Date.now()}`,
      description: "Who published it first?\nStart with the oldest copy.",
    },
  })
  const caseId = (await created.json()).id as string
  await page.request.post(`/api/cases/${caseId}/notes`, {
    headers,
    data: { body_md: "The oldest copy is a reprint." },
  })

  await page.goto(`/cases/${caseId}`)
  const question = page.getByRole("region", { name: "Who published it first?" })
  await expect(question).toContainText("Start with the oldest copy.")
  const says = page.getByRole("region", { name: "What this case says so far" })
  // Every read behind it answered, so it can say that there is nothing.
  await expect(says).toContainText("Nothing yet")
  await expect(says.getByRole("alert")).toBeHidden()
  await expect(
    page.getByRole("region", { name: "Your last note" })
  ).toContainText("The oldest copy is a reprint.")
  await expect(
    page.getByRole("region", { name: "Waiting for you" })
  ).toBeHidden()

  // As if the case was last left an hour ago.
  await openSection(page, "Notes")
  await expect(question).toBeHidden() // the overview writes its visit as it goes
  await page.evaluate(
    `localStorage.setItem("heimdall:case-visits", JSON.stringify({ "${caseId}": { since: null, seen: new Date(Date.now() - 3600000).toISOString() } }))`
  )
  for (const ask_human of [false, true]) {
    const started = await page.request.post(`/api/cases/${caseId}/jobs`, {
      headers,
      data: {
        adapters: ["demo_echo"],
        input: { message: ask_human ? "asks" : "answers", ask_human },
      },
    })
    expect(started.status()).toBe(202)
  }
  await openSection(page, "Overview")
  await expect(
    page
      .getByRole("region", { name: "Since you were last here" })
      .getByRole("link", { name: /answers/ })
  ).toBeVisible({ timeout: 45_000 })
  await page
    .getByRole("region", { name: "Waiting for you" })
    .getByRole("link", { name: "Answer it" })
    .click({ timeout: 45_000 })
  await expect(page.getByRole("button", { name: /^Resume/ })).toBeEnabled()
})
