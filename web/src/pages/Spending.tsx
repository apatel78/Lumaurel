import { useEffect, useState } from "react"
import { CategoryMark, categoryLabel } from "../components/CategoryMark"
import { api, type Category, type SpendingCategoryPage, type SpendingPage as Data } from "../api"
import { categoryColor, dollars, money, signed, toInput, txnDate } from "../format"
import { Failed, Loading, MonthBars, PendingTag, MonthSwitch, PageHead, Stat, useReturnFocus } from "../components/Bits"
import { CategoryPill } from "../components/Transactions"
import { RowPanel } from "../components/TxnPanel"
import type { PageProps } from "./types"

/** ?month= in the hash, so reloads and back/forward keep it. */
export function useHashMonth(): [string | undefined, (m: string | undefined) => void] {
  const read = () => new URLSearchParams(location.hash.split("?")[1] ?? "").get("month") ?? undefined
  const [m, setM] = useState(read)
  // Tapping the tab again goes back to this month.
  useEffect(() => {
    const changed = () => setM(read())
    window.addEventListener("hashchange", changed)
    return () => window.removeEventListener("hashchange", changed)
  }, [])
  const set = (next: string | undefined) => {
    const [path, query] = location.hash.split("?")
    const params = new URLSearchParams(query)
    if (next) params.set("month", next)
    else params.delete("month")
    history.replaceState(null, "", params.size ? `${path}?${params}` : path)
    setM(next)
  }
  return [m, set]
}

function LimitEditor({ category, month, limit, run, onDone }: { category: Category; month: string; limit: number | null; run: PageProps["run"]; onDone: () => void }) {
  useReturnFocus()
  const [v, setV] = useState(toInput(limit))
  return (
    <form
      className="inline-form"
      onKeyDown={(e) => e.key === "Escape" && onDone()}
      onSubmit={async (e) => {
        e.preventDefault()
        if (await run(api.setLimit(category.id, month, v))) onDone()
      }}
    >
      <span className="input-prefix">
        $<input className="input" autoFocus inputMode="decimal" aria-label={`Monthly limit for ${category.name}`} placeholder="400" value={v} onChange={(e) => setV(e.target.value)} />
      </span>
      <button className="btn-accent">Save</button>
      {limit != null && (
        <button type="button" className="btn-ghost" onClick={async () => (await run(api.setLimit(category.id, month, ""))) && onDone()}>
          Remove
        </button>
      )}
      <button type="button" className="btn-ghost" onClick={onDone}>
        Cancel
      </button>
    </form>
  )
}

