// @vitest-environment jsdom
import { act } from "react"
import { createRoot } from "react-dom/client"
import { afterEach, expect, it, vi } from "vitest"
import { api, type ContributionKind, type Contributions, type Deposit } from "../api"
import { ContributionsCard, TaxYearSection } from "../components/Contributions"

const dep = (id: string, more: Partial<Deposit> = {}): Deposit => ({ own_cents: more.cents ?? 30_000, splits: false, split: false, id, date: "2026-07-01", text: "Transfer in", account_id: "r", account: "Roth IRA", cents: 30_000, year: null, years: [2026], chosen: false, why: null, ask: false, ...more })
const page = (more: Partial<Contributions["y"]> = {}, rest: Partial<Contributions> = {}): Contributions => ({
  today: "2026-12-30",
  years: [2026, 2025],
  y: {
    year: 2026, deadline: "2027-04-15", open: true, limit_cents: 750_000, usual_cents: 750_000, catch_up: false, family: false, roth_limit_cents: null, roth_cents: 0, total_cents: 200_000, employer_cents: 0, at_least: false,
    lines: [{ account_id: "r", name: "Roth IRA", institution: "Example", kind: "roth", cents: 200_000, employer_cents: 0, typed: null, since: "2026-10-16", complete: false, whose: false, own_share: null, deposits: [dep("a", { year: 2026, cents: 200_000 })] }],
    ask: [], not_counted: [], sent: null, ...more,
  },
  before: null, accounts: [{ id: "r", name: "Roth IRA", institution: "Example", kind: "roth" }], birth_year: null, own: { ira_cents: null, roth_cents: null, hsa_cents: null, k401_cents: null }, calc: null, ...rest,
})
const run = vi.fn(async (p: Promise<unknown>) => (await p, true))

async function draw(d: Contributions, kind: ContributionKind = "ira") {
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

const plan401 = (today: string, so_far = { cents: 0, sure: true }, line = {}) =>
  page(
    { limit_cents: 2_450_000, usual_cents: 2_450_000, total_cents: so_far.cents, lines: [{ ...page().y.lines[0], name: "ACME 401(k)", kind: "k401", complete: true, ...line }] },
    { today, calc: { plan: null, so_far, years: [2026, 2027].map((year) => ({ year, limit_cents: year === 2026 ? 2_450_000 : 2_550_000, pay_cap_cents: 36_000_000, catch_up_cents: 0, roth_over_cents: 15_000_000, guess: false })) } },
  )
async function fill(box: HTMLElement, label: string, value: string) {
  const field = [...box.querySelectorAll("label")].find((l) => l.textContent!.startsWith(label))!.querySelector<HTMLInputElement | HTMLSelectElement>("input, select")!
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value)
    field.dispatchEvent(new Event(field.tagName === "SELECT" ? "change" : "input", { bubbles: true }))
  })
}
async function type(box: HTMLElement, label: string, value: string) {
  const field = box.querySelector<HTMLInputElement>(`[aria-label="${label}"]`)!
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value)
    field.dispatchEvent(new Event("input", { bubbles: true }))
  })
}
async function match(box: HTMLElement, add: string, of: string) {
  await type(box, "Percent they add", add)
  await type(box, "Percent of your pay", of)
}

it("works out what to put into a 401(k) to reach the limit", async () => {
  const save = vi.spyOn(api, "saveContributionPlan").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-12-31"), "k401")
  await press("Calculator")
  // In December it plans the next year.
  expect(box.textContent).toContain("$2,125a month")
  expect(box.textContent).toContain("Maxes out 2027")
  await fill(box, "Yearly pay", "120,000")
  await match(box, "100", "4")
  const hero = () => box.querySelector(".k401-hero")!.textContent
  expect(hero()).toContain("22%of each paycheck")
  expect(hero()).toContain("$2,200 a month, or $1,015 a paycheck")
  expect(box.textContent).not.toContain("match lost")
  await press("Front-loaded")
  expect(hero()).toContain("50%of each paycheck until June")
  expect(box.textContent).toContain("$2,654 match lost")
  const tick = (t: string) => act(async () => [...box.querySelectorAll("label")].find((l) => l.textContent!.includes(t))!.querySelector("input")!.click())
  await tick("true-up")
  expect(box.textContent).toContain("$2,654 paid after 2027")
  await tick("true-up")
  await tick("keep the full match")
  expect(hero()).toContain("50%of your next 9 paychecks, then ")
  expect(box.textContent).not.toContain("match lost")
  // What's in already lowers the percent.
  await press("Even")
  await fill(box, "Contributed so far", "9000")
  expect(hero()).toContain("14%of each paycheck")
  await fill(box, "Contributed so far", "26000")
  expect(hero()).toContain("$500over the limit")
  expect(hero()).toContain("50 or older?")
  await press("Tracker")
  expect(save).toHaveBeenLastCalledWith({ pay_cents: 12_000_000, paid: "biweekly", tiers: [[100, 4]], auto: null, true_up: false, front: null, mine: null, next_payday: null })
  // Swapping back keeps what was typed.
  await press("Calculator")
  expect(box.querySelector<HTMLInputElement>(".k401-in input")!.value).toBe("$120,000")
})

