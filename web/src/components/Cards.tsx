import { useMemo, useState } from "react"
import { CategoryMark } from "./CategoryMark"
import type { Category, Overview } from "../api"
import { categoryColor, dollars, money, parseDate, pct, percents, securityTypeLabel, shortDate, signed, typeColor } from "../format"
import { AreaChart, Sparkline } from "./Charts"

const byId = (cats: Category[]) => new Map(cats.map((c) => [c.id, c]))

/** Unrealized gain from cost basis where every holding has one. */
function costGain(o: Overview) {
  const h = o.investments?.holdings ?? []
  const known = h.filter((x) => x.cost_basis_cents != null)
  if (!known.length) return null
  const value = known.reduce((s, x) => s + x.value_cents, 0)
  const cost = known.reduce((s, x) => s + (x.cost_basis_cents ?? 0), 0)
  return { gain: value - cost, cost, rate: cost ? (value - cost) / cost : 0 }
}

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
  return first && +parseDate(today) - +parseDate(first) < 360 * 864e5 ? `since ${shortDate(first)}` : "over 12 months"
}

export function Kpis({ o }: { o: Overview }) {
  // Counted from the first day it all rests on records, not on investments held flat.
  const known = o.net_worth.filter(([d]) => !o.net_worth_since || d >= o.net_worth_since)
  const nw = known
  const first = nw[0]?.[1] ?? 0
  const change = (nw[nw.length - 1]?.[1] ?? 0) - first
  const count = (g: string[]) => o.accounts.filter((a) => g.includes(a.group)).length
  const gain = costGain(o)
  return (
    <div className="kpis">
      <a className="kpi" href="#/accounts">
        <span className="label">{o.month.current ? "Net worth" : "Net worth today"}</span>
        <span className="row">
          <span className="value num">{dollars(o.totals.net_worth_cents)}</span>
          <Sparkline points={nw} />
        </span>
        <span className={`sub ${change >= 0 ? "good" : "bad"}`} style={{ fontWeight: 500 }}>
          {signed(change, dollars)} {overWhat(nw, o.today)}
        </span>
      </a>
      <a className="kpi" href="#/accounts">
        <span className="label">{o.month.current ? "Cash" : "Cash today"}</span>
        <span className="value num">{dollars(o.totals.cash_cents)}</span>
        <span className="sub">{accountCount(count(["cash"]))}</span>
      </a>
      <a className="kpi" href="#/investments">
        <span className="label">{o.month.current ? "Investments" : "Investments today"}</span>
        <span className="value num">{dollars(o.totals.invested_cents)}</span>
        {gain ? (
          <span className={`sub ${gain.gain >= 0 ? "good" : "bad"}`} style={{ fontWeight: 500 }}>
            {signed(gain.gain, dollars)} gain · {pct(gain.rate).replace("+", "")}
          </span>
        ) : (
          <span className="sub">{accountCount(count(["investments", "hsa"]))}</span>
        )}
      </a>
      <a className="kpi" href="#/accounts">
        <span className="label">{o.month.current ? "Owed" : "Owed today"}</span>
        <span className="value num">{dollars(o.totals.debt_cents)}</span>
        <span className="sub">{owedAcross(o)}</span>
      </a>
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
  return (
    <section className="card" style={{ flex: "2 1 520px", gap: 12 }}>
      <div className="card-head">
        <div>
          <h2>Net worth</h2>
          <p className="sub">{from && points.length === o.net_worth.length && points.length < 360 ? `Since ${shortDate(from[0])}` : range === "1M" ? "Last month" : range === "3M" ? "Last 3 months" : "Last 12 months"}</p>
        </div>
        <div className="seg" role="group" aria-label="Period">
          {RANGES.map((r) => (
            <button key={r.key} aria-pressed={range === r.key} onClick={() => setRange(r.key)}>
              {r.key}
            </button>
          ))}
        </div>
      </div>
      <AreaChart points={points} label={label} />
      <p className="note">
        {from && o.net_worth_since && from[0] < o.net_worth_since
          ? `Investments are only on record since ${shortDate(o.net_worth_since)}, so before that the line shows them at that day's value. Cash and cards are worked back from transactions`
          : "Cash and card history is worked back from transactions"}
      </p>
    </section>
  )
}

export function MonthCard({ o }: { o: Overview }) {
  const m = o.month
  const cats = byId(o.categories)
  const left = m.income_cents - m.spent_cents
  const title = m.current ? `${m.label.split(" ")[0]} so far` : m.label
  const withLimits = m.by_category.filter((c) => c.limit_cents != null)
  const rows = (withLimits.length ? withLimits : m.by_category).slice(0, 6)
  const max = Math.max(1, ...m.by_category.map((c) => c.spent_cents))
  const monthParam = m.start.slice(0, 7)
  return (
    <section className="card" style={{ flex: "1 1 320px" }}>
      <div className="card-head" style={{ alignItems: "baseline" }}>
        <h2>{title}</h2>
        <a href={`#/spending?month=${monthParam}`} style={{ fontSize: 13 }}>
          Spending
        </a>
      </div>
      <div className="stat3">
        <div>
          <div className="k">Income</div>
          <div className="v num">{dollars(m.income_cents)}</div>
        </div>
        <div>
          <div className="k">Spent</div>
          <div className="v num">{dollars(m.spent_cents)}</div>
        </div>
        <div>
          <div className="k">Left over</div>
          <div className={`v num ${left >= 0 ? "good" : "bad"}`}>{left < 0 ? "−" : ""}{dollars(Math.abs(left))}</div>
        </div>
      </div>
      {m.budget_cents != null && (
        <a className={m.spent_cents > m.budget_cents ? "bad" : undefined} href={`#/spending?month=${monthParam}`} style={{ fontSize: 13 }}>
          {m.spent_cents > m.budget_cents ? `${dollars(m.spent_cents - m.budget_cents)} over` : `${dollars(m.budget_cents - m.spent_cents)} left of`} {m.spent_cents > m.budget_cents ? `your ${dollars(m.budget_cents)} budget` : `${dollars(m.budget_cents)} budget`}
        </a>
      )}
      <div className="meter-list">
        <div className="section-label">{withLimits.length ? "Soft limits" : "Top categories"}</div>
        {rows.length === 0 && <div className="muted" style={{ fontSize: 13 }}>Nothing spent yet this month</div>}
        {rows.map((c) => {
          const cat = c.category_id != null ? cats.get(c.category_id) : undefined
          const limit = c.limit_cents
          const width = limit ? Math.min(100, (c.spent_cents / limit) * 100) : (c.spent_cents / max) * 100
          const over = limit != null && c.spent_cents > limit
          const href = c.category_id != null ? `#/spending/${c.category_id}?month=${monthParam}` : "#/transactions?category=none"
          return (
            <a className="meter" key={c.category_id ?? "none"} href={href}>
              <div className="top">
                <span>
                  <CategoryMark c={cat} fallback="var(--dash)" />
                  {cat?.name ?? "Uncategorized"}
                </span>
                <span className="muted num">
                  <b>{dollars(c.spent_cents)}</b>
                  {limit ? ` of ${dollars(limit)}` : ` · ${c.count} ${c.count === 1 ? "purchase" : "purchases"}`}
                  {over ? ` · ${dollars(c.spent_cents - limit!)} over` : ""}
                </span>
              </div>
              <div className="bar">
                <div style={{ width: `${Math.max(width, 1.5)}%`, background: over ? "#e76624" : limit ? "var(--chart-line)" : cat ? categoryColor(cat) : "#5a5d66" }} />
              </div>
            </a>
          )
        })}
      </div>
    </section>
  )
}

export function InvestmentsCard({ o }: { o: Overview }) {
  const inv = o.investments
  if (!inv) return null
  const total = inv.allocation.reduce((s, a) => s + a.value_cents, 0) || 1
  const gain = costGain(o)
  const symbols = (type: string) =>
    inv.holdings
      .filter((h) => h.type === type && h.symbol)
      .map((h) => h.symbol)
      .slice(0, 3)
      .join(", ")
  const shown = percents(inv.allocation.map((a) => a.value_cents / total))
  const parts = inv.allocation.map((a, i) => ({ ...a, share: a.value_cents / total, percent: shown[i], color: typeColor(a.type) }))
  return (
    <section className="card" style={{ flex: "1 1 320px" }}>
      <div className="card-head" style={{ alignItems: "baseline" }}>
        <h2>Investments</h2>
        <a href="#/investments" style={{ fontSize: 13 }}>
          Holdings
        </a>
      </div>
      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
        <span className="num" style={{ fontSize: 30, fontWeight: 600, letterSpacing: "-0.02em" }}>
          {dollars(o.totals.invested_cents)}
        </span>
        {gain && (
          <span className={gain.gain >= 0 ? "good" : "bad"} style={{ fontSize: 13 }}>
            {signed(gain.gain, dollars)} ({pct(gain.rate)}) on {dollars(gain.cost)} with a known cost
          </span>
        )}
      </div>
      <div className="alloc" role="img" aria-label={`Allocation: ${parts.map((p) => `${securityTypeLabel(p.type)} ${p.percent}%`).join(", ")}`}>
        {parts.map((p) => (
          <div key={p.type} style={{ flex: `${p.share} 1 0`, background: p.color }}>
            {p.share >= 0.08 ? `${p.percent}%` : ""}
          </div>
        ))}
      </div>
      <ul className="legend">
        {parts.map((p) => (
          <li key={p.type}>
            <span className="sw" style={{ background: p.color }} />
            <span className="grow">
              {securityTypeLabel(p.type)} <span className="muted">{securityTypeLabel(p.type) === "Cash" ? "uninvested" : symbols(p.type)}</span>
            </span>
            <span className="num">{dollars(p.value_cents)}</span>
          </li>
        ))}
      </ul>
    </section>
  )
}

export function UpcomingCard({ o }: { o: Overview }) {
  const cats = byId(o.categories)
  return (
    <section className="card" style={{ flex: "1 1 320px", gap: 8 }}>
      <div className="card-head" style={{ alignItems: "baseline" }}>
        <h2>Upcoming</h2>
        <a href="#/recurring" style={{ fontSize: 12 }}>
          Next 30 days · Manage
        </a>
      </div>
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
              <div className={`amt num ${u.amount_cents > 0 ? "good" : ""}`}>{signed(u.amount_cents, money)}</div>
            </li>
          )
        })}
      </ul>
    </section>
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
            <div className="s">Through SimpleFIN or Plaid, then transactions arrive on their own</div>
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
