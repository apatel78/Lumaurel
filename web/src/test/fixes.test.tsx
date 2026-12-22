// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { api, type Category, type Overview, type Series, type Txn } from "../api"
import { AreaChart } from "../components/Charts"
import { Chips } from "../components/Bits"
import { costGain } from "../components/Cards"
import { Sidebar } from "../components/Sidebar"
import { keepFocus } from "../focus"
import { Holdings } from "../pages/Investments"
import { useLoad } from "../components/load"
import { Transactions } from "../components/Transactions"
import { TxnPanel } from "../components/TxnPanel"
import { mayStartDemo } from "../demo"
import { changed, pct } from "../format"
import { AccountsPage } from "../pages/Accounts"
import { RecurringPage } from "../pages/Recurring"
import { usualMonth } from "../pages/Spending"
import { TripPage } from "../pages/Trips"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
let el: HTMLDivElement
let root: Root
const render = (node: React.ReactNode) => act(async () => root.render(node))
const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent!.trim() === text)!
const click = (text: string) => act(async () => button(text).click())
const type = (box: HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement, value: string) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(box), "value")!.set!.call(box, value)
    box.dispatchEvent(new Event(box instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }))
  })

/** Answers each path with what's given, and remembers what was sent. */
let sent: { url: string; body: string }[] = []
const serve = (pages: Record<string, unknown>) =>
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      if (init?.method === "POST") sent.push({ url, body: String(init.body) })
      const body = init?.method === "POST" ? { ok: true, message: "Saved" } : (pages[url.split("?")[0]] ?? {})
      return new Response(JSON.stringify(body), { status: 200 })
    }),
  )
const run = async (p: Promise<{ message: string }>) => {
  await p
  return true
}
const o = { categories: [], accounts: [], today: "2026-12-22" } as unknown as Overview
const page = { o, version: 0, run, query: "", onChanged: () => {} }

beforeEach(() => {
  sent = []
  el = document.createElement("div")
  document.body.append(el)
  root = createRoot(el)
  HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute("open", "")
  }
  HTMLDialogElement.prototype.close = function () {
    this.removeAttribute("open")
  }
})
afterEach(async () => {
  act(() => root.unmount())
  // A closing panel steps back in the history a moment later.
  await new Promise((done) => setTimeout(done, 20))
  document.body.innerHTML = ""
  history.replaceState(null, "", "#")
  vi.unstubAllGlobals()
})

const txn = (over: Partial<Txn>): Txn => ({
  id: "t", date: "2026-12-01", title: "Corner Cafe", description: "CORNER CAFE", text: "Corner Cafe", account: "Card", amount_cents: -500, pending: false, kind: "expense",
  category_id: null, needs_review: false, split_count: 0, merchant: "Corner Cafe", display_name: null, alias: null, trip_id: null, trip_name: null, category_locked: false, note: null, ...over,
})

describe("loading a page", () => {
  const answers: Record<string, { yes: (v: string) => void; no: (e: Error) => void }> = {}
  function Page({ month }: { month: string }) {
    const { d, trouble, waiting } = useLoad(() => new Promise<string>((yes, no) => (answers[month] = { yes, no })), [month])
    return d ? <div>{trouble}<p>{d}</p></div> : <>{waiting}</>
  }
  it("ignores a slow answer for a month you've left", async () => {
    await render(<Page month="Nov" />)
    await render(<Page month="Oct" />)
    await act(async () => answers.Oct.yes("October"))
    await act(async () => answers.Nov.yes("November"))
    expect(el.querySelector("p")!.textContent).toBe("October")
  })
  it("keeps what's there after a failure, and recovers", async () => {
    await render(<Page month="Dec" />)
    await act(async () => answers.Dec.no(new Error("You're offline")))
    expect(el.textContent).toContain("You're offline")
    await click("Try again")
    await act(async () => answers.Dec.yes("December"))
    expect(el.textContent).toBe("December")
    await render(<Page month="Nov" />)
    await act(async () => answers.Nov.no(new Error("Nope")))
    expect(el.textContent).toContain("December")
    expect(el.textContent).toContain("Nope")
    await render(<Page month="Oct" />)
    await act(async () => answers.Oct.yes("October"))
    expect(el.textContent).toBe("October")
  })
})

