// End-to-end check of the whole app in a real browser. Clicks through every
// page, makes (and undoes) real edits, and fails on any console error, broken
// page or sideways scrolling.
//
// Needs the app running locally with demo data and sign-in bypassed:
//   cargo run -- demo-data && cargo run      (with DEV_AUTH_BYPASS=1 in .env)
//   cd web && npm run e2e [-- screenshot-dir]
//
// BASE_URL picks another server. Everything it creates is named "E2E …" and removed again.

import assert from "node:assert/strict"
import { mkdirSync } from "node:fs"
import { chromium } from "playwright"

const BASE = process.env.BASE_URL ?? "http://localhost:3000"
const shots = process.argv[2]
if (shots) mkdirSync(shots, { recursive: true })
const tag = `E2E ${Date.now().toString(36)}`

const browser = await chromium.launch()
const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } })
const errors = []
// A 422 is the server refusing bad input, which some steps do on purpose.
page.on("console", (m) => m.type() === "error" && !/status of 422/.test(m.text()) && errors.push(m.text()))
page.on("pageerror", (e) => errors.push(String(e)))
page.on("dialog", (d) => d.accept())

let passed = 0
const failures = []
async function step(name, fn) {
  const before = errors.length
  try {
    await fn()
    assert.deepEqual(errors.slice(before), [], "console errors")
    passed++
    console.log(`  ✓ ${name}`)
  } catch (e) {
    failures.push(name)
    console.log(`  ✗ ${name}\n      ${String(e.message ?? e).split("\n").join("\n      ")}`)
    if (shots) await page.screenshot({ path: `${shots}/FAILED-${name.replace(/\W+/g, "-")}.png` }).catch(() => {})
  }
}

let loads = 0
async function open(hash) {
  // A fresh load each time (changing only the #hash wouldn't reset the page).
  await page.goto(`${BASE}/app/?load=${++loads}${hash}`)
  await page.locator(".main h1").first().waitFor()
  await page.waitForLoadState("networkidle")
}
// Waits for a toast saying this (an older one may still be fading out).
const toast = async (re) => {
  await page.locator(".toast", { hasText: re }).waitFor({ timeout: 8000 }).catch(async () => {
    const seen = await page.locator(".toast").allInnerTexts()
    throw new Error(`no toast matching ${re}; saw ${JSON.stringify(seen)}`)
  })
}
const noSideways = async () => {
  const [sw, cw] = await page.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth])
  assert.ok(sw <= cw + 1, `page scrolls sideways (${sw} > ${cw})`)
}
const shot = (name) => shots && page.screenshot({ path: `${shots}/${name}.png`, fullPage: true })

console.log(`Checking ${BASE}`)

// ---- Every page loads ------------------------------------------------------------
const PAGES = [
  ["#/", "Overview"],
  ["#/transactions", "Transactions"],
  ["#/spending", "Spending"],
  ["#/income", "Income"],
  ["#/investments", "Investments"],
  ["#/hsa", "HSA"],
  ["#/loans", "Loans"],
  ["#/accounts", "Accounts"],
  ["#/trips", "Trips"],
  ["#/recurring", "Recurring"],
  ["#/rules", "Rules"],
  ["#/settings", "Settings"],
  ["#/settings/categories", "Categories"],
]
for (const [hash, title] of PAGES) {
  await step(`${title} page loads`, async () => {
    await open(hash)
    assert.equal(await page.locator(".main h1").first().innerText(), title)
    assert.equal(await page.getByText("Couldn't load").count(), 0)
    assert.equal(await page.locator(".nv[aria-current=page]").count(), 1, "one nav item is current")
    await noSideways()
    await shot(title.toLowerCase())
  })
}

await step("the sidebar navigates between pages", async () => {
  await open("#/")
  for (const label of ["Spending", "Accounts", "Settings", "Overview"]) {
    await page.locator(".nav .nv", { hasText: label }).click()
    await page.locator(".main h1", { hasText: label }).waitFor()
  }
})

