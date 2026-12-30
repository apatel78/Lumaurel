// @vitest-environment jsdom
import { act } from "react"
import { createRoot } from "react-dom/client"
import { afterEach, expect, it, vi } from "vitest"
import { api, type Contributions, type Deposit } from "../api"
import { ContributionsCard, TaxYearSection } from "../components/Contributions"

const dep = (id: string, more: Partial<Deposit> = {}): Deposit => ({ id, date: "2026-07-01", text: "Transfer in", account_id: "r", account: "Roth IRA", cents: 30_000, year: null, years: [2026], chosen: false, why: null, ask: false, ...more })
const page = (more: Partial<Contributions["y"]> = {}, rest: Partial<Contributions> = {}): Contributions => ({
  today: "2026-12-30",
  years: [2026, 2025],
  y: {
    year: 2026, deadline: "2027-04-15", open: true, limit_cents: 750_000, usual_cents: 750_000, catch_up: false, family: false, roth_limit_cents: null, roth_cents: 0, total_cents: 200_000, at_least: false,
    lines: [{ account_id: "r", name: "Roth IRA", institution: "Example", kind: "roth", cents: 200_000, typed: null, since: "2026-10-16", complete: false, deposits: [dep("a", { year: 2026, cents: 200_000 })] }],
    ask: [], not_counted: [], sent: null, ...more,
  },
  before: null, accounts: [{ id: "r", name: "Roth IRA", institution: "Example", kind: "roth" }], birth_year: null, own: { ira_cents: null, roth_cents: null, hsa_cents: null }, ...rest,
})
const run = vi.fn(async (p: Promise<unknown>) => (await p, true))

async function draw(d: Contributions, kind: "ira" | "hsa" = "ira") {
  vi.spyOn(api, "contributions").mockResolvedValue(d)
  const box = document.body.appendChild(document.createElement("div"))
  await act(async () => createRoot(box).render(<ContributionsCard kind={kind} version={1} run={run as never} />))
  const button = (t: string) => [...box.querySelectorAll("button")].find((b) => b.textContent === t || b.getAttribute("aria-label") === t)!
  return { box, press: (t: string) => act(async () => button(t).click()), button }
}
afterEach(() => {
  document.body.innerHTML = ""
  vi.restoreAllMocks()
})

it("says what's in and what's left, and when it isn't sure", async () => {
  expect((await draw(page())).box.textContent).toContain("$5,500 left")
  const unsure = (await draw(page({ at_least: true }))).box.textContent!
  expect(unsure).toContain("At least $2,000 of $7,500")
  expect(unsure).toContain("Up to $5,500 left")
  expect((await draw(page({ total_cents: 780_000 }))).box.textContent).toContain("$300 over")
  const none = (await draw(page({ limit_cents: null, usual_cents: null }))).box.textContent!
  expect(none).toContain("limit isn't out yet")
  expect(none).not.toContain("left")
  expect((await draw(page({}, { before: { year: 2025, left_cents: 100_000, at_least: false, deadline: "2026-04-15" } }))).box.textContent).toContain("$1,000 for 2025")
})

it("asks about a deposit it can't tell", async () => {
  const set = vi.spyOn(api, "setContribution").mockResolvedValue({ ok: true } as never)
  const { press } = await draw(page({ ask: [dep("q", { ask: true })] }))
  await press("Yes")
  await press("No, it moved")
  expect(set.mock.calls).toEqual([["q", 2026], ["q", 0]])
})

it("takes a total for an account, and for one that isn't linked", async () => {
  const save = vi.spyOn(api, "saveContributionTotal").mockResolvedValue({ ok: true } as never)
  const { press, box } = await draw(page({ sent: { ids: ["s"], cents: 90_000, last: "2026-06-05", from: "Brokerage" } }))
  await press("Add the 2026 total for Roth IRA")
  await press("Nothing before Oct 16")
  expect(save).toHaveBeenLastCalledWith({ id: null, account_id: "r", name: "Roth IRA", kind: "roth", year: 2026, amount: "0", as_of: "2026-10-15" })
  const dismiss = vi.spyOn(api, "dismissSent").mockResolvedValue({ ok: true } as never)
  await press("Dismiss")
  expect(dismiss).toHaveBeenCalledWith(["s"])
  await press("Add it")
  const inputs = [...box.querySelectorAll<HTMLInputElement>(".contrib-form input")]
  expect(inputs.map((i) => i.value)).toEqual(["", "900.00", "2026-12-30"])
})

it("shows the tax year in the panel only for money into an IRA or HSA", async () => {
  const get = vi.spyOn(api, "contribution").mockResolvedValue({ deposit: dep("x", { why: "Match" }) })
  const box = document.body.appendChild(document.createElement("div"))
  const root = createRoot(box)
  await act(async () => root.render(<TaxYearSection id="x" version={1} run={run as never} />))
  expect(box.textContent).toContain("Match, so it doesn't use up your limit")
  expect(box.querySelector("select")!.value).toBe("0")
  get.mockResolvedValue({ deposit: null })
  await act(async () => root.render(<TaxYearSection id="y" version={1} run={run as never} />))
  expect(box.textContent).toBe("")
})