describe("charts", () => {
  it("place points by date, not by how many there are", async () => {
    const points: Series = [["2026-01-01", 100], ["2026-01-11", 200], ["2026-04-11", 300]]
    await render(<AreaChart points={points} label="Test" />)
    // Any path with three points: the middle one is a tenth of the way along.
    const xs = [...el.querySelectorAll("path")].map((p) => [...p.getAttribute("d")!.matchAll(/[ML]([\d.]+)/g)].map((m) => Number(m[1]))).find((x) => x.length >= 3)!
    expect((xs[1] - xs[0]) / (xs[2] - xs[0])).toBeCloseTo(0.1, 1)
  })
  it("give a change that rounds to nothing no sign", () => {
    expect([pct(-0.0001), pct(0), pct(-0.012), pct(0.5)]).toEqual(["0.0%", "0.0%", "−1.2%", "+50.0%"])
  })
})

describe("notes", () => {
  it("are saved when the panel closes", async () => {
    serve({})
    await render(<TxnPanel t={txn({})} categories={[]} trips={[]} onClose={() => {}} run={run} />)
    await type(document.querySelector<HTMLInputElement>("dialog [placeholder*='ote'], dialog textarea, dialog [aria-label*='ote']")!, "Split with a friend")
    await render(null)
    expect(sent).toEqual([{ url: "/transactions/t/note", body: "note=Split+with+a+friend" }])
  })
  it("aren't sent when nothing changed", async () => {
    serve({})
    await render(<TxnPanel t={txn({ note: "Old" })} categories={[]} trips={[]} onClose={() => {}} run={run} />)
    await render(null)
    expect(sent).toEqual([])
  })
})

describe("the transactions address", () => {
  const list = { "/api/v1/transactions": { rows: [txn({})], more: false, count: 1, inflow_cents: 2000, outflow_cents: -500 }, "/api/v1/trips": { trips: [] } }
  const asked = () => String(vi.mocked(fetch).mock.calls.filter(([u]) => String(u).startsWith("/api/v1/transactions")).pop()![0])
  const show = () => render(<Transactions full accounts={[]} categories={[]} uncategorized={0} query="" version={0} onChanged={() => {}} />)
  it("opens filtered, with totals", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions?account=abc&from=2026-11-01&to=2026-11-30&min=100&max=500")
    await show()
    for (const p of ["account=abc", "from=2026-11-01", "to=2026-11-30", "min=100", "max=500"]) expect(asked()).toContain(p)
    expect(el.querySelector(".tx-sums")!.textContent).toBe("In $20Out $5Net +$15")
    expect(location.hash).toBe("#/transactions?account=abc&from=2026-11-01&to=2026-11-30&min=100&max=500")
  })
  it("follows the filters you pick", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions")
    await show()
    expect(el.querySelector(".tx-sums")).toBeNull()
    await type(document.querySelector<HTMLSelectElement>("[aria-label=Amount]")!, "up")
    await type(document.querySelector<HTMLSelectElement>("[aria-label=Dates]")!, "last")
    await click("Pending")
    expect(location.hash).toBe("#/transactions?show=pending&when=last&min=500")
    expect(asked()).toContain("status=pending")
  })
})