await step("old addresses open the new pages", async () => {
  for (const [from, hash] of [["/", "#/"], ["/spending", "#/spending"], ["/accounts", "#/accounts"], ["/settings/categories", "#/settings/categories"]]) {
    await page.goto(`${BASE}${from}`)
    await page.locator(".main h1").first().waitFor()
    assert.ok(page.url().endsWith(`/app/${hash === "#/" ? "" : hash}`), `${from} → ${page.url()}`)
  }
})

await step("server pages share the dark design and navigation", async () => {
  for (const path of ["/settings/connections", "/settings/security", "/settings/import", "/settings/export", "/settings/coverage"]) {
    await page.goto(`${BASE}${path}`)
    const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor)
    assert.equal(bg, "rgb(12, 13, 15)", `${path} background`)
    assert.ok(await page.locator('.nav a[href="/app/#/settings"]').count(), `${path} links back to the app`)
  }
})

// ---- Overview --------------------------------------------------------------------
await step("overview: month switcher and charts", async () => {
  await open("#/")
  const label = page.locator(".month-switch span")
  const now = await label.innerText()
  await page.getByRole("button", { name: "Previous month" }).click()
  await page.waitForFunction((n) => document.querySelector(".month-switch span")?.textContent !== n, now)
  assert.notEqual(await label.innerText(), now)
  await page.getByRole("button", { name: "Next month" }).click()
  await page.waitForFunction((n) => document.querySelector(".month-switch span")?.textContent === n, now)
  for (const r of ["1M", "3M", "All", "1Y"]) await page.locator(".seg button", { hasText: r }).first().click()
  assert.ok(await page.locator("svg path").count() > 3, "charts drew")
})

await step("overview: search jumps to transactions", async () => {
  await open("#/")
  await page.keyboard.press("Meta+k")
  await page.keyboard.type("starbucks")
  await page.waitForTimeout(400)
  await page.waitForLoadState("networkidle")
  await page.locator(".tx tbody tr").first().waitFor()
  const titles = await page.locator(".tx .merchant .link-btn").allInnerTexts()
  assert.ok(titles.length > 0 && titles.every((t) => /starbucks/i.test(t)), `search results: ${titles.slice(0, 3)}`)
})

// ---- Transactions: rename, category, trip ----------------------------------------------
await step("transactions: rename one, then put the bank's name back", async () => {
  await open("#/transactions")
  await page.getByLabel("Search transactions").fill("blue bottle")
  await page.waitForTimeout(400)
  await page.waitForLoadState("networkidle")
  await page.locator(".tx tbody tr").first().click()
  const panel = page.locator(".panel")
  await panel.getByLabel("Name").fill(`${tag} coffee`)
  await panel.getByRole("button", { name: "Rename this one" }).click()
  await toast(/Renamed/)
  await page.locator(".panel h2", { hasText: `${tag} coffee` }).waitFor()
  await panel.getByRole("button", { name: "Use the bank's name" }).click()
  await page.locator(".panel h2", { hasText: "Blue Bottle Coffee" }).waitFor()
  await page.keyboard.press("Escape")
  assert.equal(await page.locator(".panel").count(), 0, "Escape closes the panel")
})

await step("transactions: split one across two categories, then remove the split", async () => {
  await open("#/transactions")
  await page.getByLabel("Search transactions").fill("trader joe")
  await page.waitForTimeout(400)
  await page.waitForLoadState("networkidle")
  await page.locator(".tx tbody tr").first().click()
  const panel = page.locator(".panel")
  await panel.getByRole("button", { name: "Split across categories" }).click()
  const status = panel.getByRole("status")
  await status.filter({ hasText: /second category/ }).waitFor()
  assert.equal(await panel.getByRole("button", { name: "Save split" }).isDisabled(), true, "can't save a half-filled split")
  await panel.getByLabel("Line 1 amount").fill("10")
  await panel.getByLabel("Line 2 category").selectOption({ label: "Shopping" })
  await panel.getByRole("button", { name: "Fill line 2 with the rest" }).click()
  await status.filter({ hasText: "Adds up exactly." }).waitFor()
  await panel.getByRole("button", { name: "Save split" }).click()
  await toast(/Split into 2 categories/)
  await panel.getByText("Split across 2 categories.").waitFor()
  await panel.getByRole("button", { name: "Edit the split" }).click()
  assert.equal(await panel.getByLabel("Line 1 amount").inputValue(), "10.00", "the saved split loads back")
  await panel.getByRole("button", { name: "Remove split" }).click()
  await toast(/rules decide again/)
  await panel.getByRole("button", { name: "Split across categories" }).waitFor()
  await page.keyboard.press("Escape")
})

