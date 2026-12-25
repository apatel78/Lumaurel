// @vitest-environment jsdom
import { act } from "react"
import { createRoot } from "react-dom/client"
import { afterEach, describe, expect, it, vi } from "vitest"
import type { InvestHolding, InvestPage, RebalancePlan } from "../api"
import { Rebalance } from "../components/Rebalance"
import { shareOf } from "../format"
import { Holdings } from "../pages/Investments"
import { positions, rebalance, type Answer } from "../rebalance"

const h = (symbol: string, dollars: number, price: number, more: Partial<InvestHolding> = {}): InvestHolding => ({
  id: symbol.length, symbol, name: symbol, type: "etf", quantity: String(dollars / price), price_cents: price * 100, value_cents: dollars * 100,
  cost_basis_cents: null, gain_cents: null, period_change_cents: null, accounts: ["A"], as_of: "2026-12-22", ...more,
})
const cashOf = (dollars: number) => h("CASH", dollars, 1, { type: "cash" })
const plan = (targets: Record<string, number | null>, more: Partial<RebalancePlan> = {}): RebalancePlan => ({ targets: Object.entries(targets).map(([key, percent]) => ({ key, percent })), pay: "deposit", from: null, whole: false, ...more })
const run = (holdings: InvestHolding[], p: RebalancePlan) => {
  const { owned, cash } = positions(holdings)
  return rebalance(owned, cash, p)
}
const good = (a: Answer) => {
  if (a.problem !== null) throw new Error(a.problem)
  return a
}

describe("rebalance", () => {
  const abc = [h("A", 6000, 100), h("B", 3000, 50), h("C", 1000, 20)]

  it("a deposit counts toward the total, so the target is met once it's in", () => {
    const a = good(run([h("ETF", 600, 240), h("BIG", 2400, 150), h("X", 3000, 10)], plan({ ETF: 20 })))
    // 750, not 600: (600 + 750) / 6750 = 20%.
    expect(a.trades.get("ETF")).toMatchObject({ cents: 75000, shares: 3.125 })
    expect(a.trades.get("ETF")!.after).toBeCloseTo(0.2)
    expect(a.deposit).toBe(75000)
  })

  it("cash goes first, and new money covers what it can't", () => {
    const all = good(run([h("A", 5000, 100), h("B", 4000, 50), cashOf(1000)], plan({ A: 55 }, { pay: "cash" })))
    expect([all.trades.get("A")!.cents, all.cashUsed, all.deposit]).toEqual([50000, 50000, 0])
    const short = good(run([h("A", 1000, 100), h("B", 8900, 50), cashOf(100)], plan({ A: 20 }, { pay: "cash" })))
    expect(short.cashUsed).toBe(10000)
    // 8,900 stays and is 80% of 11,125.
    expect([short.trades.get("A")!.cents, short.deposit]).toEqual([122500, 112500])
    expect(short.trades.get("A")!.after).toBeCloseTo(0.2)
  })

  it("selling the others pays evenly, or only from the ones picked", () => {
    const even = good(run(abc, plan({ A: 70 }, { pay: "sell" })))
    expect([even.trades.get("A")!.cents, even.deposit]).toEqual([100000, 0])
    expect(even.raise.map((t) => [t.key, t.cents])).toEqual([["B", -75000], ["C", -25000]])
    const one = good(run(abc, plan({ A: 70 }, { pay: "sell", from: ["B"] })))
    expect(one.raise.map((t) => [t.key, t.cents, t.shares])).toEqual([["B", -100000, 20]])
    // C alone can't cover 80%: all of it goes, and new money does the rest.
    const all = good(run(abc, plan({ A: 80 }, { pay: "sell", from: ["C"] })))
    expect(all.raise.map((t) => t.cents)).toEqual([-100000])
    expect(all.deposit).toBe(all.trades.get("A")!.cents - 100000)
    expect(all.trades.get("A")!.after).toBeCloseTo(0.8)
    // A listed stock without a target yet isn't sold.
    expect(good(run(abc, plan({ A: 70, B: null }, { pay: "sell" }))).raise.map((t) => t.key)).toEqual(["C"])
  })

  it("trimming one that grew too big puts the money in cash", () => {
    const a = good(run(abc, plan({ A: 10 })))
    expect([a.trades.get("A")!.cents, a.trades.get("A")!.shares, a.toCash, a.deposit]).toEqual([-500000, 50, 500000, 0])
  })

  it("whole shares never overspend, and leave funds and coins alone", () => {
    const a = good(run([h("A", 6750, 150), h("B", 2800, 70), cashOf(450)], plan({ A: 50, B: 50 }, { whole: true, pay: "cash" })))
    expect([a.trades.get("A")!.shares, a.trades.get("B")!.shares]).toEqual([12, 31])
    expect([a.toCash, a.deposit, a.cashUsed]).toEqual([0, 0, 37000])
    const coin = good(run([h("BTC", 1000, 50000, { type: "crypto" }), h("B", 9000, 50)], plan({ BTC: 20 }, { whole: true })))
    expect(coin.trades.get("BTC")!.shares).toBeCloseTo(0.025)
  })

  it("0% sells every last share, even part of one", () => {
    const a = good(run([h("A", 617.28, 50, { quantity: "12.3456" }), h("B", 5000, 50)], plan({ A: 0 }, { whole: true })))
    expect(a.trades.get("A")).toMatchObject({ cents: -61728, shares: 12.3456, after: 0 })
  })

  it("a stock you don't own yet, with a price and without", () => {
    const at = (price_cents: number | null) => good(run(abc, { ...plan({}), targets: [{ key: "NEW", percent: 5, symbol: "NEW", price_cents }], pay: "sell" })).trades.get("NEW")!
    expect(at(4000)).toMatchObject({ cents: 50000, shares: 12.5 })
    expect(at(null)).toMatchObject({ cents: 50000, shares: null })
  })

  it("gain on a sale only when the cost is known", () => {
    const sold = (cost: number | null) => good(run([h("A", 6000, 100, { cost_basis_cents: cost }), h("B", 4000, 50)], plan({ A: 55 }))).trades.get("A")!
    expect(sold(360000)).toMatchObject({ cents: -50000, gain: 20000 })
    expect(sold(null)).toMatchObject({ cents: -50000, gain: null })
  })

  it("refuses more than 100%, and 100% while other things stay", () => {
    expect(run(abc, plan({ A: 60, B: 41 }))).toEqual({ problem: "over", sum: 101 })
    expect(run(abc, plan({ A: 60, B: 40 }))).toEqual({ problem: "full", rest: 100000 })
    expect(good(run(abc, plan({ A: 50, B: 30, C: 20 }))).trades.get("C")!.cents).toBe(100000)
    expect(good(run(abc, plan({ A: 60, B: 40 }, { pay: "sell" }))).raise.map((t) => t.cents)).toEqual([-100000])
  })

  it("counts one stock held twice once, with its older price date", () => {
    const { owned } = positions([h("VTI", 2000, 200), h("VTI", 4000, 200, { id: 9, as_of: "2026-12-01", accounts: ["B"] })])
    expect(owned).toMatchObject([{ value: 600000, quantity: 30, asOf: "2026-12-01", accounts: ["A", "B"] }])
  })
})