describe("saving only what changed", () => {
  it("finds the changed fields", () => expect(changed({ a: 1, b: "" }, { a: 1, b: "x" })).toEqual({ b: "" }))
  it("pauses without sending the rest", async () => {
    const item = { id: 7, name: "Gym", amount_cents: -3000, monthly_cents: -3000, cadence: "monthly", next_date: "2027-01-05", category_id: null, active: true }
    serve({ "/api/v1/recurring": { items: [item], suggestions: [], summary: { year_in_cents: 0, year_out_cents: 36000 }, cadences: [], loans: [], hysa: [] } })
    await render(<RecurringPage {...page} />)
    await click("Pause")
    expect(sent).toEqual([{ url: "/api/v1/recurring/7", body: "active=0" }])
  })
  it("sends a trip's cleared budget and nothing else", async () => {
    const trip = { id: 3, name: "Lake", start_date: "2026-07-01", end_date: "2026-07-01", note: null, budget_cents: 50000, currency: null, fx_rate: null, total_cents: 1000 }
    serve({ "/api/v1/trips/3": { trip, rows: [], candidates: [], bookings: [], by_category: [{ category_id: null, spent_cents: 1000 }] } })
    await render(<TripPage id={3} {...page} />)
    expect(el.textContent).toContain("1 day")
    expect(el.textContent).not.toContain("1 days")
    await click("Edit")
    await type(document.querySelector<HTMLInputElement>("[placeholder=Optional]")!, "")
    await click("Save")
    expect(sent).toEqual([{ url: "/api/v1/trips/3", body: "budget=" }])
  })
  it("reorders accounts by sending only their order", async () => {
    const acct = (id: string) => ({ id, name: `Account ${id}`, source_name: id, group: "cash", account_type: "checking", type_label: "Checking", balance_cents: 100, stale: false, hidden: false, source: "Manual" })
    serve({ "/api/v1/accounts": { groups: [{ key: "cash", label: "Cash", total_cents: 200, accounts: [acct("a"), acct("b")] }], hidden: [], closed: [], duplicates: [], types: [], last_sync_label: "today", today: "2026-12-22" } })
    await render(<AccountsPage {...page} />)
    const grip = document.querySelector<HTMLElement>("[aria-label*='Account a'][class*=grip], .grip")!
    await act(async () => grip.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })))
    await act(async () => grip.dispatchEvent(new FocusEvent("focusout", { bubbles: true })))
    expect(JSON.parse(sent[0].body)).toEqual({ accounts: [{ id: "b" }, { id: "a" }] })
  })
})

describe("keyboard", () => {
  const press = (key: string) => act(async () => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })))
  it("moves between chips with the arrow keys, as one Tab stop", async () => {
    const onChange = vi.fn()
    await render(<Chips label="Kind" value="b" options={[{ key: "a", label: "A" }, { key: "b", label: "B" }, { key: "c", label: "C" }]} onChange={onChange} />)
    expect([...el.querySelectorAll("button")].map((b) => b.tabIndex)).toEqual([-1, 0, -1])
    button("B").focus()
    await press("ArrowRight")
    await press("ArrowRight")
    expect(onChange.mock.calls).toEqual([["c"], ["a"]])
    expect(document.activeElement!.textContent).toBe("A")
  })
  it("goes through the More menu in the order it's drawn, and Escape returns to More", async () => {
    await render(<Sidebar page="" accounts={[]} uncategorized={0} lastSync="today" syncing={false} onSync={() => {}} demo={false} onToggleDemo={() => {}} />)
    await act(async () => el.querySelector<HTMLElement>(".more-btn")!.click())
    expect(document.activeElement!.textContent).toBe("Trips")
    for (const next of ["Income", "Recurring", "Investments", "Settings"]) {
      await press("Tab")
      expect(document.activeElement!.textContent).toBe(next)
    }
    await press("Tab")
    expect(document.activeElement!.getAttribute("role")).toBe("switch")
    await press("Tab")
    expect(document.activeElement!.textContent).toBe("Overview")
    await press("Escape")
    expect(document.activeElement!.className).toContain("more-btn")
  })
  it("keeps your place when the row you were on is deleted", async () => {
    // jsdom draws nothing, so everything counts as visible.
    HTMLElement.prototype.getClientRects = () => [{}] as unknown as DOMRectList
    const stop = keepFocus()
    const list = (names: string[]) => <section><ul>{names.map((n) => <li key={n}><button>{n}</button></li>)}</ul></section>
    await render(list(["One", "Two", "Three"]))
    button("Two").focus()
    await render(list(["One", "Three"]))
    await act(() => new Promise((done) => setTimeout(done, 120)))
    expect(document.activeElement!.textContent).toBe("Three")
    stop()
  })
})