await step("transactions: filters and review tab", async () => {
  await open("#/transactions")
  await Promise.all([page.waitForResponse(/category=none/), page.getByRole("button", { name: /To review/ }).click()])
  await page.waitForTimeout(100)
  const pills = await page.locator(".tx tbody .pill-empty").count()
  const rows = await page.locator(".tx tbody tr").count()
  assert.ok(rows > 0 && pills === rows, "every row needs a category")
  await page.getByRole("button", { name: "All", exact: true }).click()
  await Promise.all([page.waitForResponse(/account=/), page.getByLabel("Account").selectOption({ index: 1 })])
  await page.waitForTimeout(100)
  const accounts = new Set(await page.locator(".tx tbody td:nth-child(5)").allInnerTexts())
  assert.equal(accounts.size, 1, "one account shown")
  await page.getByRole("button", { name: "Load more" }).click()
  await page.waitForFunction(() => document.querySelectorAll(".tx tbody tr").length > 50)
})

await step("transactions: select two and make a trip from them, then delete it", async () => {
  await open("#/transactions")
  const boxes = page.locator(".tx tbody input[type=checkbox]")
  await boxes.nth(3).check()
  await boxes.nth(4).check()
  await page.getByLabel("Add selected to a trip").selectOption("new")
  await page.getByLabel("Trip name").fill(`${tag} trip`)
  await page.getByRole("button", { name: "Create" }).click()
  await toast(/Created .* with 2 transactions/)
  await open("#/trips")
  await page.locator(".trip-card", { hasText: `${tag} trip` }).click()
  await page.locator(".main h1", { hasText: `${tag} trip` }).waitFor()
  assert.match(await page.locator(".tx-head h2").first().innerText(), /2 transactions/)
  await page.getByRole("button", { name: "Delete" }).click()
  await page.locator(".main h1", { hasText: "Trips" }).waitFor()
  assert.equal(await page.locator(".trip-card", { hasText: `${tag} trip` }).count(), 0)
})

// ---- Trips -------------------------------------------------------------------------
await step("trips: suggestions from the trip's dates can be added and removed", async () => {
  await open("#/trips")
  await page.locator(".trip-card").first().click()
  await page.locator(".kpi .label", { hasText: "Per day" }).waitFor()
  const count = async () => Number((await page.locator(".tx-head h2").first().innerText()).match(/\d+/)[0])
  const before = await count()
  const box = page.locator("input[type=checkbox][aria-label^='Select']").first()
  await box.check()
  await page.getByRole("button", { name: /Add 1 to trip/ }).click()
  await toast(/Added 1 transaction/)
  await page.waitForFunction((b) => Number(document.querySelector(".tx-head h2")?.textContent?.match(/\d+/)?.[0]) === b + 1, before)
  await page.locator(".tx button", { hasText: "Remove" }).last().click()
  await page.waitForFunction((b) => Number(document.querySelector(".tx-head h2")?.textContent?.match(/\d+/)?.[0]) === b, before)
})

// ---- Spending -------------------------------------------------------------------------
await step("spending: set a soft limit, see it, remove it", async () => {
  await open("#/spending")
  const row = page.locator(".cat-row", { has: page.getByRole("button", { name: /limit/ }) }).first()
  const name = await row.locator(".t").innerText()
  await row.getByRole("button", { name: /Set a limit|Change limit/ }).click()
  await page.getByLabel(`Monthly limit for ${name}`).fill("99999")
  await page.getByRole("button", { name: "Save" }).click()
  await toast(new RegExp(name))
  await page.locator(".cat-row", { hasText: "of $99,999" }).waitFor()
  await page.locator(".cat-row", { hasText: "of $99,999" }).getByRole("button", { name: "Change limit" }).click()
  await page.getByRole("button", { name: "Remove" }).click()
  await toast(/Removed/)
})

