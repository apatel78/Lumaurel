import { useMemo, useState } from "react"
import { CategoryMark } from "./CategoryMark"
import type { Category, Overview } from "../api"
import { ALLOCATION_COLORS, categoryColor, compact, dollars, money, parseDate, pct, securityTypeLabel, signed } from "../format"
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

export function Kpis({ o }: { o: Overview }) {
  const nw = o.net_worth
  const first = nw[0]?.[1] ?? 0
  const change = (nw[nw.length - 1]?.[1] ?? 0) - first
  const count = (g: string[]) => o.accounts.filter((a) => g.includes(a.group)).length
  const gain = costGain(o)
  return (
    <div className="kpis">
      <a className="kpi" href="#/accounts">
        <span className="label">Net worth</span>
        <span className="row">
          <span className="value num">{dollars(o.totals.net_worth_cents)}</span>
          <Sparkline points={nw} />
        </span>
        <span className={`sub ${change >= 0 ? "good" : "bad"}`} style={{ fontWeight: 500 }}>
          {signed(change, dollars)} over 12 months
        </span>
      </a>
      <a className="kpi" href="#/accounts">
        <span className="label">Cash</span>
        <span className="value num">{dollars(o.totals.cash_cents)}</span>
        <span className="sub">{count(["cash"])} accounts</span>
      </a>
      <a className="kpi" href="#/investments">
        <span className="label">Investments</span>
        <span className="value num">{dollars(o.totals.invested_cents)}</span>
        {gain ? (
          <span className={`sub ${gain.gain >= 0 ? "good" : "bad"}`} style={{ fontWeight: 500 }}>
            {signed(gain.gain, dollars)} gain · {pct(gain.rate).replace("+", "")}
          </span>
        ) : (
          <span className="sub">{count(["investments", "hsa"])} accounts</span>
        )}
      </a>
      <a className="kpi" href="#/accounts">
        <span className="label">Owed</span>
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
  const label = from && to ? `Net worth went from ${compact(from[1])} to ${compact(to[1])}` : "Net worth"
  return (
    <section className="card" style={{ flex: "2 1 520px", gap: 12 }}>
      <div className="card-head">
        <div>
          <h2>Net worth</h2>
          <p className="sub">{range === "1M" ? "Last month" : range === "3M" ? "Last 3 months" : "Last 12 months"}</p>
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
      <p className="note">Cash and card history is worked back from transactions; investment history fills in as daily syncs run</p>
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
  const parts = inv.allocation.map((a, i) => ({ ...a, share: a.value_cents / total, color: ALLOCATION_COLORS[i % ALLOCATION_COLORS.length] }))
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
      <div className="alloc" role="img" aria-label={`Allocation: ${parts.map((p) => `${securityTypeLabel(p.type)} ${Math.round(p.share * 100)}%`).join(", ")}`}>
        {parts.map((p) => (
          <div key={p.type} style={{ flex: `${p.share} 1 0`, background: p.color }}>
            {p.share >= 0.08 ? `${Math.round(p.share * 100)}%` : ""}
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
                  {cat?.name ?? "Uncategorized"} · {u.confirmed ? "scheduled" : <a href="#/recurring">not confirmed</a>}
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