describe("holdings", () => {
  const h = (id: number, more: object) => ({ id, symbol: `S${id}`, name: `N${id}`, type: "stock", quantity: "2", price_cents: 100, value_cents: 200, cost_basis_cents: 100, gain_cents: 100, period_change_cents: null, accounts: ["A"], as_of: "2026-12-21", ...more })
  const cash = h(2, { type: "cash", quantity: "500", value_cents: 50000, cost_basis_cents: 50000, gain_cents: 0 })
  it("don't count cash as money you invested", () => {
    expect(costGain({ investments: { holdings: [h(1, {}), cash] } } as unknown as Overview)).toEqual({ gain: 100, cost: 100, rate: 1 })
  })
  it("sort cash last by shares, where it shows a dash", async () => {
    await render(<Holdings d={{ holdings: [h(1, { quantity: "900" }), cash, h(3, { quantity: "5" })] }} period={false} scope="account" />)
    await act(async () => [...el.querySelectorAll<HTMLElement>(".sort-btn")].find((b) => b.textContent!.includes("Shares"))!.click())
    expect([...el.querySelectorAll(".ticker")].map((t) => t.textContent)).toEqual(["S1", "S3", "S2"])
  })
})

describe("spending average", () => {
  it("leaves out the month under way and any before your history starts", () => {
    const trend: Series = [["2026-08-01", 0], ["2026-09-01", 100], ["2026-10-01", 0], ["2026-11-01", 200], ["2026-12-01", 900]]
    // It was 50 a month before November, and 100 with it.
    expect(usualMonth(trend, "2026-12-22")).toEqual({ cents: 100, months: 3, rate: 1 })
    // History that starts partway through a month: that month isn't a usual one.
    expect(usualMonth([["2026-10-01", 5], ["2026-11-01", 100], ["2026-12-01", 900]], "2026-12-22", "2026-10-29")?.cents).toBe(100)
    expect(usualMonth([["2026-12-01", 900]], "2026-12-22")).toEqual({ cents: 0, months: 0, rate: null })
  })
})

describe("a transaction's categories", () => {
  const cat = (id: number, name: string, kind = "expense") => ({ id, key: null, name, kind, color: "#888888", icon: null, archived: false }) as unknown as Category
  const cats = [cat(1, "Dining"), cat(2, "Travel"), cat(3, "Pay", "income")]
  const show = (over: Partial<Txn>) => render(<TxnPanel t={txn({ category_id: 1, ...over })} categories={cats} trips={[]} onClose={() => {}} run={async (p) => (await p, true)} />)
  const always = () => document.querySelector<HTMLInputElement>("input[role=switch]")!
  it("can be more than one, of the same kind", async () => {
    const set = vi.spyOn(api, "setAlso").mockResolvedValue({ message: "" })
    await show({})
    const add = document.querySelector<HTMLSelectElement>("[aria-label='Add another category']")!
    expect([...add.options].map((x) => x.textContent!.trim())).toEqual(["+ Add another category", "Travel"])
    await show({ also_category_ids: [2] })
    expect(document.querySelector("dialog")!.textContent).toContain("The money counts in Dining")
    await act(async () => document.querySelector<HTMLButtonElement>("[aria-label='Remove Travel']")!.click())
    expect(set).toHaveBeenCalledWith("t", [])
  })
  it("says whether the merchant has a rule, and turning it off removes that", async () => {
    const remove = vi.spyOn(api, "deleteRule").mockResolvedValue({ message: "" })
    await show({})
    expect(always().checked).toBe(false)
    await show({ merchant_rule: 7 })
    expect(always().checked).toBe(true)
    await act(async () => always().click())
    expect(remove).toHaveBeenCalledWith(7)
  })
})

describe("turning on demo mode", () => {
  it("doesn't start when the server can't be asked to lock it", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => { throw new TypeError("offline") }))
    const said: string[] = []
    expect(await mayStartDemo((m) => said.push(m))).toBe(false)
    expect(said[0]).toContain("real numbers are still showing")
    serve({})
    expect(await mayStartDemo(() => {})).toBe(true)
  })
})

describe("a chart over several years", () => {
  it("says which year a month is in", async () => {
    await render(<AreaChart label="x" points={[["2024-01-15", 1], ["2025-06-01", 2], ["2026-12-01", 3]]} />)
    const text = el.querySelector("svg")!.textContent!
    for (const y of ["’24", "’25", "’26"]) expect(text).toContain(y)
  })
})
