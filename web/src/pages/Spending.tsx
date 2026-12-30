import { usePhone } from "../components/Phone"
import { RowMenu } from "../components/Popover"
import { Fragment, useEffect, useState, type ReactNode } from "react"
import { useLoad } from "../components/load"
import { CategoryMark, categoryLabel } from "../components/CategoryMark"
import { api, type Category, type SpendingCategoryPage, type SpendingPage as Data, type Txn } from "../api"
import { addMonths, categoryColor, money, growth, monthTitle, signed, toInput, txnDate } from "../format"
import { MonthBars, MonthSwitch, PageHead, SpendBar, Stat, useReturnFocus } from "../components/Bits"
import { CategoryRows, NestedRows, OwnRow } from "../components/CategoryRows"
import { TxnTable } from "../components/TxnTable"
import { alsoIn, childrenOf, hiddenText, listed, nest, parentsOf } from "../categories"
import { BestCards, CategoryCards } from "../components/Rewards"
import { CategoryHider } from "../components/FilterMenu"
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
        $<input className="input" autoFocus inputMode="decimal" aria-label={`Monthly limit for ${category.name}`} placeholder="400" value={v} onFocus={(e) => e.target.select()} onChange={(e) => setV(e.target.value)} />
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

const HIDDEN_KEY = "lumaurel-spending-hidden"
/** The categories left out of the Spending page, remembered on this device. */
function useHidden(cats: Category[]): [string[], (hidden: string[]) => void] {
  const [hidden, setHidden] = useState<string[]>(() => {
    try {
      const v = JSON.parse(localStorage.getItem(HIDDEN_KEY) || "[]")
      return Array.isArray(v) ? v.map(String) : []
    } catch {
      return []
    }
  })
  const save = (next: string[]) => {
    localStorage.setItem(HIDDEN_KEY, JSON.stringify(next))
    setHidden(next)
  }
  // One deleted since isn't left out of anything.
  return [hidden.filter((h) => h === "none" || cats.some((c) => String(c.id) === h)), save]
}

