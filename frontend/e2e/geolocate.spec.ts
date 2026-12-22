import { deflateSync } from "node:zlib"
import { expect, test, type Page } from "@playwright/test"

import { seeded, signIn } from "./login.ts"

// MG.8a, MG.8b, V4a, V4b (UI-006, UI-008, GEO-010, GEO-012, GEO-003 part): a geolocation investigation worked by hand.
// Open it from Evidence, mark a clue on the picture, put a candidate on the map, confirm it against
// a second picture, and find the location on the case Map tab and in the graph. Then the same tools by keyboard, in the dark theme.
// 1280 px wide throughout: the three panes have to fit beside the sidebar.
test.skip(!seeded, "run through scripts/e2e-smoke.sh, which seeds the operator")
test.use({ viewport: { width: 1280, height: 800 } })

/** A small PNG gradient made here, so the test needs no fixture file. */
function png(width: number, height: number): Buffer {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    return c >>> 0
  })
  const crc = (buf: Buffer) => {
    let c = 0xffffffff
    for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8)
    return (c ^ 0xffffffff) >>> 0
  }
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type, "ascii"), data])
    const out = Buffer.alloc(body.length + 8)
    out.writeUInt32BE(data.length, 0)
    body.copy(out, 4)
    out.writeUInt32BE(crc(body), body.length + 4)
    return out
  }
  const header = Buffer.alloc(13)
  header.writeUInt32BE(width, 0)
  header.writeUInt32BE(height, 4)
  header.set([8, 2, 0, 0, 0], 8) // 8-bit RGB
  const raw = Buffer.alloc((width * 3 + 1) * height)
  const seed = Date.now() % 251 // a different file, so a different hash, on every run
  for (let y = 0; y < height; y++) {
    const row = y * (width * 3 + 1)
    for (let x = 0; x < width; x++) {
      const i = row + 1 + x * 3
      raw[i] = (x * 255) / width
      raw[i + 1] = (y * 255) / height
      raw[i + 2] = seed
    }
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ])
}

async function noSidewaysScroll(page: Page) {
  const overflow = await page.evaluate<number>(
    "document.documentElement.scrollWidth - window.innerWidth"
  )
  expect(overflow).toBeLessThanOrEqual(0)
}

