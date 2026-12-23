import { useEffect, useState } from "react"
import { useLoad } from "../components/load"
import { CategoryMark, categoryLabel } from "../components/CategoryMark"
import { api, type Category, type SpendingCategoryPage, type SpendingPage as Data, type Txn } from "../api"
import { addMonths, categoryColor, dollars, growth, money, monthTitle, signed, toInput, txnDate } from "../format"
import { MonthBars, PendingTag, MonthSwitch, PageHead, Stat, useReturnFocus } from "../components/Bits"
import { CategoryPill } from "../components/Transactions"
import { RowPanel, useOpenRow } from "../components/TxnPanel"
import { Card, FoldCard } from "../components/Fold"
import type { PageProps } from "./types"

/** ?month= in the hash, so reloads and back/forward keep it. */
export function useHashMonth(): [string | undefined, (m: string | undefined) => void] {
  const read = () => new URLSearchParams(location.hash.split("?")[1] ?? "").get("month")?.match(/^\d{4}-\d\d$/)?.[0]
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
    history.replaceState(history.state, "", params.size ? `${path}?${params}` : path)
    // The back arrow from the next page returns to the month you were on.
    window.lumaurelTrail?.record()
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
  const { d, trouble, waiting } = useLoad<Data>(() => api.spending(month), [month, version])
  const [editing, setEditing] = useState<number | null>(null)
  if (!d) return waiting
  const cats = new Map(o.categories.map((c) => [c.id, c]))
  const rows = [...d.rows].sort((a, b) => b.spent_cents - a.spent_cents)
  const used = new Set(rows.map((r) => r.category_id))
  const others = o.categories.filter((c) => c.kind === "expense" && !c.archived && !used.has(c.id))
  const pace = d.month.current ? d.month.day / d.month.days_in_month : null
  const max = Math.max(1, ...rows.map((r) => Math.max(r.spent_cents, r.limit_cents ?? 0)))
  const before = d.previous_same_days_cents ?? d.previous_cents
  const change = before > 0 && fullFrom(addMonths(d.month.key, -1), d.history_from) ? d.total_cents - before : null
  const monthName = monthTitle(d.month.key, o.today)
  const lastMonth = monthTitle(addMonths(d.month.key, -1), o.today)
  const average = usualMonth(d.trend, o.today, d.history_from)
  const [left, past] = [limitsLeft(d.rows), limitsOver(d.rows)]

  return (
    <>
      <PageHead title="Spending">
        <a className="btn-outline" href={`#/spending/year?year=${d.month.key.slice(0, 4)}`}>
          By year
        </a>
        <MonthSwitch monthKey={month ?? d.month.key} label={d.month.label} current={!month || d.month.current} onChange={(k) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)} />
      </PageHead>
      {trouble}
      <div className="kpis">
        <Stat label="Spent" value={dollars(d.total_cents)} sub={d.month.current ? `Since ${txnDate(d.month.start)}` : `Over ${monthName}`} />
        <Stat
          label="Change"
          rate={change == null ? null : growth(d.total_cents, before)}
          value={change == null ? "—" : signed(change, dollars)}
          tone={!change ? undefined : change > 0 ? "bad" : "good"}
          sub={change == null ? "Not enough history yet" : d.month.current ? <span title={`Compared with the same days of ${lastMonth}`}>Since last month</span> : `Since ${lastMonth}`}
        />
        <Stat label="Average" rate={average.rate} rateTone={(average.rate ?? 0) > 0 ? "bad" : "good"} value={dollars(average.cents)} sub={average.months ? `Over the last ${average.months === 1 ? "month" : `${average.months} months`}` : "Not enough history yet"} />
        <Stat label="Last 12 months" value={dollars(d.trend.reduce((s, p) => s + p[1], 0))} sub="" />
      </div>
      <MonthlyBudget d={d} run={run} />
      <Card title="Last 12 months" head={<><span className="muted" style={{ fontSize: 12 }}>
            Pick a month to open it
          </span></>}>
        <MonthBars points={d.trend} selected={d.month.key} onPick={(k) => setMonth(k >= o.today.slice(0, 7) ? undefined : k)} label="Spending by month" />
      </Card>
      <FoldCard id="sp-categories" title="By category" head={<><span className="muted" style={{ fontSize: 12 }}>
            {d.budgeted_cents ? `Limits: ${[left > 0 && `${dollars(left)} left`, past > 0 && `${dollars(past)} over`].filter(Boolean).join(", ") || "all used"} · ` : ""}<a href="#/rules">Autocategorize</a>
          </span></>}>
        {rows.length === 0 && <div className="empty">Nothing spent this month yet</div>}
        <ul className="cat-list">
          {rows.map((r) => {
            const c = r.category_id != null ? cats.get(r.category_id) : undefined
            const over = r.limit_cents != null && r.spent_cents > r.limit_cents
            const href = c ? `#/spending/${c.id}?month=${d.month.key}` : `#/transactions?category=none&show=all&counts=spending&from=${d.month.key}-01&to=${d.month.key}-${d.month.days_in_month}`
            return (
              <li key={r.category_id ?? "none"} className="cat-row has-limit">
                <a className="cat-main" href={href}>
                  <CategoryMark c={c} />
                  <span className="grow">
                    <span className="t">{c?.name ?? "Uncategorized"}</span>
                    <span className="s">
                      {r.count} {r.spent_cents < 0 ? "refund" : "purchase"}{r.count === 1 ? "" : "s"}
                      {r.limit_cents != null && (over ? ` · ${dollars(r.spent_cents - r.limit_cents)} over` : ` · ${dollars(r.limit_cents - r.spent_cents)} left of ${dollars(r.limit_cents)}`)}
                    </span>
                  </span>
                  <span className={`num amt ${over ? "bad" : ""}`}>{r.spent_cents < 0 ? signed(r.spent_cents, money) : money(r.spent_cents)}</span>
                </a>
                <div className="bar wide-bar">
                  <div style={{ width: `${Math.min(100, Math.max(0, (r.spent_cents / (r.limit_cents || max)) * 100))}%`, background: over ? "var(--bad)" : categoryColor(c) }} />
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
      </FoldCard>
      {others.length > 0 && (
        <FoldCard id="sp-nothing" title="Nothing spent yet">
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
        </FoldCard>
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
    <FoldCard id="sp-budget" title="Monthly budget" head={<>{!editing && (
          <button
            className="link-btn small"
            onClick={() => {
              setStart(toInput(budget))
              setEditing(true)
            }}
          >
            {budget == null ? "Set a budget" : "Change"}
          </button>
        )}</>}>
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
    </FoldCard>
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
  const [editing, setEditing] = useState(false)
  const { d, trouble, waiting } = useLoad<SpendingCategoryPage>(() => (income ? api.incomeCategory : api.spendingCategory)(id, month), [id, month, version, income])
  const [open, setOpenId] = useOpenRow(d?.rows)
  if (!d) return waiting
  const c = d.category
  const color = categoryColor(c)
  const average = usualMonth(d.trend, o.today, d.history_from)
  // Opened from Settings → Categories, Back goes there.
  const back = new URLSearchParams(location.hash.split("?")[1] ?? "").get("from") === "categories"
    ? { href: "#/settings/categories", label: "Categories" }
    : { href: `#/${income ? "income" : "spending"}?month=${d.month.key}`, label: income ? "Income" : "Spending" }
  return (
    <>
      <PageHead title={categoryLabel(c)} back={back}>
        <MonthSwitch monthKey={month ?? d.month.key} label={d.month.label} current={!month || d.month.current} onChange={(k) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)} />
      </PageHead>
      {trouble}
      <div className="kpis">
        <Stat label={income ? "Received" : "Spent"} value={dollars(d.spent_cents)} sub={d.month.current ? `Since ${txnDate(d.month.start)}` : `Over ${monthTitle(d.month.key, o.today)}`} />
        <Stat label="Average" value={dollars(average.cents)} sub={average.months ? `Over the last ${average.months === 1 ? "month" : `${average.months} months`}` : "Not enough history yet"} />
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
        <Card title="Last 12 months" style={{ flex: "2 1 480px" }}>
          <MonthBars points={d.trend} selected={d.month.key} onPick={(k) => setMonth(k >= o.today.slice(0, 7) ? undefined : k)} color={color} label={`${c.name} by month`} />
        </Card>
        <FoldCard id="cat-merchants" title={income ? "Who paid" : "Top merchants"} style={{ flex: "1 1 300px" }}>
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
        </FoldCard>
      </div>
      <FoldCard id="cat-transactions" className="tx-card" title={d.rows.length === 1 ? "1 transaction" : `${d.rows.length} transactions`}>
        <table className="tx tx-mini">
          <tbody>
            {d.rows.map((t) => (
              <tr key={t.id} className={t.pending ? "is-pending" : undefined} onClick={() => setOpenId(t.id)}>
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
                <td className={`r num ${elsewhere(t, id) ? "muted" : shown(t) > 0 ? "good" : ""}`} style={{ width: 130 }}>
                  {signed(elsewhere(t, id) ? t.amount_cents : shown(t), money)}
                  {elsewhere(t, id) ? (
                    <div className="raw">Counted in {o.categories.find((x) => x.id === t.category_id)?.name ?? "another category"}</div>
                  ) : (
                    shown(t) !== t.amount_cents && <div className="raw">of {money(Math.abs(t.amount_cents))} (split)</div>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {d.rows.length === 0 && <div className="empty">No {c.name.toLowerCase()} {income ? "income" : "spending"} in {d.month.label}</div>}
      </FoldCard>
      {open && <RowPanel t={open} categories={o.categories} run={run} onClose={() => setOpenId(null)} />}
    </>
  )
}

/** A split shows the part counted in this category. */
const shown = (t: SpendingCategoryPage["rows"][number]) => t.in_category_cents ?? t.amount_cents
/** Filed here too, but its money counts in its main category. */
const elsewhere = (t: Txn, id: number) => t.category_id !== id && !!t.also_category_ids?.includes(id)

/** Whether your history covers a month from its start, so it can be compared with another. */
export const fullFrom = (month: string, from?: string | null) => !from || from.slice(0, 10) <= `${month}-07`

/**
 * The usual full month, and what it was before the latest one, to show where it's heading (Income's cards do the same).
 * The month under way isn't counted, nor one your history (`from`) starts partway through, and months before the first with
 * anything in it are missing history, not zeros.
 */
export function usualMonth(trend: Data["trend"], today: string, from?: string | null) {
  const partial = from && from.slice(8) > "07" ? from.slice(0, 7) : ""
  const full = trend.filter(([m]) => m.slice(0, 7) < today.slice(0, 7) && m.slice(0, 7) !== partial).map((p) => p[1])
  const first = full.findIndex((c) => c !== 0)
  const counted = first < 0 ? [] : full.slice(first)
  const mean = (list: number[]) => list.reduce((s, c) => s + c, 0) / Math.max(1, list.length)
  return { cents: mean(counted), months: counted.length, rate: counted.length > 1 ? growth(mean(counted), mean(counted.slice(0, -1))) : null }
}

/** What's left under the limits you set, category by category (going over one doesn't use up another). */
export function limitsOver(rows: { spent_cents: number; limit_cents: number | null }[]) {
  return rows.reduce((s, r) => s + (r.limit_cents == null ? 0 : Math.max(0, r.spent_cents - r.limit_cents)), 0)
}

export function limitsLeft(rows: { spent_cents: number; limit_cents: number | null }[]) {
  return rows.reduce((s, r) => s + (r.limit_cents == null ? 0 : Math.max(0, r.limit_cents - r.spent_cents)), 0)
}