await step("spending: open a category and step through months", async () => {
  await open("#/spending")
  await page.locator(".cat-row a").first().click()
  await page.locator(".card h2", { hasText: "Top merchants" }).waitFor()
  await page.locator(".mbar").nth(9).click()
  await page.waitForFunction(() => location.hash.includes("month="))
  assert.ok((await page.locator(".tx tbody tr").count()) >= 0)
  await page.getByRole("link", { name: /Spending/ }).first().click()
})

await step("spending: a bad limit is refused with a message", async () => {
  await open("#/spending")
  await page.locator(".cat-row").getByRole("button", { name: /limit/ }).first().click()
  await page.locator(".cat-row input").fill("lots")
  await page.getByRole("button", { name: "Save" }).click()
  await toast(/dollars/)
})

// ---- Income, investments, accounts -----------------------------------------------------
await step("income: find regular payers", async () => {
  await open("#/income")
  await page.getByRole("button", { name: "Find regular payers" }).click()
  await toast(/regular payer/)
  assert.ok((await page.locator(".rec").count()) > 0, "payers listed")
})

await step("investments: periods, one account, HSA and Loans tabs", async () => {
  await open("#/investments")
  for (const p of ["1M", "All", "1Y"]) {
    await page.locator(".head .seg button", { hasText: p }).click()
    await page.waitForLoadState("networkidle")
  }
  await page.locator(".acct-pick button").nth(1).click()
  await page.waitForLoadState("networkidle")
  assert.equal(await page.locator(".acct-pick.on").count(), 1)
  assert.ok((await page.locator(".tx tbody tr").count()) > 0, "holdings listed")
  await page.getByRole("tab", { name: "HSA" }).click()
  await page.locator(".main h1", { hasText: "HSA" }).waitFor()
  await page.getByRole("tab", { name: "Loans" }).click()
  await page.locator(".main h1", { hasText: "Loans" }).waitFor()
})

await step("accounts: open one, rename it, rename it back", async () => {
  await open("#/accounts")
  await page.locator(".acct-link").first().click()
  await page.locator(".card h2", { hasText: "Balance history" }).waitFor()
  const name = page.getByLabel("Name", { exact: true })
  const before = await name.inputValue()
  await name.fill(`${tag} account`)
  await page.getByRole("button", { name: "Save", exact: true }).click()
  await toast(/Saved/)
  await page.locator(".main h1", { hasText: `${tag} account` }).waitFor()
  await name.fill(before)
  await page.getByRole("button", { name: "Save", exact: true }).click()
  await page.locator(".main h1", { hasText: before }).waitFor()
})

await step("accounts: the add form refuses a bad balance", async () => {
  await open("#/accounts")
  await page.getByRole("button", { name: "Add manual account" }).click()
  await page.getByPlaceholder("Direct Loan").fill(`${tag} loan`)
  await page.getByPlaceholder("Loan servicer").fill("Nobody")
  await page.getByPlaceholder("12500").fill("a lot")
  await page.getByRole("button", { name: "Add account" }).click()
  await toast(/dollars/)
})

// ---- Recurring, rules, categories -----------------------------------------------------------
await step("recurring: add a bill, pause it, delete it", async () => {
  await open("#/recurring")
  await page.getByRole("button", { name: "Add recurring" }).click()
  const form = page.locator(".card", { hasText: "New recurring item" })
  await form.getByLabel("Name").fill(`${tag} gym`)
  await form.getByPlaceholder("15.49").fill("45")
  await form.getByRole("button", { name: "Add" }).click()
  await toast(/Tracking/)
  const row = page.locator(".rec", { hasText: `${tag} gym` })
  await row.getByRole("button", { name: "Pause" }).click()
  await page.locator(".rec.paused", { hasText: `${tag} gym` }).waitFor()
  await page.locator(".rec", { hasText: `${tag} gym` }).getByRole("button", { name: /Delete/ }).click()
  await toast(/Stopped tracking/)
  // The list reloads just after the message.
  await page.locator(".rec", { hasText: `${tag} gym` }).waitFor({ state: "detached" })
})