it("adds what an employer puts in whatever you do, on top of the match", async () => {
  const save = vi.spyOn(api, "saveContributionPlan").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-12-31"), "k401")
  await press("Calculator")
  const sums = () => [...box.querySelectorAll(".k401-sums > div")].map((d) => d.textContent)
  await fill(box, "Yearly pay", "100,000")
  await match(box, "100", "6")
  expect(sums().join()).not.toContain("Automatic")
  await type(box, "Percent of your pay they add whatever you put in", "4")
  await press("My percent")
  // Past 6% nothing more is matched; under it, some is lost. The 4% comes either way.
  await type(box, "Percent of pay to try", "10")
  expect(sums().slice(1)).toEqual(["You put in$10,000", "Employer match$6,000", "Automatic from your employer$4,000", "Together$20,000"])
  expect(box.textContent).not.toContain("match lost")
  await type(box, "Percent of pay to try", "3")
  expect(sums().slice(1)).toEqual(["You put in$3,000", "Employer match$3,000", "Automatic from your employer$4,000", "Together$10,000"])
  expect(box.textContent).toContain("$3,000 match lost")
  // It isn't your money, so it doesn't use the limit, and it keeps coming after it.
  await fill(box, "Contributed so far", "25500")
  expect(box.querySelector(".k401-hero")!.textContent).toContain("Your employer still adds $4,000")
  await type(box, "Percent of your pay they add whatever you put in", "400")
  expect(box.textContent).toContain("more than all of your pay")
  await press("Tracker")
  expect(save.mock.lastCall![0].auto).toBeNull()
})

it("reads 85k, and says so when it can't read an amount or a match", async () => {
  vi.spyOn(api, "saveContributionPlan").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-07-01", { cents: 905_029, sure: false }), "k401")
  await press("Calculator")
  expect(box.textContent).toContain("Check this against your pay stub")
  await fill(box, "Yearly pay", "120k")
  expect(box.textContent).toContain("of each paycheck")
  expect(box.textContent).toContain("Changed jobs? Stop at $15,450 in the new plan")
  await fill(box, "Yearly pay", "lots")
  expect(box.textContent).toContain("Type an amount, like 85,000")
  await fill(box, "Yearly pay", "110,000")
  await match(box, "50", "6")
  // Little left to put in: under the match, but the limit takes the rest, not the plan.
  await fill(box, "Contributed so far", "22,000")
  expect(box.textContent).not.toContain("match lost")
  await press("Tracker")
  await press("Calculator")
  expect([...box.querySelectorAll<HTMLInputElement>(".k401-in input")].at(-1)!.value).toBe("22,000")
  await match(box, "50", "600")
  expect(box.textContent).toContain("more than all of your pay")
  expect(box.textContent).not.toContain("match lost")
})

it("tries a percent of your own, and starts from the match when the limit is far off", async () => {
  vi.spyOn(api, "saveContributionPlan").mockResolvedValue({ ok: true } as never)
  const born = vi.spyOn(api, "saveContributionSettings").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-12-31"), "k401")
  await press("Calculator")
  const hero = () => box.querySelector(".k401-hero")!.textContent
  await fill(box, "Yearly pay", "30k")
  await match(box, "100", "4")
  expect(hero()).toBe("4%of each paycheck$1,200 in 2027 with the full match. 85% reaches $25,500")
  await press("Even")
  expect(hero()).toContain("85%of each paycheck")
  await fill(box, "Yearly pay", "95,000")
  await press("My percent")
  await fill(box, "at", "10")
  expect(hero()).toBe("10%of each paycheck$9,500 in 2027 with the full match. 27% reaches $25,500")
  await fill(box, "at", "2")
  expect(box.textContent).toContain("$1,900 match lost")
  // A true-up doesn't add to what you didn't put in.
  expect(box.textContent).not.toContain("true-up")
  const field = [...box.querySelectorAll("label")].find((l) => l.textContent!.startsWith("Year you were born"))!.querySelector("input")!
  await fill(box, "Year you were born", "1970")
  await act(async () => {
    field.focus()
    field.blur()
  })
  expect(born).toHaveBeenCalledWith(expect.objectContaining({ kind: "k401", birth_year: "1970" }))
})

