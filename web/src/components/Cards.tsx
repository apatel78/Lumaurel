import { useMemo, useState } from "react"
import { listed, nest, parentsOf } from "../categories"
import { FeaturedPicker } from "./FilterMenu"
import { CategoryMark } from "./CategoryMark"
import type { Category, Overview } from "../api"
import { SpendBar } from "./Bits"
import { categoryColor, costBasis, money, parseDate, pct, percents, securityTypeLabel, shortDate, signed, typeColor, within } from "../format"
import { AreaChart } from "./Charts"
import { Card } from "./Fold"

const byId = (cats: Category[]) => new Map(cats.map((c) => [c.id, c]))

/** Gain over what you paid, the same sum as the Investments page: cash isn't something you bought. */
export function costGain(o: Pick<Overview, "investments">) {
  const c = costBasis(o.investments?.holdings ?? [])
  return c && { gain: c.gain_cents, cost: c.cost_cents, rate: c.cost_cents ? c.gain_cents / c.cost_cents : 0 }
}

const gainText = (g: { gain: number; rate: number }) => `${signed(g.gain)} gain · ${pct(g.rate).replace("+", "")}`

/** "3 cards · 1 loan": the debts with something owed. */
export function owedAcross(o: Pick<Overview, "accounts">) {
  const owing = (g: string) => o.accounts.filter((a) => a.group === g && (a.balance_cents ?? 0) !== 0).length
  const part = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`
  const parts = [owing("credit") && part(owing("credit"), "card"), owing("loans") && part(owing("loans"), "loan")].filter(Boolean)
  return parts.length ? parts.join(" · ") : "Nothing owed"
}

const accountCount = (n: number) => `${n} account${n === 1 ? "" : "s"}`
/** A new install has less than a year on record; say how far back the change really goes. */
export const overWhat = (series: [string, number][], today: string) => {
  const first = series[0]?.[0]
  return first && +parseDate(today) - +parseDate(first) < 360 * 864e5 ? `since ${within(shortDate(first))}` : "over 12 months"
}

export function Kpis({ o }: { o: Overview }) {
  // Counted from the first day it all rests on records, not on investments held flat.
  const known = o.net_worth.filter(([d]) => !o.net_worth_since || d >= o.net_worth_since)
  const change = (known[known.length - 1]?.[1] ?? 0) - (known[0]?.[1] ?? 0)
  const count = (g: string[]) => o.accounts.filter((a) => g.includes(a.group)).length
  const gain = costGain(o)
  // Just the figures; the rest shows on hover.
  const cards = [
    { label: "Net worth", href: "#/accounts", cents: o.totals.net_worth_cents, more: `${signed(change)} ${overWhat(known, o.today)}` },
    { label: "Cash", href: "#/accounts", cents: o.totals.cash_cents, more: accountCount(count(["cash"])) },
    { label: "Investments", href: "#/investments", cents: o.totals.invested_cents, more: gain ? gainText(gain) : accountCount(count(["investments", "hsa"])) },
    { label: "Owed", href: "#/spending", cents: o.totals.debt_cents, more: owedAcross(o) },
  ]
  return (
    <div className="kpis">
      {cards.map((c) => (
        <a key={c.label} className="kpi" href={c.href} title={c.more}>
          <span className="label">{o.month.current ? c.label : `${c.label} today`}</span>
          <span className="value num">{money(c.cents)}</span>
        </a>
      ))}
    </div>
  )
}

const RANGES = [
  { key: "1M", days: 31 },
  { key: "3M", days: 92 },
  { key: "1Y", days: 366 },
  { key: "All", days: Infinity },
]

export function NetWorthCard({ o }: { o: Overview }) {
  const [range, setRange] = useState("1Y")
  const points = useMemo(() => {
    const days = RANGES.find((r) => r.key === range)!.days
    return o.net_worth.slice(-Math.min(o.net_worth.length, days))
  }, [o.net_worth, range])
  const from = points[0]
  const to = points[points.length - 1]
  const label = from && to ? `Net worth went from ${money(from[1])} to ${money(to[1])}` : "Net worth"
  const how =
    from && o.net_worth_since && from[0] < o.net_worth_since
      ? `Investments are only on record since ${within(shortDate(o.net_worth_since))}, so before that the line shows them at that day's value. Cash and cards are worked back from transactions`
      : "Cash and card history is worked back from transactions"
  return (
    <Card title="Net worth" style={{ flex: "2 1 520px", gap: 12 }} sub={<span className="sub" title={how}>{from && points.length === o.net_worth.length && points.length < 360 ? `Since ${within(shortDate(from[0]))}` : range === "1M" ? "Last month" : range === "3M" ? "Last 3 months" : range === "All" && from ? `Since ${within(shortDate(from[0]))}` : "Last 12 months"}</span>} head={<div className="seg" role="group" aria-label="Period">
          {RANGES.map((r) => (
            <button key={r.key} aria-pressed={range === r.key} onClick={() => setRange(r.key)}>
              {r.key}
            </button>
          ))}
        </div>}>
      <AreaChart points={points} label={label} />
    </Card>
  )
}

