// @vitest-environment jsdom
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { api, type Account, type Category, type Overview, type Series, type Txn } from "../api"
import { AreaChart } from "../components/Charts"
import { Chips } from "../components/Bits"
import { costGain } from "../components/Cards"
import { ReviewByMerchant } from "../components/ReviewByMerchant"
import { Sidebar } from "../components/Sidebar"
import { keepFocus } from "../focus"
import { Holdings } from "../pages/Investments"
import { useLoad } from "../components/load"
import { AddTransaction } from "../components/AddTransaction"
import { ErrorScreen } from "../components/ErrorScreen"
import { Toast } from "../components/Toast"
import { Transactions } from "../components/Transactions"
import { TxnPanel } from "../components/TxnPanel"
import { mayStartDemo } from "../demo"
import { changed, pct } from "../format"
import { AccountsPage } from "../pages/Accounts"
import { RecurringPage } from "../pages/Recurring"
import { RulesPage } from "../pages/Rules"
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
  // jsdom has no popovers: showing one just stops hiding it.
  HTMLElement.prototype.showPopover = function () {
    this.removeAttribute("popover")
  }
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
    for (const p of ["account=abc", "from=2026-11-01", "to=2026-11-30", "amounts=100-500"]) expect(asked()).toContain(p)
    expect(el.querySelector(".kpis")!.textContent).toBe("In$20Out$5Net+$15Includes transfers")
    expect(el.querySelector(".tx-sums")!.textContent).toBe("Clear filters")
    expect(location.hash).toBe("#/transactions?account=abc&from=2026-11-01&to=2026-11-30&min=100&max=500")
  })
  const tickIn = (name: string) => act(async () => [...el.querySelectorAll<HTMLLabelElement>(".filter-pop label")].find((l) => l.textContent === name)!.querySelector("input")!.click())
  const param = (k: string) => new URLSearchParams(asked().split("?")[1]).get(k)
  it("takes several amounts, and your own", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions?amount=25")
    await show()
    const button = () => el.querySelector("[aria-label^=Amounts]")!.textContent
    expect([button(), param("amounts")]).toEqual(["Under $25", "-24.99"])
    await click("Under $25")
    await tickIn("$500 and up")
    expect([button(), param("amounts"), location.hash]).toEqual(["2 amounts", "-24.99,500-", "#/transactions?amount=25.up"])
    await tickIn("Custom")
    const low = el.querySelector<HTMLInputElement>("[aria-label='Lowest amount']")!
    await type(low, "abc")
    expect([low.getAttribute("aria-invalid"), param("amounts")]).toEqual(["true", "-24.99,500-"])
    await type(low, "$1,250")
    expect([low.getAttribute("aria-invalid"), param("amounts")]).toEqual(["false", "-24.99,500-,1250-"])
    await click("Show all")
    expect([button(), param("amounts"), location.hash]).toEqual(["Any amount", null, "#/transactions"])
  })
  it("takes several accounts", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions")
    const accounts = [["a1", "Checking", "cash", "Cash"], ["b2", "Card", "credit", "Credit cards"], ["c3", "Broker", "investments", "Investments"]].map(([id, name, group, group_label]) => ({ id, name, group, group_label })) as Account[]
    await render(<Transactions full accounts={accounts} categories={[]} uncategorized={0} query="" version={0} onChanged={() => {}} />)
    const button = () => el.querySelector("[aria-label^=Accounts]")!.textContent
    await click("All accounts")
    await tickIn("Checking")
    expect([button(), param("account"), param("trades")]).toEqual(["Checking", "a1", "hide"])
    // An investment account among them brings its trades.
    await tickIn("Broker")
    expect([button(), param("account"), param("trades"), location.hash]).toEqual(["2 accounts", "a1,c3", null, "#/transactions?account=a1.c3"])
  })
  it("follows the filters you pick", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions")
    await show()
    expect(el.querySelector(".kpis")!.textContent).toBe("In$20Out$5Net+$15Includes transfers")
    expect(el.querySelector(".tx-sums")).toBeNull()
    await click("Any amount")
    await tickIn("$100 to $500")
    await tickIn("$500 and up")
    // Neighbors read as one range.
    expect(el.querySelector("[aria-label^=Amounts]")!.textContent).toBe("$100 and up")
    await tickIn("$100 to $500")
    await click("Any date")
    await tickIn("Last month")
    await click("Pending")
    expect(location.hash).toBe("#/transactions?show=pending&when=last&amount=up")
    expect(asked()).toContain("status=pending")
  })
  it("shows every category you tick", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions?category=3")
    const cats = [["Dining", 3, "expense"], ["Travel", 4, "expense"], ["Paycheck", 9, "income"]].map(([name, id, kind]) => ({ id, name, kind, key: name, color: "#fff", icon: "", archived: false })) as Category[]
    await render(<Transactions full accounts={[]} categories={cats} uncategorized={0} query="" version={0} onChanged={() => {}} />)
    const button = () => el.querySelector<HTMLButtonElement>("[aria-label^=Categories]")!
    const sent = () => new URLSearchParams(asked().split("?")[1]).get("category")
    expect([button().textContent, sent()]).toEqual(["Dining", "3"])
    await click("Dining")
    const tick = (name: string) => act(async () => [...el.querySelectorAll<HTMLLabelElement>(".filter-pop label")].find((l) => l.textContent === name)!.querySelector("input")!.click())
    await tick("Travel")
    // Focus landing on the page around the menu (a click on a label's text) leaves it open.
    await act(async () => void el.dispatchEvent(new FocusEvent("focusin", { bubbles: true })))
    await tick("Uncategorized")
    expect([button().textContent, sent(), location.hash]).toEqual(["3 categories", "3,4,none", "#/transactions?category=3.4.none"])
    await tick("Dining")
    await tick("Travel")
    // Uncategorized alone is still the list, not To review.
    expect([button().textContent, sent(), location.hash]).toEqual(["Uncategorized", "none", "#/transactions?category=none&show=all"])
    await click("Show all")
    expect([button().textContent, sent(), location.hash]).toEqual(["All categories", null, "#/transactions"])
  })
  it("clears every filter, and the search, at once", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions?category=3&when=last&amount=up&hide=transfer&account=abc&counts=spending")
    const cleared = vi.fn()
    await render(<Transactions full accounts={[]} categories={[]} uncategorized={0} query="cafe" onClearSearch={cleared} version={0} onChanged={() => {}} />)
    await click("Clear filters")
    expect(cleared).toHaveBeenCalled()
    expect(location.hash).toBe("#/transactions?q=cafe")
    for (const k of ["category", "from", "amounts", "hide", "account", "counts"]) expect(param(k)).toBeNull()
  })
  it("exports what the filters find, and only when they find something", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions?category=3&from=2026-05-01&to=2026-05-31")
    await show()
    const link = () => [...el.querySelectorAll("a")].find((a) => a.textContent === "Export")
    const url = new URL(link()!.href, "http://localhost")
    expect(url.pathname).toBe("/settings/export/transactions")
    for (const k of ["category", "from", "to"]) expect(url.searchParams.get(k)).toBe(param(k))
    expect(url.searchParams.get("from")).toBe("2026-05-01")
    await render(null)
    serve({ ...list, "/api/v1/transactions": { rows: [], count: 0, inflow_cents: 0, outflow_cents: 0 } })
    await show()
    expect(link()).toBeUndefined()
  })
  it("keeps how you review in the address", async () => {
    serve({ ...list, "/api/v1/review": { groups: [] } })
    history.replaceState(null, "", "#/transactions?category=none")
    await show()
    await click("One by one")
    expect(location.hash).toBe("#/transactions?category=none&review=one")
    await render(null)
    await show()
    expect(button("One by one").getAttribute("aria-pressed")).toBe("true")
  })
  it("says how many are picked where the count was, and offers Undo after", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions")
    const changed = vi.fn()
    const cats = [{ id: 3, name: "Dining", kind: "expense", key: "dining", color: "#fff", icon: "", archived: false }] as unknown as Category[]
    await render(<Transactions full accounts={[]} categories={cats} uncategorized={0} query="" version={0} onChanged={changed} />)
    await act(async () => el.querySelector<HTMLInputElement>("[aria-label='Select Corner Cafe']")!.click())
    expect(el.querySelector("h2")!.textContent).toBe("1 selected")
    await act(async () => el.querySelector<HTMLButtonElement>("[aria-label^='Set category for selected']")!.click())
    await act(async () => document.querySelector<HTMLElement>("[role=option]")!.click())
    const undo = changed.mock.calls[0][2]
    await act(async () => void (await undo()))
    expect(sent.map((s) => s.url)).toEqual(["/transactions/bulk_category", "/transactions/bulk_undo"])
  })
  it("keeps the panel open when its row leaves the list, until you close it", async () => {
    const pages: Record<string, unknown> = { ...list }
    serve(pages)
    const one = (await (await fetch("/api/v1/transactions")).json()) as object
    vi.stubGlobal("fetch", vi.fn(async (url: string) => new Response(JSON.stringify(url.includes("trips") ? { trips: [] } : url.includes("id=t") ? { ...one, rows: [txn({ note: "Filed" })] } : gone ? { ...one, rows: [], count: 0 } : one))))
    let gone = false
    history.replaceState(null, "", "#/transactions")
    const view = (version: number) => render(<Transactions full accounts={[]} categories={[]} uncategorized={0} query="" version={version} onChanged={() => {}} />)
    await view(0)
    await click("Corner Cafe")
    gone = true
    await view(1)
    expect(el.querySelector(".tx tbody")!.children.length).toBe(0)
    expect(el.querySelector<HTMLTextAreaElement>("dialog textarea")!.value).toBe("Filed")
    await act(async () => el.querySelector<HTMLButtonElement>("dialog [aria-label=Close]")!.click())
    expect(el.querySelector("dialog")).toBeNull()
  })
  it("leaves out the types you untick", async () => {
    serve(list)
    history.replaceState(null, "", "#/transactions?hide=transfer")
    await show()
    expect(new URLSearchParams(asked().split("?")[1]).get("hide")).toBe("transfer")
    const button = () => el.querySelector<HTMLButtonElement>("[aria-label^=Types]")!
    expect(button().textContent).toBe("Transfers hidden")
    await click("Transfers hidden")
    const boxes = [...el.querySelectorAll<HTMLLabelElement>(".filter-pop label")]
    // Trades have their own tab, so they're only offered where they'd be listed.
    expect(boxes.map((b) => b.textContent)).toEqual(["Spending", "Income", "Transfers", "Refunds", "Interest", "Fees"])
    await act(async () => boxes[3].querySelector("input")!.click())
    expect(button().textContent).toBe("2 types hidden")
    expect(location.hash).toBe("#/transactions?hide=transfer.refund")
    expect(new URLSearchParams(asked().split("?")[1]).get("hide")).toBe("transfer,refund")
    for (const i of [0, 1, 4]) await act(async () => boxes[i].querySelector("input")!.click())
    expect(button().textContent).toBe("Only fees")
    await click("Show all")
    expect(button().textContent).toBe("All types")
    expect(location.hash).toBe("#/transactions")
    expect(asked()).not.toContain("hide=transfer")
  })
})