describe("tiny holdings", () => {
  // $5 and $1 beside $50,000.
  const small = [h("BIG", 50000, 100), h("DOGE", 5, 0.25, { type: "crypto" }), h("PENNY", 1, 0.01, { type: "stock" })]

  it("are never shown as zero", () => {
    expect([shareOf(5, 50006), shareOf(1, 50006), shareOf(0, 50006), shareOf(1, 0), shareOf(1, 1), shareOf(49999.5, 50000), shareOf(793, 10000)]).toEqual(["<0.01%", "<0.01%", "0.00%", "0.00%", "100.00%", ">99.99%", "7.93%"])
    expect([shareOf(4.998, 10000), shareOf(1, 10000), shareOf(2.154, 10000)]).toEqual(["0.05%", "0.01%", "0.02%"])
  })

  it("can be bought up to a target, or sold off", () => {
    const up = good(run(small, plan({ DOGE: 0.25 })))
    expect(up.trades.get("DOGE")!.after).toBeCloseTo(0.0025)
    expect(up.deposit).toBe(up.trades.get("DOGE")!.cents)
    expect(good(run(small, plan({ PENNY: 0 }))).trades.get("PENNY")).toMatchObject({ cents: -100, shares: 100, after: 0 })
  })

  it("aren't sold for pennies, and don't leave a stray deposit", () => {
    const many = [h("A", 100, 10), h("BIG", 50000, 100), ...Array.from({ length: 30 }, (_, i) => h(`T${i}`, 5, 1))]
    const a = good(run(many, plan({ A: 1 }, { pay: "sell" })))
    expect(a.raise.map((t) => t.key)).toEqual(["BIG"])
    expect(a.deposit).toBe(0)
  })
})