export function MonthCard({ o, onFeatured }: { o: Overview; onFeatured: (ids: (number | null)[]) => void }) {
  const m = o.month
  const cats = byId(o.categories)
  const left = m.income_cents - m.spent_cents
  const title = m.current ? `${m.label.split(" ")[0]} so far` : m.label
  const isOver = (c: (typeof m.by_category)[number]) => c.limit_cents != null && c.spent_cents > c.limit_cents
  // One under another is in that one's total already, so it's listed only for its own limit.
  const top = new Set(nest(m.by_category, o.categories).map((n) => n.row))
  const picked = o.featured ?? []
  const spent = (id: number | null) => m.by_category.find((c) => c.category_id === id) ?? { category_id: id, spent_cents: 0, count: 0, limit_cents: m.limits?.[String(id)] ?? null }
  // Yours, or the biggest. The ones over their limit first, then by amount.
  const rows = (picked.length ? picked.map(spent) : m.by_category.filter((c) => top.has(c) || c.limit_cents != null)).sort((a, b) => Number(isOver(b)) - Number(isOver(a)) || b.spent_cents - a.spent_cents).slice(0, picked.length || 6)
  const key = (id: number | null) => (id == null ? "none" : String(id))
  const max = Math.max(1, ...rows.map((c) => Math.max(c.spent_cents, c.limit_cents ?? 0)))
  const monthParam = m.start.slice(0, 7)
  return (
    <Card title={title} style={{ flex: "1 1 320px" }} head={<><a href={`#/spending?month=${monthParam}`} style={{ fontSize: 13 }}>
          Spending
        </a></>}>
      <div className="stat3">
        <div>
          <div className="k">Income</div>
          <div className="v num">{money(m.income_cents)}</div>
        </div>
        <div>
          <div className="k">Spent</div>
          <div className="v num">{money(m.spent_cents)}</div>
        </div>
        <div>
          <div className="k">Left over</div>
          <div className={`v num ${left >= 0 ? "good" : "bad"}`}>{left < 0 ? "−" : ""}{money(Math.abs(left))}</div>
        </div>
      </div>
      {m.budget_cents != null && (
        <a className={m.spent_cents > m.budget_cents ? "bad" : undefined} href={`#/spending?month=${monthParam}`} style={{ fontSize: 13 }}>
          {m.spent_cents > m.budget_cents ? `${money(m.spent_cents - m.budget_cents)} over` : `${money(m.budget_cents - m.spent_cents)} left of`} {m.spent_cents > m.budget_cents ? `your ${money(m.budget_cents)} budget` : `${money(m.budget_cents)} budget`}
        </a>
      )}
      <div className="meter-list">
        <div className="featured-head">
          <div className="section-label">Featured categories</div>
          <FeaturedPicker
            cats={o.categories.filter((c) => c.kind === "expense" && !c.archived)}
            picked={picked.map(key)}
            shown={rows.map((c) => key(c.category_id))}
            onChange={(ids) => onFeatured(ids.map((id) => (id === "none" ? null : Number(id))))}
          />
        </div>
        {rows.length === 0 && <div className="muted" style={{ fontSize: 13 }}>{m.current ? "Nothing spent yet this month" : "Nothing spent"}</div>}
        {rows.map((c) => {
          const cat = c.category_id != null ? cats.get(c.category_id) : undefined
          const limit = c.limit_cents
          const over = isOver(c)
          const href = c.category_id != null ? `#/spending/${c.category_id}?month=${monthParam}` : `#/transactions?category=none&show=all&counts=spending&from=${m.start}&to=${m.as_of}`
          return (
            <a className="meter" key={c.category_id ?? "none"} href={href}>
              <div className="top">
                <span>
                  <CategoryMark c={cat} fallback="var(--dash)" />
                  {cat?.name ?? "Uncategorized"}
                  {!top.has(c) && cat && parentsOf(cat, o.categories).length > 0 && <span className="muted"> in {listed(parentsOf(cat, o.categories).map((p) => p.name))}</span>}
                </span>
                <span className={over ? "num bad" : "muted num"}>
                  <b>{money(c.spent_cents)}</b>
                  {limit ? ` of ${money(limit)}` : ` · ${c.count} ${c.count === 1 ? "purchase" : "purchases"}`}
                  {over ? ` · ${money(c.spent_cents - limit!)} over` : ""}
                </span>
              </div>
              <SpendBar spent={c.spent_cents} limit={limit} max={max} color={cat ? categoryColor(cat) : "#5a5d66"} />
            </a>
          )
        })}
      </div>
    </Card>
  )
}