describe("fixes from the test plan", () => {
  it("undoes the change its message was about", async () => {
    vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
      sent.push({ url, body: String(init?.body ?? "") } as (typeof sent)[number])
      return new Response(JSON.stringify({ ok: true, message: "Updated", undo_id: "11111111-1111-4111-8111-111111111111" }))
    }))
    const r = await api.setCategory("t1", 3, false)
    await r.undo!()
    expect(sent.at(-1)).toMatchObject({ url: "/transactions/bulk_undo", body: "undo_id=11111111-1111-4111-8111-111111111111" })
  })
  it("doesn't leave Trades out when they can't be in the list", async () => {
    serve({ "/api/v1/transactions": { rows: [txn({})], more: false, count: 1, inflow_cents: 0, outflow_cents: 0 }, "/api/v1/trips": { trips: [] } })
    history.replaceState(null, "", "#/transactions?hide=investment")
    await render(<Transactions full accounts={[]} categories={[]} uncategorized={0} query="" version={0} onChanged={() => {}} />)
    expect(el.querySelector("[aria-label^=Types]")!.textContent).toBe("All types")
    expect(location.hash).toBe("#/transactions")
  })
  it("shows a way on when a page breaks", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {})
    const Broken = () => {
      throw new Error("boom")
    }
    await render(<ErrorScreen><Broken /></ErrorScreen>)
    expect(el.querySelector("button, a")).not.toBeNull()
    quiet.mockRestore()
  })
})

