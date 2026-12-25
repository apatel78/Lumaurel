import type { InvestHolding, RebalancePlan } from "./api"

/** One thing you own across the accounts shown, however many of them hold it. */
export interface Position {
  key: string
  symbol: string | null
  name: string
  type: string
  value: number
  quantity: number
  cost: number | null
  asOf: string
  accounts: string[]
}

/** What's owned, and the cash beside it. Cash isn't something to buy, so it has no row of its own. */
export function positions(holdings: InvestHolding[]): { owned: Position[]; cash: number } {
  const by = new Map<string, Position>()
  let cash = 0
  for (const h of holdings) {
    if (h.type === "cash") {
      cash += h.value_cents
      continue
    }
    const key = h.symbol ? h.symbol.toUpperCase() : `id:${h.id}`
    const had = by.get(key)
    if (!had) {
      by.set(key, { key, symbol: h.symbol, name: h.name, type: h.type, value: h.value_cents, quantity: Number(h.quantity) || 0, cost: h.cost_basis_cents, asOf: h.as_of, accounts: h.accounts })
      continue
    }
    had.value += h.value_cents
    had.quantity += Number(h.quantity) || 0
    had.cost = had.cost != null && h.cost_basis_cents != null ? had.cost + h.cost_basis_cents : null
    if (h.as_of < had.asOf) had.asOf = h.as_of
    had.accounts = [...new Set([...had.accounts, ...h.accounts])]
  }
  return { owned: [...by.values()], cash }
}

export interface Trade {
  key: string
  /** Cents to buy, or below zero to sell. */
  cents: number
  /** null: there's no price to work it out from. */
  shares: number | null
  /** What share of the whole it is once every trade is made. */
  after: number
  /** On what's sold, when the cost is known. */
  gain: number | null
}

export type Answer =
  | { problem: "over"; sum: number }
  /** The targets take up everything, but `rest` cents of other things are staying. */
  | { problem: "full"; rest: number }
  | {
      problem: null
      trades: Map<string, Trade>
      /** Sold only to pay for the buys. */
      raise: Trade[]
      deposit: number
      cashUsed: number
      /** What the sales bring in beyond the buys. */
      toCash: number
    }

/** Half a dollar either way is on target. */
const NOTHING = 50

/**
 * What to buy and sell to reach each target.
 *
 * What you pick to pay with (cash, or other holdings) goes first and new money covers the rest. New money makes the
 * whole portfolio bigger, so the targets are shares of the total after it's in: with P the targets together and
 * `stays` the value of everything that isn't changing, the total has to be stays / (1 - P).
 */
export function rebalance(owned: Position[], cash: number, plan: RebalancePlan): Answer {
  const targets = plan.targets.filter((t) => t.percent != null)
  const sum = targets.reduce((s, t) => s + t.percent!, 0)
  if (sum > 100.0001) return { problem: "over", sum }
  const P = sum / 100
  const get = (key: string) => owned.find((p) => p.key === key)
  const total = owned.reduce((s, p) => s + p.value, 0) + cash
  const others = total - targets.reduce((s, t) => s + (get(t.key)?.value ?? 0), 0)
  // A stock on the list whose target isn't typed yet isn't sold to pay for the others.
  const listed = new Set(plan.targets.map((t) => t.key))
  const sellable = plan.pay !== "sell" ? [] : owned.filter((p) => !listed.has(p.key) && p.value > 0 && (!plan.from || plan.from.includes(p.key)))
  const pool = plan.pay === "cash" ? Math.max(0, cash) : sellable.reduce((s, p) => s + p.value, 0)
  const stays = others - pool
  if (P > 0.99999 && stays > NOTHING) return { problem: "full", rest: stays }
  const grown = P > 0.99999 ? total : Math.max(total, stays / (1 - P))

  /** Whole shares never spend more than there is: buys round down and sales round up, up to all of it. */
  const trade = (key: string, cents: number, all: boolean, price: number | null, p?: Position): Trade => {
    const none = { key, cents: 0, shares: 0, after: 0, gain: null }
    if (Math.abs(cents) < NOTHING && !(all && p?.value)) return none
    if (price == null || price <= 0) return { ...none, cents: Math.round(cents), shares: null }
    const whole = plan.whole && (!p || p.type === "stock" || p.type === "etf")
    let shares = Math.abs(cents) / price
    if (whole) shares = cents > 0 ? Math.floor(shares + 1e-6) : Math.ceil(shares - 1e-6)
    if (cents < 0 && p) shares = all ? p.quantity : Math.min(shares, p.quantity)
    const amount = Math.round(shares * price)
    return {
      ...none,
      cents: cents > 0 ? amount : -amount,
      shares,
      gain: cents < 0 && p?.cost != null && p.quantity > 0 ? Math.round(amount - (p.cost * shares) / p.quantity) : null,
    }
  }
  const priceOf = (p: Position) => (p.quantity > 0 ? p.value / p.quantity : null)

  const trades = new Map<string, Trade>()
  for (const t of targets) {
    const p = get(t.key)
    trades.set(t.key, trade(t.key, (t.percent! / 100) * grown - (p?.value ?? 0), t.percent === 0, p ? priceOf(p) : (t.price_cents ?? null), p))
  }
  let need = [...trades.values()].reduce((s, t) => s + t.cents, 0)
  const wanted = pool > 0 && plan.pay === "sell" ? Math.min(Math.max(0, need), pool) : 0
  // A holding whose part would be pennies is left alone, and the others make it up.
  const everything = wanted >= pool - 1
  const worth = everything ? sellable : sellable.filter((p) => (wanted * p.value) / pool >= NOTHING)
  const sellers = worth.length ? worth : [...sellable].sort((a, b) => b.value - a.value).slice(0, 1)
  const from = sellers.reduce((s, p) => s + p.value, 0)
  const raise = wanted < NOTHING ? [] : sellers.map((p) => trade(p.key, (-wanted * p.value) / from, everything, priceOf(p), p)).filter((t) => t.cents)
  need += raise.reduce((s, t) => s + t.cents, 0)
  const cashUsed = plan.pay === "cash" ? Math.min(Math.max(0, need), pool) : 0
  // Pennies left by rounding aren't a deposit.
  const deposit = need - cashUsed >= NOTHING ? need - cashUsed : 0
  const end = total + deposit
  for (const t of [...trades.values(), ...raise]) t.after = end > 0 ? ((get(t.key)?.value ?? 0) + t.cents) / end : 0
  return { problem: null, trades, raise, deposit, cashUsed, toCash: Math.max(0, -need) }
}