export function SpendingPage({ o, version, run }: PageProps) {
  const [month, setMonth] = useHashMonth()
  const [d, setD] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [editing, setEditing] = useState<number | null>(null)
  useEffect(() => {
    api.spending(month).then(setD, (e: Error) => setError(e.message))
  }, [month, version])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const cats = new Map(o.categories.map((c) => [c.id, c]))
  const rows = [...d.rows].sort((a, b) => b.spent_cents - a.spent_cents)
  const used = new Set(rows.map((r) => r.category_id))
  const others = o.categories.filter((c) => c.kind === "expense" && !c.archived && !used.has(c.id))
  const pace = d.month.current ? d.month.day / d.month.days_in_month : null
  const max = Math.max(1, ...rows.map((r) => Math.max(r.spent_cents, r.limit_cents ?? 0)))
  const before = d.previous_same_days_cents ?? d.previous_cents
  const change = d.total_cents - before

  return (
    <>
      <PageHead title="Spending">
        <MonthSwitch monthKey={d.month.key} label={d.month.label} current={d.month.current} onChange={(k) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)} />
      </PageHead>
      <div className="kpis">
        <Stat label={d.month.current ? "Spent so far" : "Spent"} value={dollars(d.total_cents)} sub={`${d.month.label}`} />
        <Stat
          label={d.month.current ? "Last month by now" : "Month before"}
          value={dollars(before)}
          sub={
            <>
              <span className={change > 0 ? "bad" : "good"}>{dollars(Math.abs(change))} {change > 0 ? "more" : "less"} {d.month.current ? "so far this month" : `in ${d.month.label.split(" ")[0]}`}</span>
              {d.month.current && ` · Whole month ${dollars(d.previous_cents)}`}
            </>
          }
        />
        <Stat label="Soft limits" value={d.budgeted_cents ? dollars(d.budgeted_cents) : "None"} sub={d.budgeted_cents ? [limitsLeft(d.rows) > 0 && `${dollars(limitsLeft(d.rows))} left`, limitsOver(d.rows) > 0 && `${dollars(limitsOver(d.rows))} over`].filter(Boolean).join(", ") || "All used" : "Set one on any category below"} />
        <Stat label="Daily average" value={dollars(d.total_cents / Math.max(1, d.month.day))} sub={`over ${d.month.day} days`} />
      </div>
      <MonthlyBudget d={d} run={run} />
      <section className="card">
        <div className="card-head">
          <h2>Last 12 months</h2>
          <span className="muted" style={{ fontSize: 12 }}>
            Pick a month to open it
          </span>
        </div>
        <MonthBars points={d.trend} selected={d.month.key} onPick={(k) => setMonth(k >= o.today.slice(0, 7) ? undefined : k)} label="Spending by month" />
      </section>
      <section className="card">
        <div className="card-head">
          <h2>By category</h2>
          <span className="muted" style={{ fontSize: 12 }}>
            Limits are soft: going over is fine · <a href="#/rules">Autosort</a>
          </span>
        </div>
        {rows.length === 0 && <div className="empty">Nothing spent this month yet</div>}
        <ul className="cat-list">
          {rows.map((r) => {
            const c = r.category_id != null ? cats.get(r.category_id) : undefined
            const over = r.limit_cents != null && r.spent_cents > r.limit_cents
            const href = c ? `#/spending/${c.id}?month=${d.month.key}` : "#/transactions?category=none"
            return (
              <li key={r.category_id ?? "none"} className="cat-row has-limit">
                <a className="cat-main" href={href}>
                  <CategoryMark c={c} />
                  <span className="grow">
                    <span className="t">{c?.name ?? "Uncategorized"}</span>
                    <span className="s">
                      {r.count} purchase{r.count === 1 ? "" : "s"}
                      {r.limit_cents != null && (over ? ` · ${dollars(r.spent_cents - r.limit_cents)} over` : ` · ${dollars(r.limit_cents - r.spent_cents)} left of ${dollars(r.limit_cents)}`)}
                    </span>
                  </span>
                  <span className={`num amt ${over ? "bad" : ""}`}>{money(r.spent_cents)}</span>
                </a>
                <div className="bar wide-bar">
                  <div style={{ width: `${(r.spent_cents / (r.limit_cents ?? max)) * 100 > 100 ? 100 : (r.spent_cents / (r.limit_cents ?? max)) * 100}%`, background: over ? "var(--bad)" : categoryColor(c) }} />
                  {r.limit_cents != null && pace != null && <span className="pace" style={{ left: `${pace * 100}%` }} title="Where you'd be at an even pace" />}
                </div>
                {c &&
                  (editing === c.id ? (
                    <LimitEditor category={c} month={d.month.key} limit={r.limit_cents} run={run} onDone={() => setEditing(null)} />
                  ) : (
                    <button className="link-btn small limit-btn" onClick={() => setEditing(c.id)}>
                      {r.limit_cents != null ? "Change limit" : "Set a limit"}
                    </button>
                  ))}
              </li>
            )
          })}
        </ul>
      </section>
      {others.length > 0 && (
        <section className="card">
          <h2>Nothing spent yet</h2>
          <ul className="chip-list">
            {others.map((c) =>
              editing === c.id ? (
                <li key={c.id} style={{ flexBasis: "100%" }}>
                  <LimitEditor category={c} month={d.month.key} limit={null} run={run} onDone={() => setEditing(null)} />
                </li>
              ) : (
                <li key={c.id}>
                  <button className="pill" onClick={() => setEditing(c.id)} title="Set a limit">
                    <CategoryMark c={c} />
                    {c.name}
                  </button>
                </li>
              ),
            )}
          </ul>
        </section>
      )}
    </>
  )
}