test("MG.8a: geolocate by hand, then see it on the map and in the graph", async ({
  page,
}) => {
  await signIn(page)
  await page.getByRole("button", { name: "New case" }).first().click()
  const caseDialog = page.getByRole("dialog")
  await caseDialog.getByLabel("Title").fill("E2E geolocate")
  await caseDialog.getByRole("button", { name: "Create case" }).click()
  await expect(page).toHaveURL(/\/cases\/[0-9A-Z]{26}$/)
  const sections = page.getByRole("navigation", { name: "Case sections" })

  // Entry point: the Evidence tab.
  await sections.getByRole("link", { name: "Evidence" }).click()
  await page.getByLabel("Upload files").setInputFiles({
    name: "street.png",
    mimeType: "image/png",
    buffer: png(320, 240),
  })
  await page.getByLabel("Upload files").setInputFiles({
    name: "reference.png",
    mimeType: "image/png",
    buffer: png(400, 300),
  })
  await page.getByText("street.png").first().click()
  const detail = page.getByRole("complementary", { name: "Selected evidence" })
  await detail.getByRole("button", { name: "Geolocate" }).click()
  await expect(page).toHaveURL(/\/geolocate\/[0-9A-Z]{26}$/)
  const workspaceUrl = page.url()
  const media = page.getByRole("region", { name: "Media" })
  const mapPane = page.getByRole("region", { name: "Map", exact: true }).first()
  const trail = page.getByRole("region", { name: "Trail" })
  await expect(trail.getByText("Opened the investigation")).toBeVisible()
  // The agent's controls: the mode switches, and the budget is raised in its dialog.
  const settings = page.getByLabel("Investigation settings")
  const agent = page.getByRole("group", { name: "Agent" })
  await expect(agent.getByRole("button", { name: "Run" })).toBeVisible()
  await agent.getByRole("button", { name: "Step" }).click()
  await expect(trail.getByText("Switched to step mode")).toBeVisible()
  await expect(settings.getByText("0 of 8")).toBeVisible()
  await page.getByRole("button", { name: "Edit budget" }).click()
  await page
    .getByRole("dialog")
    .getByLabel(/^Rounds/)
    .fill("12")
  await page.getByRole("dialog").getByRole("button", { name: "Save" }).click()
  await expect(settings.getByText("0 of 12")).toBeVisible()
  await noSidewaysScroll(page)

  // A clue box, drawn on the picture.
  const surface = media.getByTestId("subject-surface")
  const box = (await surface.boundingBox())!
  await page.mouse.move(box.x + box.width * 0.2, box.y + box.height * 0.25)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.6, box.y + box.height * 0.7, {
    steps: 4,
  })
  await page.mouse.up()
  const clueForm = media.getByRole("form", { name: "New clue" })
  await expect(clueForm.getByLabel("Left")).toHaveValue(/^(19|20|21)/)
  await clueForm.getByLabel("Kind of clue").selectOption("street_sign")
  await clueForm.getByLabel("What you see").fill("Blue street sign, white text")
  await clueForm.getByRole("button", { name: "Add clue" }).click()
  await expect(
    media.getByRole("button", {
      name: "Clue: Blue street sign, white text, Checked by you",
    })
  ).toBeVisible()
  await expect(trail.getByText("Added a clue")).toBeVisible()

  // A candidate, placed with a click on the map.
  await mapPane.getByRole("button", { name: "Add candidate" }).click()
  const canvas = mapPane.locator("canvas.maplibregl-canvas")
  await expect(canvas).toBeVisible()
  const candidateForm = mapPane.getByRole("form", { name: "New candidate" })
  await expect(async () => {
    await canvas.click({ position: { x: 150, y: 120 } })
    await expect(candidateForm.getByLabel("Latitude, longitude")).toHaveValue(
      /^-?\d+\.\d{5}, -?\d+\.\d{5}$/,
      { timeout: 1_000 }
    )
  }).toPass()
  const position = await candidateForm
    .getByLabel("Latitude, longitude")
    .inputValue()
  await candidateForm.getByLabel("Radius (m)").fill("250")
  await candidateForm.getByLabel("Name").fill("Harbour gate")
  await candidateForm.getByLabel("Blue street sign, white text").check()
  await candidateForm.getByRole("button", { name: "Save candidate" }).click()
  const candidates = mapPane.getByRole("list", { name: "Candidates" })
  await expect(candidates.getByText("Not checked")).toBeVisible()
  await expect(
    candidates.getByRole("button", { name: "Blue street sign, white text" })
  ).toBeVisible() // its supporting clue

  // Confirm it on the check screen: its one clue drawn on the reference and marked.
  await candidates.getByRole("link", { name: "Confirm location" }).click()
  await expect(
    page.getByRole("heading", { name: "Is this Harbour gate?" })
  ).toBeVisible()
  await expect(page.getByLabel(/Accuracy in metres/)).toHaveValue("250")
  await expect(
    page.getByRole("img", { name: "Reference: reference.png" })
  ).toBeVisible()
  await expect(
    page.getByRole("button", { name: "Confirm (1 left to judge)" })
  ).toBeDisabled()
  await noSidewaysScroll(page)
  const reference = (await page.getByTestId("check-reference").boundingBox())!
  await page.mouse.move(reference.x + 40, reference.y + 40)
  await page.mouse.down()
  await page.mouse.move(reference.x + 160, reference.y + 120, { steps: 4 })
  await page.mouse.up()
  await expect(page.getByTestId("check-reference-region")).toBeVisible()
  await page.keyboard.press("1")
  await expect(page.getByRole("status")).toHaveText(
    "1 same, 0 different, 0 can't tell"
  )
  // Confirm waits for the mark to be saved; after that a reload goes on where it was left.
  const confirm = page.getByRole("button", { name: "Confirm Harbour gate" })
  await expect(confirm).toBeEnabled()
  await page.reload()
  await expect(confirm).toBeEnabled()
  await expect(page.getByTestId("check-reference-region")).toBeVisible()
  await page.getByLabel(/What convinces you/).fill("Same gate")
  await confirm.click()
  await expect(page).toHaveURL(workspaceUrl)
  await expect(trail.getByText("Note: Same gate")).toBeVisible()
  await expect(
    trail.getByText("Same: Blue street sign, white text")
  ).toBeVisible()
  await expect(trail.getByText("Verification bundle saved")).toBeVisible()
  await expect(trail.getByRole("img", { name: "Side by side" })).toBeVisible()
  await expect(
    candidates.getByText("Checked by you", { exact: true })
  ).toBeVisible()
  await expect(trail.getByText("Confirmed the location")).toBeVisible()
  await expect(page.getByRole("heading", { level: 1 })).toContainText(
    "Checked by you"
  )

  // The case Map tab shows it.
  await candidates.getByRole("button", { name: /Harbour gate/ }).click()
  await candidates.getByRole("link", { name: "Show on the case map" }).click()
  await expect(page).toHaveURL(/\/map$/)
  const onMap = page.getByRole("complementary", { name: "On this map" })
  await expect(onMap.getByText("Harbour gate")).toBeVisible()
  await expect(onMap.getByText(`${position}, good to 250 m`)).toBeVisible()
  await expect(page.locator("canvas.maplibregl-canvas")).toBeVisible()
  await noSidewaysScroll(page)

  // What else was there (GEO-030): the file doesn't say when it was made, so the operator does.
  const caseMapUrl = page.url()
  await onMap.getByRole("link", { name: "What else was here?" }).first().click()
  await expect(
    page.getByText(/The time of this place isn't known/)
  ).toBeVisible()
  const question = page.getByRole("form", { name: "Place and time" })
  await expect(question.getByLabel("Latitude, longitude")).toHaveValue(position)
  const field = (ms: number) =>
    new Date(ms - new Date(ms).getTimezoneOffset() * 60_000)
      .toISOString()
      .slice(0, 16)
  await question.getByLabel(/^From/).fill(field(Date.now() - 3_600_000))
  await question.getByLabel(/^To/).fill(field(Date.now() + 120_000))
  await question.getByRole("button", { name: "Search" }).click()
  const results = page.getByRole("list", { name: "Results by time" })
  // The newest: a run before this one left its picture at the same place.
  const picture = results.getByRole("button", { name: /street\.png/ }).last()
  await picture.click()
  await expect(results.getByText("In this case")).toBeVisible()
  await expect(
    page.getByRole("list", { name: "Already in Heimdall" })
  ).toContainText("Nothing found. From earlier searches only.")
  await noSidewaysScroll(page)

  // The same question in another case finds the picture there, and adds it with its evidence.
  const asked = new URL(page.url()).search
  await page.goto("/cases")
  await page.getByRole("button", { name: "New case" }).first().click()
  await caseDialog.getByLabel("Title").fill("E2E nearby")
  await caseDialog.getByRole("button", { name: "Create case" }).click()
  await expect(page).toHaveURL(/\/cases\/[0-9A-Z]{26}$/)
  await page.goto(`${new URL(page.url()).pathname}/map/nearby${asked}`)
  await picture.click()
  await expect(
    results.getByRole("link", { name: "E2E geolocate" })
  ).toBeVisible()
  await results.getByRole("button", { name: "Add to the case" }).click()
  await expect(results.getByText("In this case")).toBeVisible()
  await results.getByRole("link", { name: "Graph" }).click()
  await expect(
    page
      .getByRole("navigation", { name: "Entities in view" })
      .getByRole("button", { name: "street.png Image" })
  ).toBeVisible()
  await page.goto(caseMapUrl)

  // And the graph has the geolocation, linked to the picture.
  await sections.getByRole("link", { name: "Graph" }).click()
  const inView = page.getByRole("navigation", { name: "Entities in view" })
  await expect(
    inView.getByRole("button", { name: "Harbour gate Geolocation" })
  ).toBeVisible()
  await expect(
    inView.getByRole("button", { name: "street.png Image" })
  ).toBeVisible()
  await expect(
    page.getByRole("img", { name: /Graph of 2 entities and 1 links/ })
  ).toBeVisible()

  // Dark theme, keyboard only: every tool is a real control that takes focus and Enter.
  await page.evaluate("window.localStorage.setItem('heimdall:theme', 'dark')")
  await page.goto(workspaceUrl)
  await expect(page.locator("html")).toHaveClass(/dark/)
  await expect(trail.getByText("Confirmed the location")).toBeVisible()
  await media.getByRole("button", { name: "Add clue" }).focus()
  await page.keyboard.press("Enter")
  await expect(clueForm.getByLabel("What you see")).toBeFocused()
  await page.keyboard.type("Left-hand traffic")
  await page.keyboard.press("Tab") // Left
  await page.keyboard.type("10")
  await page.keyboard.press("Tab")
  await page.keyboard.type("10")
  await page.keyboard.press("Tab")
  await page.keyboard.type("40")
  await page.keyboard.press("Tab")
  await page.keyboard.type("30")
  await page.keyboard.press("Enter")
  await expect(
    media.getByRole("button", {
      name: "Clue: Left-hand traffic, Checked by you",
    })
  ).toBeVisible()

  await mapPane.getByRole("button", { name: "Draw area" }).focus()
  await page.keyboard.press("Enter")
  const areaForm = mapPane.getByRole("form", { name: "New area" })
  await areaForm.getByRole("button", { name: "It is not here" }).focus()
  await page.keyboard.press("Enter")
  await areaForm.getByLabel(/^Corners/).focus()
  await page.keyboard.type("10, 10\n10, 20\n20, 15")
  await areaForm.getByLabel(/^Why/).focus()
  await page.keyboard.type("Not the mainland")
  await page.keyboard.press("Enter")
  await expect(media.getByText("Not the mainland")).toBeVisible()

  await mapPane.getByRole("button", { name: "Add candidate" }).focus()
  await page.keyboard.press("Enter")
  await candidateForm.getByLabel("Latitude, longitude").focus()
  await page.keyboard.type("51.5007, -0.1246")
  await page.keyboard.press("Enter")
  const second = candidates.getByRole("button", {
    name: /51\.50070, -0\.12460/,
  })
  await expect(second).toBeVisible()
  // Reject it from the keyboard; the investigation keeps its one confirmed location.
  await candidates.getByRole("button", { name: "Reject" }).focus()
  await page.keyboard.press("Enter")
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Reject candidate" })
    .focus()
  await page.keyboard.press("Enter")
  await mapPane.getByRole("button", { name: /^Ruled out/ }).click()
  await expect(
    mapPane
      .getByRole("list", { name: "Ruled out candidates" })
      .getByText("Ruled out", { exact: true })
  ).toBeVisible()

  // The pane dividers move with the arrow keys.
  const divider = page.getByRole("separator", { name: "Resize the media pane" })
  const before = Number(await divider.getAttribute("aria-valuenow"))
  await divider.focus()
  await page.keyboard.press("ArrowLeft")
  expect(Number(await divider.getAttribute("aria-valuenow"))).toBeLessThan(
    before
  )
  await noSidewaysScroll(page)
})