await step("rules: write one, turn it off, delete it", async () => {
  const pattern = `E2E${Date.now().toString(36).toUpperCase()}`
  await open("#/rules")
  await page.getByRole("button", { name: "New rule" }).click()
  await page.getByLabel("Text to match").fill(pattern)
  await page.locator(".rule-form").getByLabel("Category").selectOption({ label: "Gifts & Donations" })
  await page.getByRole("button", { name: "Save rule" }).click()
  await toast(/Rule saved/)
  const row = page.locator(".rec", { hasText: pattern })
  await row.getByRole("switch").click()
  await toast(/Rule off/)
  await page.locator(".rec", { hasText: pattern }).getByRole("button", { name: "Delete" }).click()
  await toast(/Rule deleted/)
})

await step("rules: a broken regex is refused", async () => {
  await open("#/rules")
  await page.getByRole("button", { name: "New rule" }).click()
  await page.getByLabel("Match", { exact: true }).selectOption("regex")
  await page.getByLabel("Text to match").fill("(")
  await page.locator(".rule-form").getByLabel("Category").selectOption({ label: "Travel" })
  await page.getByRole("button", { name: "Save rule" }).click()
  await page.locator(".toast").waitFor()
  assert.doesNotMatch(await page.locator(".toast").innerText(), /Rule saved/)
})

await step("categories: rename one and back; duplicates are refused", async () => {
  await open("#/settings/categories")
  const row = page.locator(".rec", { hasText: "Gifts & Donations" })
  await row.getByRole("button", { name: "Edit" }).click()
  await page.locator(".rec input[aria-label=Name]").fill(`${tag} gifts`)
  await page.getByRole("button", { name: "Save" }).click()
  await toast(/Saved/)
  await page.locator(".rec", { hasText: `${tag} gifts` }).getByRole("button", { name: "Edit" }).click()
  await page.locator(".rec input[aria-label=Name]").fill("Gifts & Donations")
  await page.getByRole("button", { name: "Save" }).click()
  await page.locator(".rec .t", { hasText: "Gifts & Donations" }).waitFor()
  await page.getByPlaceholder("Pets").fill("groceries")
  await page.getByRole("button", { name: "Add" }).click()
  await toast(/already exists/)
})

// ---- Demo mode -------------------------------------------------------------------------
await step("demo mode hides every amount, here and on server pages", async () => {
  await open("#/")
  await page.getByRole("switch", { name: /Demo mode/ }).check()
  await page.locator(".demo-banner").waitFor()
  for (const text of await page.locator(".kpi .value, .acct-group .num, .up .amt, .tx td.num").allInnerTexts()) {
    assert.doesNotMatch(text, /\d/, `"${text}" shows a number`)
  }
  await open("#/investments")
  for (const text of await page.locator(".kpi .value, .tx td.num").allInnerTexts()) assert.doesNotMatch(text, /\$\d/)
  await page.goto(`${BASE}/settings/connections`)
  assert.equal(await page.evaluate(() => document.documentElement.classList.contains("demo-mode")), true)
  await open("#/")
  await page.getByRole("switch", { name: /Demo mode/ }).uncheck()
  assert.match(await page.locator(".kpi .value").first().innerText(), /\$\d/)
})

// ---- Phone width -----------------------------------------------------------------------
await step("phone width: no sideways scrolling", async () => {
  await page.setViewportSize({ width: 390, height: 844 })
  for (const [hash] of PAGES) {
    await open(hash)
    await noSideways().catch((e) => {
      throw new Error(`${hash}: ${e.message}`)
    })
  }
  await page.setViewportSize({ width: 1440, height: 1000 })
})

await browser.close()
console.log(`\n${passed} passed, ${failures.length} failed`)
if (failures.length) {
  console.log(`Failed: ${failures.join("; ")}`)
  process.exit(1)
}