/** One amount for the whole month, and what's safe to spend each remaining day. */
function MonthlyBudget({ d, run }: { d: Data; run: PageProps["run"] }) {
  const [editing, setEditing] = useState(false)
  const [start, setStart] = useState("")
  const budget = d.budget_cents
  const left = budget == null ? 0 : budget - d.total_cents
  const due = d.bills_due_cents ?? 0
  // Today counts as a day you can still spend on.
  const days = d.month.days_in_month - d.month.day + 1
  const save = async (value: string) => (await run(api.setBudget(d.month.key, value))) && setEditing(false)
  return (
    <section className="card">
      <div className="card-head">
        <h2>Monthly budget</h2>
        {!editing && (
          <button
            className="link-btn small"
            onClick={() => {
              setStart(toInput(budget))
              setEditing(true)
            }}
          >
            {budget == null ? "Set a budget" : "Change"}
          </button>
        )}
      </div>
      {editing ? (
        <BudgetForm start={start} removable={budget != null} onSave={save} onCancel={() => setEditing(false)} />
      ) : budget == null ? (
        <span className="muted" style={{ fontSize: 13 }}>
          One number for everything you spend in a month
        </span>
      ) : (
        <>
          <span style={{ fontSize: 14 }}>
            <b className={`num ${left < 0 ? "bad" : "good"}`}>{dollars(Math.abs(left))}</b> {left < 0 ? "over your" : "left of"} {dollars(budget)}{left < 0 ? " budget" : ""}
            {d.month.current && left > 0 && due > 0 && ` · ${dollars(due)} of bills still due`}
            {d.month.current && left - due > 0 && ` · Safe to spend ${dollars((left - due) / Math.max(1, days))} a day`}
          </span>
          <div className="bar">
            <div style={{ width: `${Math.min(100, Math.max(1.5, (d.total_cents / budget) * 100))}%`, background: left < 0 ? "var(--bad)" : "var(--chart-line)" }} />
          </div>
        </>
      )}
    </section>
  )
}

function BudgetForm({ start, removable, onSave, onCancel }: { start: string; removable: boolean; onSave: (value: string) => void; onCancel: () => void }) {
  useReturnFocus()
  const [v, setV] = useState(start)
  return (
    <form
      className="inline-form"
      onKeyDown={(e) => e.key === "Escape" && onCancel()}
      onSubmit={(e) => {
        e.preventDefault()
        onSave(v)
      }}
    >
      <span className="input-prefix">
        $<input className="input" autoFocus inputMode="decimal" aria-label="Monthly budget" placeholder="3000" value={v} onChange={(e) => setV(e.target.value)} />
      </span>
      <button className="btn-accent">Save</button>
      {removable && (
        <button type="button" className="btn-ghost" onClick={() => onSave("")}>
          Remove
        </button>
      )}
      <button type="button" className="btn-ghost" onClick={onCancel}>
        Cancel
      </button>
    </form>
  )
}