export function InvestmentsCard({ o }: { o: Overview }) {
  const inv = o.investments
  if (!inv) return null
  const gain = costGain(o)
  // The headline is the total invested balance, but the breakdown comes only from holdings. Accounts with a
  // balance and no holdings detail (HSA cash, some 401(k)s) are the difference; show it so the mix adds up.
  const itemized = inv.allocation.reduce((s, a) => s + a.value_cents, 0)
  const rest = o.totals.invested_cents - itemized
  const slices = rest > o.totals.invested_cents * 0.005 ? [...inv.allocation, { type: "__rest", value_cents: rest }] : inv.allocation
  const total = slices.reduce((s, a) => s + a.value_cents, 0) || 1
  const label = (t: string) => (t === "__rest" ? "Not itemized" : securityTypeLabel(t))
  const color = (t: string) => (t === "__rest" ? "var(--dash)" : typeColor(t))
  const shown = percents(slices.map((a) => a.value_cents / total))
  const parts = slices.map((a, i) => ({ ...a, share: a.value_cents / total, percent: shown[i], color: color(a.type) }))
  return (
    <Card title="Investments" style={{ flex: "1 1 320px" }} head={<><a href="#/investments" style={{ fontSize: 13 }}>
          Holdings
        </a></>}>
      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
        <span className="num" style={{ fontSize: 30, fontWeight: 600, letterSpacing: "-0.02em" }}>
          {money(o.totals.invested_cents)}
        </span>
        {gain && (
          <span className={gain.gain >= 0 ? "good" : "bad"} style={{ fontSize: 13 }} title={`On ${money(gain.cost)} with a known cost`}>
            {gainText(gain)}
          </span>
        )}
      </div>
      <div className="alloc" role="img" aria-label={`Allocation: ${parts.map((p) => `${label(p.type)} ${p.percent}%`).join(", ")}`}>
        {parts.map((p) => (
          <div key={p.type} style={{ flex: `${p.share} 1 0`, background: p.color }}>
            {p.share >= 0.08 ? `${p.percent}%` : ""}
          </div>
        ))}
      </div>
      <ul className="legend">
        {parts.map((p) => (
          <li key={p.type} title={p.type === "__rest" ? "Cash and balances with no holdings breakdown, such as HSA cash or some 401(k)s" : undefined}>
            <span className="sw" style={{ background: p.color }} />
            <span className="grow">{label(p.type)}</span>
            <span className="num">{money(p.value_cents)}</span>
          </li>
        ))}
      </ul>
    </Card>
  )
}

export function UpcomingCard({ o }: { o: Overview }) {
  const cats = byId(o.categories)
  return (
    <Card title="Upcoming" style={{ flex: "1 1 320px", gap: 8 }} head={<><a href="#/recurring" style={{ fontSize: 12 }}>
          Next 30 days · Manage
        </a></>}>
      {o.upcoming.length === 0 && <div className="muted" style={{ fontSize: 13, padding: "8px 0" }}>No regular bills or deposits yet. Add them on the Recurring page</div>}
      <ul className="up-list">
        {o.upcoming.map((u, i) => {
          const d = parseDate(u.date)
          const cat = u.category_id != null ? cats.get(u.category_id) : undefined
          return (
            <li className="up" key={`${u.name}-${u.date}-${i}`}>
              <div className="cal">
                <div className="m">{d.toLocaleDateString("en-US", { month: "short" })}</div>
                <div className="d">{d.getDate()}</div>
              </div>
              <div className="what">
                <div className="t">{u.name}</div>
                <div className="s">
                  {cat?.name ?? "Uncategorized"} · {u.confirmed ? "Scheduled" : <a href="#/recurring">Not confirmed</a>}
                </div>
              </div>
              <div className={`amt num ${u.amount_cents > 0 ? "good" : ""}`}>{signed(u.amount_cents)}</div>
            </li>
          )
        })}
      </ul>
    </Card>
  )
}

/** What a brand new install shows instead of a page of empty cards. */
export function GetStarted({ onDemo }: { onDemo: () => void }) {
  return (
    <section className="card">
      <h2>Get started</h2>
      <ul className="rec-list">
        <li className="rec">
          <div className="grow">
            <div className="t">Connect your bank</div>
            <div className="s">Through Plaid or SimpleFIN, then transactions arrive on their own. <a href="/settings/connections?add=1">How it works</a></div>
          </div>
          <a className="btn-accent" href="/settings/connections">
            Connect
          </a>
        </li>
        <li className="rec">
          <div className="grow">
            <div className="t">Add an account by hand</div>
            <div className="s">For a loan, an HSA or anything that can't connect. Then import its CSV files under Settings</div>
          </div>
          <a className="btn-outline" href="#/accounts?add=1">
            Add account
          </a>
        </li>
        <li className="rec">
          <div className="grow">
            <div className="t">Look around first</div>
            <div className="s">Demo mode fills the app with made-up money</div>
          </div>
          <button className="btn-outline" onClick={onDemo}>
            Try demo
          </button>
        </li>
      </ul>
    </section>
  )
}