it("starts this year's plan from what's in, and says when pay can't reach it", async () => {
  vi.spyOn(api, "saveContributionPlan").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-07-01", { cents: 900_000, sure: false }), "k401")
  await press("Calculator")
  expect(box.textContent).toContain("Check this against your pay stub")
  expect(box.textContent).toContain("$9,000 in")
  await fill(box, "Yearly pay", "20,000")
  expect(box.textContent).toContain("Your pay can't reach $24,500")
  await match(box, "50", "6")
  expect(box.textContent).toContain("6%of each paycheck")
})

it("asks whose money is in a 401(k)'s deposits, and never says over until it knows", async () => {
  const share = vi.spyOn(api, "saveOwnShare").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-12-31", { cents: 2_600_000, sure: false }, { whose: true }), "k401")
  expect(box.textContent).toContain("Up to $26,000")
  expect(box.textContent).not.toContain("over")
  await press("Some is my employer's")
  await fill(box, "You put in", "6")
  await fill(box, "Your employer puts in", "4")
  expect(box.textContent).toContain("$1,200 yours and $800 your employer's")
  await press("Split every deposit")
  expect(share).toHaveBeenCalledWith("r", 6_000, null)
})

it("takes your employer's part of a 401(k) that isn't linked", async () => {
  const save = vi.spyOn(api, "saveContributionTotal").mockResolvedValue({ ok: true } as never)
  const { box, press } = await draw(plan401("2026-12-31"), "k401")
  await press("Add a 401(k) that isn't linked")
  await fill(box, "Account", "Old 401(k)")
  await fill(box, "Your part for 2026", "9,000")
  await fill(box, "Your employer put in", "2,000")
  await press("Save")
  expect(save).toHaveBeenCalledWith({ id: null, account_id: null, name: "Old 401(k)", kind: "k401", year: 2026, amount: "9,000", employer: "2,000", as_of: "2026-12-31" })
})

it("splits one 401(k) deposit with your employer", async () => {
  const split = vi.spyOn(api, "splitContribution").mockResolvedValue({ ok: true } as never)
  const one = dep("a", { year: 2026, cents: 20_000, splits: true })
  const { box, press } = await draw(plan401("2026-12-31", undefined, { own_share: { from: null, share: 10_000 }, deposits: [one] }), "k401")
  await press("1 deposit")
  await press("Split $200 on Jul 1")
  await fill(box, "Your employer's", "80")
  expect([...box.querySelectorAll<HTMLInputElement>(".contrib-deposits input")].map((i) => i.value)).toEqual(["120.00", "80"])
  await fill(box, "Yours", "250")
  expect(box.textContent).toContain("Both parts have to add up to $200")
  await fill(box, "Yours", "150")
  await press("Save")
  expect(split).toHaveBeenCalledWith("a", "150")
  // Changing the account's split starts today, so older deposits keep theirs.
  const share = vi.spyOn(api, "saveOwnShare").mockResolvedValue({ ok: true } as never)
  await press("Change the split for ACME 401(k)")
  await fill(box, "You put in", "3")
  await fill(box, "Your employer puts in", "1")
  await act(async () => box.querySelector<HTMLFormElement>("form[aria-label^='Split every']")!.requestSubmit())
  expect(share).toHaveBeenCalledWith("r", 7_500, "2026-12-31")
})

it("keeps your employer's money apart from the limit", async () => {
  const d = plan401("2026-12-31", { cents: 60_000, sure: true }, { employer_cents: 30_000 })
  d.y.employer_cents = 30_000
  const { box } = await draw(d, "k401")
  expect(box.querySelector(".contrib-sides")!.textContent).toBe("You$600 of $24,500$23,900 leftYour employer$300Together$900")
  expect(parseFloat(box.querySelectorAll<HTMLElement>(".spend-bar > div")[1].style.width)).toBeCloseTo((600 / 24_500) * 100, 3)
  expect(box.textContent).toContain("+ $300 employer")
})