describe("the message after a change", () => {
  const show = async (undo?: () => Promise<{ message: string }>) => {
    const [done, back] = [vi.fn(), vi.fn()]
    await render(<Toast toast={{ text: "Updated 2 transactions", undo }} onDone={done} onUndo={back} />)
    return { done, back }
  }
  it("has Undo by button and by keyboard, but not while typing", async () => {
    const undo = async () => ({ message: "Put back" })
    const { back } = await show(undo)
    await act(async () => document.querySelector<HTMLElement>(".toast-undo")!.click())
    const box = document.createElement("input")
    document.body.append(box)
    const z = (on: HTMLElement) => on.dispatchEvent(new KeyboardEvent("keydown", { key: "z", metaKey: true, bubbles: true }))
    z(box)
    expect(back).toHaveBeenCalledTimes(1)
    z(document.body)
    expect(back.mock.calls).toEqual([[undo], [undo]])
  })
  it("moves into an open panel, where it can be pressed", async () => {
    serve({})
    await show(async () => ({ message: "" }))
    const toast = () => document.querySelector(".app-toast")!
    expect(toast().parentElement).toBe(document.body)
    const both = (open: boolean) => render(<>{open && <TxnPanel t={txn({})} categories={[]} trips={[]} onClose={() => {}} run={run} />}<Toast toast={{ text: "Saved" }} onDone={() => {}} onUndo={() => {}} /></>)
    await both(true)
    expect(toast().closest("dialog")).not.toBeNull()
    await both(false)
    expect(toast().parentElement).toBe(document.body)
  })
  it("waits while you point at it", async () => {
    vi.useFakeTimers()
    try {
      const { done } = await show()
      await act(async () => void document.querySelector(".app-toast")!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })))
      await act(async () => void vi.advanceTimersByTime(60_000))
      expect(done).not.toHaveBeenCalled()
      await act(async () => void document.querySelector(".app-toast")!.dispatchEvent(new MouseEvent("mouseout", { bubbles: true })))
      await act(async () => void vi.advanceTimersByTime(60_000))
      expect(done).toHaveBeenCalledTimes(1)
    } finally {
      vi.useRealTimers()
    }
  })
})