export function SpendingPage({ o, version, run }: PageProps) {
  const phone = usePhone()
  const [choosing, setChoosing] = useState(false)
  const [month, setMonth] = useHashMonth()
  const spendingCats = o.categories.filter((c) => c.kind === "expense")
  const [hidden, setHidden] = useHidden(spendingCats)
  const { d, trouble, waiting } = useLoad<Data>(() => api.spending(month, hidden.join(",")), [month, version, hidden.join()])
  const [editing, setEditing] = useState<string | null>(null)
  if (!d) return waiting
  const cats = new Map(o.categories.map((c) => [c.id, c]))
  const rows = [...d.rows].sort((a, b) => b.spent_cents - a.spent_cents)
  const used = new Set(rows.map((r) => r.category_id))
  const others = o.categories.filter((c) => c.kind === "expense" && !c.archived && !used.has(c.id) && !hidden.includes(String(c.id)))
  const pace = d.month.current ? d.month.day / d.month.days_in_month : null
  const max = Math.max(1, ...rows.map((r) => Math.max(r.spent_cents, r.limit_cents ?? 0)))
  const before = d.previous_same_days_cents ?? d.previous_cents
  const change = before > 0 && fullFrom(addMonths(d.month.key, -1), d.history_from) ? d.total_cents - before : null
  const monthName = monthTitle(d.month.key, o.today)
  const lastMonth = monthTitle(addMonths(d.month.key, -1), o.today)
  const average = usualMonth(d.trend, o.today, d.history_from)

  const listOf = (category: string) => `#/transactions?category=${category}&show=all&counts=spending&from=${d.month.key}-01&to=${d.month.key}-${d.month.days_in_month}`
  // One under two parents is drawn in both, so what's being edited is known by its place.
  const line = (r: Data["rows"][number], parent?: number, more?: ReactNode) => {
    const key = `${parent ?? ""}-${r.category_id ?? "none"}`
    const c = r.category_id != null ? cats.get(r.category_id) : undefined
    // A limit is for all of it, with anything left out here.
    const toLimit = r.limit_spent_cents ?? r.spent_cents
    const over = r.limit_cents != null && toLimit > r.limit_cents
    const href = c ? `#/spending/${c.id}?month=${d.month.key}` : listOf("none")
    return (
      <li key={key} className={`cat-row has-limit${parent != null ? " sub" : more ? " group" : ""}`}>
        <a className="cat-main" href={href}>
          <CategoryMark c={c} />
          <span className="grow">
            <span className="t">{c?.name ?? "Uncategorized"}</span>
            <span className="s">
              {r.count} {r.spent_cents < 0 ? "transaction" : "purchase"}{r.count === 1 ? "" : "s"}
              {r.limit_cents != null && (over ? ` · ${money(toLimit - r.limit_cents)} over` : ` · ${money(r.limit_cents - toLimit)} left of ${money(r.limit_cents)}`)}
              {r.limit_cents != null && toLimit !== r.spent_cents && " with what's left out"}
              {parent != null && alsoIn(c, parent, o.categories)}
            </span>
          </span>
          <span className={`num amt ${over ? "bad" : ""}`}>{r.spent_cents < 0 ? signed(r.spent_cents) : money(r.spent_cents)}</span>
        </a>
        <SpendBar spent={r.spent_cents} limit={r.limit_cents} max={max} color={categoryColor(c)} pace={pace} over={over} />
        {more}
        {c &&
          (editing === key ? (
            <LimitEditor category={c} month={d.month.key} limit={r.limit_cents} run={run} onDone={() => setEditing(null)} />
          ) : (
            <button className="link-btn small limit-btn" data-return={`limit-${key}`} aria-label={`${r.limit_cents != null ? "Change limit" : "Set a limit"} for ${c.name}`} onClick={() => setEditing(key)}>
              {r.limit_cents != null ? "Change limit" : "Set a limit"}
            </button>
          ))}
      </li>
    )
  }

  const months = (
    <Card title="Last 12 months" head={<><span className="muted" style={{ fontSize: 12 }}>
          Pick a month to open it
        </span></>}>
      <MonthBars points={d.trend} selected={d.month.key} onPick={(k) => setMonth(k >= o.today.slice(0, 7) ? undefined : k)} label="Spending by month" />
    </Card>
  )

  return (
    <>
      <PageHead title="Spending">
        {!phone && <CategoryHider cats={spendingCats} hidden={hidden} onChange={setHidden} />}
        <a className="btn-outline wide-only" href={`#/spending/year?year=${d.month.key.slice(0, 4)}`}>
          By year
        </a>
        <MonthSwitch monthKey={month ?? d.month.key} label={d.month.label} current={!month || d.month.current} onChange={(k) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)} />
        {phone && (
          <RowMenu
            label="More for Spending"
            items={[
              { label: "By year", onPick: () => (location.hash = `#/spending/year?year=${d.month.key.slice(0, 4)}`) },
              { label: "Choose categories", onPick: () => setChoosing(true) },
            ]}
          />
        )}
      </PageHead>
      {trouble}
      {phone && (choosing || hidden.length > 0) && <CategoryHider cats={spendingCats} hidden={hidden} onChange={setHidden} />}
      <div className="kpis">
        <Stat label="Spent" value={money(d.total_cents)} sub={`${d.month.current ? `Since ${txnDate(d.month.start)}` : `Over ${monthName}`}${hidden.length ? ` · Without ${hiddenText(hidden, spendingCats)}` : ""}`} />
        <Stat
          label="Change"
          rate={change == null ? null : growth(d.total_cents, before)}
          value={change == null ? "—" : signed(change)}
          tone={!change ? undefined : change > 0 ? "bad" : "good"}
          sub={change == null ? "Not enough history yet" : d.month.current ? <span title={`Compared with the same days of ${lastMonth}`}>Since last month</span> : `Since ${lastMonth}`}
        />
        <Stat label="Average" rateTitle="Compared with your average a month ago" rate={average.rate} rateTone={(average.rate ?? 0) > 0 ? "bad" : "good"} value={money(average.cents)} sub={average.months ? `Over the last ${average.months === 1 ? "month" : `${average.months} months`}` : "Not enough history yet"} />
        <Stat label="Last 12 months" value={money(d.trend.reduce((s, p) => s + p[1], 0))} sub="" />
      </div>
      {(!phone || d.budget_cents != null) && <MonthlyBudget d={d} run={run} />}
      {!phone && months}
      <FoldCard id="sp-categories" title="By category" head={<><span className="muted" style={{ fontSize: 12 }}>
            {limitsLine(d.rows)}<a href="#/rules">Autocategorize</a>
          </span></>}>
        {rows.length === 0 && <div className="empty">{hidden.length ? "Nothing spent in the categories shown" : d.month.current ? "Nothing spent this month yet" : `Nothing spent in ${monthName}`}</div>}
        <NestedRows
          rows={nest(rows, o.categories)}
          cats={o.categories}
          line={line}
          own={(r) => <OwnRow cents={r.own_cents ?? 0} count={r.own_count ?? 0} one="purchase" href={listOf(`${r.category_id}x`)} />}
        />
      </FoldCard>
      <BestCards o={o} version={version} />
      {phone && months}
      {phone && d.budget_cents == null && <MonthlyBudget d={d} run={run} />}
      {others.length > 0 && (
        <FoldCard id="sp-nothing" title={d.month.current ? "Nothing spent yet" : "Nothing spent"}>
          <ul className="chip-list">
            {others.map((c) =>
              editing === `-${c.id}` ? (
                <li key={c.id} style={{ flexBasis: "100%" }}>
                  <LimitEditor category={c} month={d.month.key} limit={null} run={run} onDone={() => setEditing(null)} />
                </li>
              ) : (
                <li key={c.id}>
                  <button className="pill" data-return={`limit--${c.id}`} aria-label={`${c.name}: set a limit`} onClick={() => setEditing(`-${c.id}`)} title="Set a limit">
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
  const spent = d.budget_spent_cents ?? d.total_cents
  const left = budget == null ? 0 : budget - spent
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
            <b className={`num ${left < 0 ? "bad" : "good"}`}>{money(Math.abs(left))}</b> {left < 0 ? "over your" : "left of"} {money(budget)}{left < 0 ? " budget" : ""}
            {spent !== d.total_cents && " · Counts every category"}
            {d.month.current && left > 0 && due > 0 && ` · ${money(due)} of bills still due`}
            {d.month.current && left - due > 0 && ` · Safe to spend ${money((left - due) / Math.max(1, days))} a day`}
          </span>
          <div className="bar">
            <div style={{ width: `${Math.min(100, Math.max(1.5, (spent / budget) * 100))}%`, background: left < 0 ? "var(--bad)" : "var(--chart-line)" }} />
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
        $<input className="input" autoFocus inputMode="decimal" aria-label="Monthly budget" placeholder="3000" value={v} onFocus={(e) => e.target.select()} onChange={(e) => setV(e.target.value)} />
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
  const page = income ? "income" : "spending"
  const under = childrenOf(id, o.categories)
  const family = new Set([id, ...under.map((x) => x.id)])
  const parents = parentsOf(c, o.categories)
  const ownList = `#/transactions?category=${id}x&show=all&counts=${page}&from=${d.month.key}-01&to=${d.month.key}-${d.month.days_in_month}`
  const over = d.limit_cents != null && d.spent_cents > d.limit_cents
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
      {parents.length > 0 && (
        <p className="hint">
          Part of{" "}
          {parents.map((p, i) => (
            <Fragment key={p.id}>
              {i > 0 && ", "}
              <a href={`#/${page}/${p.id}?month=${d.month.key}`}>{p.name}</a>
            </Fragment>
          ))}
        </p>
      )}
      <div className="kpis">
        <Stat label={income ? "Received" : "Spent"} value={money(d.spent_cents)} sub={d.month.current ? `Since ${txnDate(d.month.start)}` : `Over ${monthTitle(d.month.key, o.today)}`} />
        <Stat label="Average" value={money(average.cents)} sub={average.months ? `Over the last ${average.months === 1 ? "month" : `${average.months} months`}` : "Not enough history yet"} />
        {income ? (
          <Stat label="Last 12 months" value={money(d.trend.reduce((sum, p) => sum + p[1], 0))} />
        ) : (
          <div className="kpi">
            <span className="label">Soft limit</span>
            {editing ? (
              <LimitEditor category={c} month={d.month.key} limit={d.limit_cents} run={run} onDone={() => setEditing(false)} />
            ) : (
              <>
                <span className="value num">{d.limit_cents != null ? money(d.limit_cents) : "None"}</span>
                <span className="limit-sub">
                  {d.limit_cents != null && (
                    <span className={over ? "num bad" : "num muted"}>{over ? `${money(d.spent_cents - d.limit_cents)} over` : `${money(d.limit_cents - d.spent_cents)} left`}</span>
                  )}
                  <button className="link-btn small" onClick={() => setEditing(true)}>
                    {d.limit_cents != null ? "Change" : "Set a limit"}
                  </button>
                </span>
                {under.length > 0 && <span className="sub">Includes {listed(under.map((x) => x.name))}</span>}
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
      {under.length > 0 && (
        <FoldCard id="cat-children" title="Subcategories">
          <CategoryRows
            rows={[...(d.children ?? [])].sort((a, b) => b.spent_cents - a.spent_cents).map((r) => ({ row: { ...r, total_cents: r.spent_cents }, under: [] }))}
            cats={o.categories}
            parent={id}
            one={income ? "deposit" : "purchase"}
            alone={() => ownList}
            href={(x) => `#/${page}/${x}?month=${d.month.key}`}
          />
          {!!d.own_cents && (
            <ul className="cat-list flat">
              <OwnRow cents={d.own_cents} count={d.own_count ?? 0} one={income ? "deposit" : "purchase"} href={ownList} />
            </ul>
          )}
        </FoldCard>
      )}
      {!income && <CategoryCards category={c} version={version} />}
      <FoldCard id="cat-transactions" className="tx-card" title={d.rows.length === 1 ? "1 transaction" : `${d.rows.length} transactions`}>
        <TxnTable
          rows={d.rows}
          cats={o.categories}
          onOpen={setOpenId}
          under={(t) => <div className="raw">{t.account}</div>}
          where={(t) => t.account}
          about={id}
          amount={(t) =>
            elsewhere(t, family)
              ? { tone: "muted", text: <>{signed(t.amount_cents)}<div className="raw">Counted in {o.categories.find((x) => x.id === t.category_id)?.name ?? "another category"}</div></> }
              : { tone: shown(t) > 0 ? "good" : "", text: <>{signed(shown(t))}{shown(t) !== t.amount_cents && <div className="raw">of {money(Math.abs(t.amount_cents))} (split)</div>}</> }
          }
        />
        {d.rows.length === 0 && <div className="empty">No {c.name.toLowerCase()} {income ? "income" : "spending"} in {d.month.label}</div>}
      </FoldCard>
      {open && <RowPanel t={open} categories={o.categories} run={run} onClose={() => setOpenId(null)} />}
    </>
  )
}

/** A split shows the part counted in this category. */
const shown = (t: SpendingCategoryPage["rows"][number]) => t.in_category_cents ?? t.amount_cents
/** Filed here too, but its money counts in its main category. */
const elsewhere = (t: Txn & { in_category_cents?: number }, family: Set<number>) => !t.in_category_cents && !family.has(t.category_id ?? 0) && !!t.also_category_ids?.some((x) => family.has(x))

/** Whether your history covers a month from its start, so it can be compared with another. */
export const fullFrom = (month: string, from?: string | null) => !from || from.slice(0, 10) <= `${month}-07`

/**
 * The usual full month, and what it was before the latest one, to show where it's heading (Income's cards do the same).
 * The month under way isn't counted, nor one your history (`from`) starts partway through. After that, a month with nothing in
 * it is a real zero; only when nothing says where history starts is the first month with anything in it taken for the start.
 */
export function usualMonth(trend: Data["trend"], today: string, from?: string | null) {
  const full = trend.filter(([m]) => m.slice(0, 7) < today.slice(0, 7) && (!from || fullFrom(m.slice(0, 7), from))).map((p) => p[1])
  const first = from && full.some((c) => c !== 0) ? 0 : full.findIndex((c) => c !== 0)
  const counted = first < 0 ? [] : full.slice(first)
  const mean = (list: number[]) => list.reduce((s, c) => s + c, 0) / Math.max(1, list.length)
  return { cents: mean(counted), months: counted.length, rate: counted.length > 1 ? growth(mean(counted), mean(counted.slice(0, -1))) : null }
}

/** "1 of 5 limits over · ". Limits aren't added up: one category's money can count toward several. */
export function limitsLine(rows: { spent_cents: number; limit_spent_cents?: number; limit_cents: number | null }[]) {
  const set = rows.filter((r) => r.limit_cents != null)
  const over = set.filter((r) => (r.limit_spent_cents ?? r.spent_cents) > r.limit_cents!).length
  return set.length ? `${over || "None"} of ${set.length} limit${set.length === 1 ? "" : "s"} over · ` : ""
}