/** One category's month: a spending category, or (kind "income") an income one. */
export function CategoryDetail({ id, o, version, run, kind }: PageProps & { id: number; kind: "expense" | "income" }) {
  const income = kind === "income"
  const [month, setMonth] = useHashMonth()
  const [d, setD] = useState<SpendingCategoryPage | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [editing, setEditing] = useState(false)
  const [openId, setOpenId] = useState<string | null>(null)
  useEffect(() => {
    const load = income ? api.incomeCategory : api.spendingCategory
    load(id, month).then(setD, (e: Error) => setError(e.message))
  }, [id, month, version, income])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const c = d.category
  const color = categoryColor(c)
  // Months before the first one with anything in it are missing history, not zeros.
  const before = d.trend.slice(0, -1)
  const first = before.findIndex((p) => p[1] !== 0)
  const counted = first < 0 ? [] : before.slice(first)
  const avg = counted.reduce((s, p) => s + p[1], 0) / Math.max(1, counted.length)
  // Opened from Settings → Categories, Back goes there.
  const back = new URLSearchParams(location.hash.split("?")[1] ?? "").get("from") === "categories"
    ? { href: "#/settings/categories", label: "Categories" }
    : { href: `#/${income ? "income" : "spending"}?month=${d.month.key}`, label: income ? "Income" : "Spending" }
  return (
    <>
      <PageHead title={categoryLabel(c)} back={back}>
        <MonthSwitch monthKey={d.month.key} label={d.month.label} current={d.month.current} onChange={(k) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)} />
      </PageHead>
      <div className="kpis">
        <Stat label={income ? "Received" : "Spent"} value={dollars(d.spent_cents)} sub={d.month.label} />
        <Stat label="Monthly average" value={dollars(avg)} sub={counted.length ? `Previous ${counted.length} month${counted.length === 1 ? "" : "s"}` : "No earlier months"} />
        {income ? (
          <Stat label="Last 12 months" value={dollars(d.trend.reduce((sum, p) => sum + p[1], 0))} />
        ) : (
          <div className="kpi">
            <span className="label">Soft limit</span>
            {editing ? (
              <LimitEditor category={c} month={d.month.key} limit={d.limit_cents} run={run} onDone={() => setEditing(false)} />
            ) : (
              <>
                <span className="value num">{d.limit_cents != null ? dollars(d.limit_cents) : "None"}</span>
                <button className="link-btn small" onClick={() => setEditing(true)}>
                  {d.limit_cents != null ? "Change" : "Set a limit"}
                </button>
              </>
            )}
          </div>
        )}
      </div>
      <div className="row">
        <section className="card" style={{ flex: "2 1 480px" }}>
          <h2>Last 12 months</h2>
          <MonthBars points={d.trend} selected={d.month.key} onPick={(k) => setMonth(k >= o.today.slice(0, 7) ? undefined : k)} color={color} label={`${c.name} by month`} />
        </section>
        <section className="card" style={{ flex: "1 1 300px" }}>
          <h2>{income ? "Who paid" : "Top merchants"}</h2>
          {d.merchants.length === 0 && <div className="muted">None this month</div>}
          <ul className="legend">
            {d.merchants.slice(0, 8).map((m) => (
              <li key={m.payee}>
                <span className="grow">
                  {m.name} <span className="muted">· {m.count}</span>
                </span>
                <span className="num">{money(m.spent_cents)}</span>
              </li>
            ))}
          </ul>
        </section>
      </div>
      <section className="tx-card">
        <div className="tx-head">
          <h2>{d.rows.length === 1 ? "1 transaction" : `${d.rows.length} transactions`}</h2>
        </div>
        <table className="tx tx-mini">
          <tbody>
            {d.rows.map((t) => (
              <tr key={t.id} onClick={() => setOpenId(t.id)}>
                <td className="muted" style={{ width: 80 }}>
                  {txnDate(t.date)}
                </td>
                <td>
                  <div className="merchant">
                    <button className="link-btn">{t.title}</button>
                    <PendingTag pending={t.pending} />
                  </div>
                  <div className="raw">{t.account}</div>
                </td>
                <td style={{ width: 200 }}>
                  <CategoryPill t={t} cats={o.categories} />
                </td>
                <td className={`r num ${shown(t) > 0 ? "good" : ""}`} style={{ width: 130 }}>
                  {signed(shown(t), money)}
                  {shown(t) !== t.amount_cents && <div className="raw">of {money(Math.abs(t.amount_cents))} (split)</div>}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {d.rows.length === 0 && <div className="empty">No {c.name.toLowerCase()} {income ? "income" : "spending"} in {d.month.label}</div>}
      </section>
      {d.rows.some((t) => t.id === openId) && <RowPanel t={d.rows.find((t) => t.id === openId)!} categories={o.categories} run={run} onClose={() => setOpenId(null)} />}
    </>
  )
}

/** A split shows the part counted in this category. */
const shown = (t: SpendingCategoryPage["rows"][number]) => t.in_category_cents ?? t.amount_cents

/** What's left under the limits you set, category by category (going over one doesn't use up another). */
export function limitsOver(rows: { spent_cents: number; limit_cents: number | null }[]) {
  return rows.reduce((s, r) => s + (r.limit_cents == null ? 0 : Math.max(0, r.spent_cents - r.limit_cents)), 0)
}

export function limitsLeft(rows: { spent_cents: number; limit_cents: number | null }[]) {
  return rows.reduce((s, r) => s + (r.limit_cents == null ? 0 : Math.max(0, r.limit_cents - r.spent_cents)), 0)
}