describe("any portfolio", () => {
  // The same made-up portfolios every run.
  let seed = 7
  const rnd = () => ((seed = (seed * 48271) % 2147483647) / 2147483647)

  it("reaches every target, and every dollar is accounted for", () => {
    for (let n = 0; n < 3000; n++) {
      const held = Array.from({ length: 2 + Math.floor(rnd() * 8) }, (_, i) => h(`S${i}`, 10 ** (rnd() * 5), 10 ** (rnd() * 4 - 1), { type: ["stock", "etf", "crypto", "mutual_fund"][i % 4] })).map((x) => ({ ...x, value_cents: Math.round(x.value_cents) }))
      const cash = Math.round(rnd() * 1000)
      const targets: Record<string, number> = {}
      for (let i = 0; i < 1 + Math.floor(rnd() * 2); i++) targets[`S${i}`] = Math.round(rnd() * 4500) / 100
      const p = plan(targets, { pay: (["deposit", "cash", "sell"] as const)[n % 3], whole: n % 2 === 1 })
      const { owned } = positions(held)
      const a = good(rebalance(owned, cash * 100, p))
      const why = JSON.stringify({ n, p, held: held.map((x) => [x.symbol, x.value_cents, x.quantity]), cash })
      const all = [...a.trades.values(), ...a.raise]
      const net = all.reduce((s, t) => s + t.cents, 0)
      expect(Math.abs(net - a.deposit - a.cashUsed + a.toCash), why).toBeLessThan(50)
      expect(a.cashUsed, why).toBeLessThanOrEqual(cash * 100)
      if (p.pay !== "cash") expect(a.cashUsed, why).toBe(0)
      for (const t of all) {
        const o = owned.find((x) => x.key === t.key)!
        expect(t.shares! >= 0 && (t.cents >= 0 || t.shares! <= o.quantity), why).toBe(true)
        expect(o.value + t.cents, why).toBeGreaterThanOrEqual(-1)
        if (p.whole && ["stock", "etf"].includes(o.type) && t.shares !== o.quantity) expect(Number.isInteger(t.shares), why).toBe(true)
      }
      if (p.whole) continue
      const end = owned.reduce((s, o) => s + o.value, cash * 100) + a.deposit
      // On target to within a dollar.
      for (const [key, percent] of Object.entries(targets)) {
        const o = owned.find((x) => x.key === key)!
        expect(Math.abs(o.value + a.trades.get(key)!.cents - (percent / 100) * end), why).toBeLessThan(100)
      }
    }
  })
})

describe("the Rebalance card", () => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  afterEach(() => vi.unstubAllGlobals())
  const set = (box: HTMLInputElement | HTMLSelectElement, value: string) =>
    act(async () => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(box), "value")!.set!.call(box, value)
      box.dispatchEvent(new Event(box instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }))
    })

  it("the Holdings table and the card say how small a small one is", async () => {
    const el = document.body.appendChild(document.createElement("div"))
    const root = createRoot(el)
    const d = { holdings: [h("BIG", 50000, 100), h("SML", 25, 5), h("TINY", 1, 1)], accounts: [{ id: "tiny" }], selected: ["tiny"], rebalance: plan({ SML: 0.1, TINY: 0.1 }) } as unknown as InvestPage
    await act(async () => root.render(<><Rebalance d={d} run={(p) => p.then(() => true)} /><Holdings d={d} /></>))
    expect([...el.querySelectorAll(".tx-hold tbody tr")].map((r) => r.children[7].textContent)).toEqual(["99.95%", "0.05%", "<0.01%"])
    expect([...el.querySelectorAll(".rebal-name .s")].map((x) => x.textContent)).toEqual(["$25, now 0.05%", "$1, now <0.01%"])
    expect(el.textContent).not.toContain("0.0%")
    await act(async () => root.unmount())
  })

  it("pick a stock, type a percent, read the answer, save it", async () => {
    let body = ""
    vi.stubGlobal("fetch", vi.fn(async (_: string, o: RequestInit) => ((body = String(o.body)), new Response(JSON.stringify({ ok: true, message: "Targets saved" })))))
    const el = document.body.appendChild(document.createElement("div"))
    const root = createRoot(el)
    const d = { holdings: [h("ETF", 600, 240), h("BIG", 5400, 150)], accounts: [{ id: "a" }], selected: null } as unknown as InvestPage
    await act(async () => root.render(<Rebalance d={d} run={(p) => p.then(() => true)} />))
    expect(el.querySelector(".btn-accent")).toBeNull()
    await set(el.querySelector("select")!, "ETF")
    const box = el.querySelector<HTMLInputElement>('[aria-label="Target percent for ETF"]')!
    await set(box, "12,5")
    expect(box.getAttribute("aria-invalid")).toBe("true")
    expect(el.textContent).not.toContain("Buy $")
    await set(box, "20")
    expect(el.querySelector(".rebal-trade")!.textContent).toBe("Buy $7503.125 shares")
    expect(el.querySelector(".rebal-foot strong")!.textContent).toBe("Deposit $750")
    await act(async () => el.querySelector<HTMLButtonElement>(".btn-accent")!.click())
    expect(JSON.parse(body)).toEqual({ accounts: [], plan: { targets: [{ key: "ETF", percent: 20, symbol: null, price_cents: null }], pay: "deposit", from: null, whole: false } })
    await act(async () => root.unmount())
  })
})