describe("adding a transaction", () => {
  it("points at an amount that isn't one instead of sending it", async () => {
    serve({})
    await render(<AddTransaction accounts={[]} categories={[]} today="2026-12-22" run={run} onDone={() => {}} />)
    await type(el.querySelector<HTMLInputElement>("[placeholder='Farmers market']")!, "Market")
    const amount = el.querySelector<HTMLInputElement>("[placeholder='12.50']")!
    await type(el.querySelector<HTMLSelectElement>("select")!, "cash")
    await type(amount, "12,50")
    await act(async () => el.querySelector("form")!.requestSubmit())
    expect(sent.length, "12,50 could be 12.50 or 1,250").toBe(0)
    await type(amount, "abc")
    await act(async () => el.querySelector("form")!.requestSubmit())
    expect([sent.length, document.activeElement === amount, amount.getAttribute("aria-invalid")]).toEqual([0, true, "true"])
    await type(amount, "$8")
    expect(amount.getAttribute("aria-invalid")).toBe("false")
    await act(async () => el.querySelector("form")!.requestSubmit())
    expect(sent.length).toBe(1)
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
  describe("a recurring row's category", () => {
    const cats = [
      { id: 1, key: null, name: "Fitness", kind: "expense", color: "#338ced", icon: null },
      { id: 2, key: null, name: "Health", kind: "expense", color: "#00a888", icon: null },
      { id: 3, key: null, name: "Interest", kind: "income", color: "#0aac23", icon: null },
    ]
    const gym = { id: 7, name: "Gym", amount_cents: -3000, monthly_cents: -3000, cadence: "monthly", next_date: "2027-01-05", category_id: 1, active: true }
    const savings = { ...gym, id: 8, name: "Savings interest", amount_cents: 0, monthly_cents: 0, category_id: 3, interest: { id: "s", apy: { percent: 4, source: "yours" } } }
    const list = { items: [gym, savings], suggestions: [], summary: { year_in_cents: 0, year_out_cents: 36000 }, cadences: [], loans: [], hysa: [] }
    const opener = (name: string) => el.querySelector<HTMLButtonElement>(`[aria-label^="Category for ${name}"]`)!
    const pick = async (item: string, name: string) => {
      await act(async () => opener(item).click())
      await act(async () => [...document.querySelectorAll<HTMLElement>("[role=option]")].find((x) => x.textContent === name)!.click())
    }
    /** Each save waits until it's answered: true saves, false fails. */
    let answers: ((ok: boolean) => void)[]
    beforeEach(async () => {
      answers = []
      vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
        if (init?.method !== "POST") return new Response(JSON.stringify(list))
        sent.push({ url, body: String(init.body) })
        const ok = await new Promise<boolean>((r) => answers.push(r))
        return new Response(JSON.stringify({ ok, message: ok ? "Saved" : "No", error: "No" }), { status: ok ? 200 : 500 })
      })
      const tryRun = (p: Promise<unknown>) => p.then(() => true, () => false)
      await render(<RecurringPage {...page} run={tryRun} o={{ ...o, categories: cats } as unknown as Overview} />)
    })
    const answer = (n: number, ok: boolean) => act(async () => (answers[n](ok), await new Promise((r) => setTimeout(r, 0))))

    it("shows at once and stays when saved", async () => {
      await pick("Gym", "Health")
      expect(sent).toEqual([{ url: "/api/v1/recurring/7", body: "category_id=2" }])
      expect(opener("Gym").textContent).toBe("Health")
      await answer(0, true)
      expect(opener("Gym").textContent).toBe("Health")
    })
    it("goes back when saving fails", async () => {
      await pick("Gym", "No category")
      expect(sent[0].body).toBe("category_id=")
      expect(opener("Gym").textContent).toBe("No category")
      await answer(0, false)
      expect(opener("Gym").textContent).toBe("Fitness")
    })
    it("saves one after another, and a failure goes back to the last one saved", async () => {
      await pick("Gym", "Health")
      await pick("Gym", "No category")
      await click("Pause")
      expect(sent.length).toBe(1)
      await answer(0, true)
      expect(opener("Gym").textContent, "the later pick still stands").toBe("No category")
      await answer(1, false)
      expect(opener("Gym").textContent).toBe("Health")
      expect(sent.map((s) => s.body)).toEqual(["category_id=2", "category_id=", "active=0"])
      await answer(2, true)
    })
    it("is on interest rows too, with income categories", async () => {
      expect(opener("Savings").closest(".s")!.textContent).toContain("4.00% APY · Interest")
      await act(async () => opener("Savings").click())
      expect([...document.querySelectorAll("[role=option]")].map((x) => x.textContent)).toEqual(["No category", "Interest", "+New category"])
    })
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
  it("names every category a trip's money went to, largest first", async () => {
    const trip = { id: 4, name: "Lake", start_date: null, end_date: null, note: null, total_cents: 10000 }
    const by_category = [{ category_id: 1, spent_cents: 2500 }, { category_id: null, spent_cents: 7600 }, { category_id: 2, spent_cents: -100 }]
    const categories = [{ id: 1, key: "a", name: "Hotels", color: "#338ced", icon: "🏨" }, { id: 2, key: "b", name: "Shops", color: "#16b8d6", icon: null }]
    serve({ "/api/v1/trips/4": { trip, rows: [], candidates: [], bookings: [], by_category } })
    await render(<TripPage id={4} {...page} o={{ ...page.o, categories } as never} />)
    const rows = [...el.querySelectorAll(".trip-where .meter")]
    expect(rows.map((r) => r.textContent)).toEqual(["Uncategorized$7675%", "🏨Hotels$2525%", "Shops−$1"])
    expect(rows[2].querySelector<HTMLElement>(".bar > div")!.style.width).toBe("0%")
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
    expect(document.activeElement!.textContent).toMatch(/^(Light|Dark) mode$/)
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
  it("counts the months with nothing once it knows where your history starts", () => {
    const trend: Series = [["2026-07-01", 0], ["2026-08-01", 0], ["2026-09-01", 0], ["2026-10-01", 0], ["2026-11-01", 400], ["2026-12-01", 0]]
    expect(usualMonth(trend, "2026-12-22", "2026-08-01")).toEqual({ cents: 100, months: 4, rate: null })
    expect(usualMonth(trend.map(([m]) => [m, 0]), "2026-12-22", "2026-08-01").months).toBe(0)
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
    await act(async () => document.querySelector<HTMLButtonElement>("[aria-label='Add another category']")!.click())
    expect([...document.querySelectorAll("[role=option] .grow")].map((x) => x.textContent)).toEqual(["Travel", "New category"])
    await act(async () => document.querySelector<HTMLElement>("[role=option]")!.click())
    expect(set).toHaveBeenLastCalledWith("t", [2])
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
  it("says so when the merchant's rule files it somewhere else", async () => {
    await show({ merchant_rule: null, merchant_rule_category: 2 })
    expect(document.querySelector(".switch-row")!.textContent).toContain("A rule files Corner Cafe under Travel. Turn on to change it")
  })
})

describe("a rule's categories", () => {
  const cat = (id: number, name: string, kind = "expense") => ({ id, key: null, name, kind, color: "#888888", icon: null, archived: false }) as unknown as Category
  const cats = [cat(1, "Dining"), cat(2, "Travel"), cat(3, "Pay", "income"), cat(4, "Health")]
  const rule = { id: 7, field: "payee", match: "contains", pattern: "CORNER", priority: 100, amount_min_cents: null, amount_max_cents: null, enabled: true, match_count: 2, category_id: 1, also_category_ids: [2], account_id: null, account_name: null }
  const pick = async (label: string, id: number) => {
    await act(async () => document.querySelector<HTMLButtonElement>(`button[aria-label^='${label}']`)!.click())
    const name = cats.find((c) => c.id === id)!.name
    await act(async () => [...document.querySelectorAll<HTMLElement>("[role=option]")].find((x) => x.querySelector(".grow")!.textContent === name)!.click())
  }
  const press = (text: string) => act(async () => [...document.querySelectorAll("button")].find((b) => b.textContent!.trim() === text)!.click())
  const open = async () => {
    serve({ "/api/v1/rules": { rules: [rule], fields: [{ key: "payee", label: "Merchant name" }], matches: [{ key: "contains", label: "contains" }] } })
    await render(<RulesPage o={{ ...o, categories: cats }} version={0} run={async (p) => (await p, true)} onChanged={() => {}} query="" />)
  }
  it("can be several, listed and saved with it", async () => {
    const save = vi.spyOn(api, "saveRule").mockResolvedValue({ message: "" })
    vi.spyOn(api, "previewRule").mockResolvedValue({ count: 0, changes: [] })
    await open()
    expect(document.body.textContent).toContain("→ Dining, also in Travel")
    await press("Edit")
    await pick("Add another category", 4)
    await press("Save")
    expect(save).toHaveBeenCalledWith(7, expect.objectContaining({ set_category_id: "1", also: "2,4" }))
  })
  it("come along from a transaction's Make a rule, changing the merchant's own rule if it has one", async () => {
    const save = vi.spyOn(api, "saveRule").mockResolvedValue({ message: "" })
    vi.spyOn(api, "previewRule").mockResolvedValue({ count: 0, changes: [] })
    const from = async (match: string) => {
      await render(<TxnPanel t={txn({ merchant: "CORNER", category_id: 4, also_category_ids: [2] })} categories={cats} trips={[]} onClose={() => {}} run={async () => true} />)
      const href = [...document.querySelectorAll("a")].find((a) => a.textContent === "Make a rule")!.getAttribute("href")!
      // As a click on it does: the address first, then the panel goes.
      history.replaceState(null, "", href)
      await render(null)
      serve({ "/api/v1/rules": { rules: [{ ...rule, match }], fields: [{ key: "payee", label: "Merchant name" }], matches: [{ key: "contains", label: "contains" }, { key: "equals", label: "is exactly" }] } })
      await render(<RulesPage o={{ ...o, categories: cats }} version={0} run={async (p) => (await p, true)} onChanged={() => {}} query="" />)
      await press("Save rule")
      await render(null)
    }
    const wanted = expect.objectContaining({ pattern: "CORNER", set_category_id: "4", also: "2" })
    await from("contains")
    expect(save).toHaveBeenLastCalledWith(null, wanted)
    await from("equals")
    expect(save).toHaveBeenLastCalledWith(7, wanted)
  })
  it("can be several when you file a merchant under To review", async () => {
    vi.spyOn(api, "review").mockResolvedValue({
      groups: [{ payee: "SHOP", name: "Shop", count: 1, total_cents: -100, first_date: "2026-12-01", last_date: "2026-12-01", suggestion: null, rows: [txn({ id: "a" })] }],
    })
    const save = vi.fn(async () => true)
    await render(<ReviewByMerchant cats={cats} version="1" onSave={save} onIgnore={save} />)
    expect(document.querySelector("[aria-label='Add another category']")).toBeNull()
    await pick("Category for Shop", 1)
    await pick("Add another category", 2)
    await act(async () => document.querySelector<HTMLInputElement>(".check input")!.click())
    await press("Save")
    expect(save).toHaveBeenCalledWith(["a"], 1, true, [2])
  })
  it("drops the others when the main one is of another kind", async () => {
    await open()
    await press("Edit")
    expect(document.querySelector("[aria-label='Remove Travel']")).not.toBeNull()
    await pick("Category", 3)
    expect(document.querySelector("[aria-label='Remove Travel']")).toBeNull()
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
