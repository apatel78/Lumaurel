import { useState } from "react"
import { useLoad } from "../components/load"
import { api, type IncomePage as Data, type IncomeSource, type IncomeYear } from "../api"
import { dollars, longDate, money, monthTitle, signed, txnDate, within } from "../format"
import { CategoryMark } from "../components/CategoryMark"
import { INext, IPrev } from "../components/Icons"
import { MonthBars, MonthSwitch, PageHead, Stat, useReturnFocus } from "../components/Bits"
import { useHashMonth } from "./Spending"
import { Card, FoldCard } from "../components/Fold"
import { confirmDialog } from "../confirm"
import type { PageProps } from "./types"

const BUCKET_COLORS: Record<string, string> = { paychecks: "#53c556", interest: "#338ced", dividends: "#d28e05", other: "#9887ef" }

function Source({ s, o, run }: { s: IncomeSource; o: PageProps["o"]; run: PageProps["run"] }) {
  const incomeCats = o.categories.filter((c) => c.kind === "income")
  const [cat, setCat] = useState<number | null>(s.category_id ?? incomeCats[0]?.id ?? null)
  const catName = o.categories.find((c) => c.id === s.category_id)?.name
  // Its category was deleted, so its deposits have nothing to be tagged with.
  const lost = s.status === "confirmed" && !catName
  const ask = `Remove ${s.name}?\n\nIts deposits stay, but they stop being tagged from here, and it won't be suggested again. You can add it back.`
  const remove = (
    <button className="btn-ghost bad" aria-label={`Remove ${s.name}`} onClick={async () => (await confirmDialog(ask, { confirm: "Remove" })) && run(api.removePayer(s.id))}>
      Remove
    </button>
  )
  return (
    <li className="rec">
      <span className="dot" style={{ background: s.status === "confirmed" ? "var(--good)" : s.status === "dismissed" ? "var(--faint)" : "var(--accent)" }} />
      <div className="grow">
        <div className="t">{s.name}</div>
        <div className="s">
          {s.cadence === "irregular" && s.deposit_count < 3 ? "Timing not clear yet" : s.cadence_label} · About {money(s.typical_cents)} · {s.deposit_count} deposit{s.deposit_count === 1 ? "" : "s"} · Last {within(longDate(s.last_seen))}
          {s.status === "confirmed" && catName && ` · Tagged ${catName}`}
          {lost && " · Needs a category"}
        </div>
      </div>
      {s.status === "suggested" || lost ? (
        <div className="btn-row">
          <select className="select" aria-label={`Category for ${s.name}`} value={cat ?? ""} onChange={(e) => setCat(Number(e.target.value))}>
            {incomeCats.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
          <button className="btn-accent" onClick={() => run(api.confirmIncome(s.id, cat))}>
            {lost ? "Save" : "Confirm"}
          </button>
          {remove}
        </div>
      ) : (
        <div className="btn-row">
          <span className={`pill ${s.status === "dismissed" ? "muted" : ""}`}>{s.status === "confirmed" ? "Confirmed" : "Dismissed"}</span>
          {remove}
        </div>
      )}
    </li>
  )
}

/** Adds someone who has paid you: picked from your deposits, so it matches what the bank calls them. */
function PayerForm({ payers, o, run, onDone }: { payers: Data["payers"]; o: PageProps["o"]; run: PageProps["run"]; onDone: () => void }) {
  useReturnFocus()
  const cats = o.categories.filter((c) => c.kind === "income" && !c.archived)
  const [payee, setPayee] = useState(payers[0]?.payee ?? "")
  const [name, setName] = useState("")
  const [cat, setCat] = useState<number | null>(cats[0]?.id ?? null)
  const picked = payers.find((p) => p.payee === payee)
  if (!payers.length)
    return (
      <div className="empty">
        Everyone who has paid into your checking and savings is already listed{" "}
        <button className="link-btn" onClick={onDone}>
          Close
        </button>
      </div>
    )
  return (
    <form
      className="form-grid"
      onKeyDown={(e) => e.key === "Escape" && onDone()}
      onSubmit={async (e) => {
        e.preventDefault()
        if (await run(api.addPayer({ payee, name, category_id: cat }))) onDone()
      }}
    >
      <label>
        Who paid you
        <select className="select" autoFocus value={payee} onChange={(e) => setPayee(e.target.value)}>
          {payers.map((p) => (
            <option key={p.payee} value={p.payee}>
              {p.name} ({p.count} deposit{p.count === 1 ? "" : "s"})
            </option>
          ))}
        </select>
      </label>
      <label>
        <span>
          Your name for them <span className="muted">(optional)</span>
        </span>
        <input className="input" maxLength={100} placeholder={picked?.name} value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      <label>
        Category
        <select className="select" value={cat ?? ""} onChange={(e) => setCat(Number(e.target.value))}>
          {cats.map((c) => (
            <option key={c.id} value={c.id}>
              {c.name}
            </option>
          ))}
        </select>
      </label>
      <div className="btn-row wide">
        <button className="btn-accent">Add payer</button>
        <button type="button" className="btn-ghost" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  )
}

/** Every income category in your order, then any deposits without one. */
function categoryRows(cats: PageProps["o"]["categories"], totals: Data["by_category"]) {
  const of = (id: number | null) => totals.find((t) => t.category_id === id) ?? { total_cents: 0, count: 0 }
  const rows = cats.filter((c) => c.kind === "income" && !c.archived).map((c) => ({ c: c as typeof c | undefined, ...of(c.id) }))
  // An archived category still shows in months it has money in.
  const listed = new Set(rows.map((r) => r.c?.id))
  const rest = totals.filter((t) => t.category_id == null || !listed.has(t.category_id))
  return [...rows, ...rest.map((t) => ({ ...t, c: cats.find((c) => c.id === t.category_id) }))]
}

export function IncomePage({ o, version, run }: PageProps) {
  const [month, setMonth] = useHashMonth()
  const { d, trouble, waiting } = useLoad<Data>(() => api.income(month), [month, version])
  const [adding, setAdding] = useState(false)
  if (!d) return waiting
  const sel = d.months[d.months.length - 1]
  const year = d.months.reduce((s, m) => s + m.total_cents, 0)
  const pick = (k: string | undefined) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)
  const total = sel?.total_cents ?? 0
  const monthName = monthTitle(d.month.key, o.today)
  const change = d.previous_cents > 0 ? total - d.previous_cents : null
  // Worded like the Investments cards: "Since ...", "Over the last ...".
  const lastMonth = monthTitle(d.previous_until.slice(0, 7), o.today)
  const past = (now: number, then: number) => (then > 0 && Math.abs(now - then) <= 10 * then ? (now - then) / then : null)
  const averageRate = d.average_months > 1 ? past(d.average_cents, d.average_before_cents) : null
  return (
    <>
      <PageHead title="Income">
        <a className="btn-outline" href={`#/income/year?year=${d.month.key.slice(0, 4)}`}>
          By year
        </a>
        <button className="btn-outline" onClick={() => run(api.detectIncome())}>
          Find regular payers
        </button>
        <MonthSwitch monthKey={month ?? d.month.key} label={d.month.label} current={!month || d.month.current} onChange={pick} />
      </PageHead>
      {trouble}
      <div className="kpis">
        <Stat label="Income" value={dollars(total)} tone="good" sub={d.month.current ? `Since ${txnDate(d.month.start)}` : `Over ${monthName}`} />
        <Stat
          label="Change"
          rate={past(total, d.previous_cents)}
          value={change == null ? "—" : signed(change, dollars)}
          tone={!change ? undefined : change > 0 ? "good" : "bad"}
          sub={change == null ? "Not enough history yet" : d.month.current ? <span title={`Compared with ${lastMonth} 1–${Number(d.previous_until.slice(8))}`}>Since last month</span> : `Since ${lastMonth}`}
        />
        <Stat
          label="Average"
          rate={averageRate}
          rateTone={(averageRate ?? 0) >= 0 ? "good" : "bad"}
          value={dollars(d.average_cents)}
          sub={d.average_months ? `Over the last ${d.average_months === 1 ? "month" : `${d.average_months} months`}` : "Not enough history yet"}
        />
        <Stat label="Last 12 months" value={dollars(year)} sub="" />
      </div>
      <div className="row">
        <Card title="Last 12 months" style={{ flex: "2 1 480px" }}>
          <MonthBars points={d.months.map((m) => [m.month, m.total_cents])} selected={d.month.key} onPick={pick} color="var(--good)" label="Income by month" />
        </Card>
        <Card title={d.month.label} style={{ flex: "1 1 300px" }}>
          <div className="stack-bar" style={{ height: 10 }}>
            {d.buckets.map((b) => (sel?.[b.key] ? <div key={b.key} style={{ flex: `${sel[b.key]} 1 0`, background: BUCKET_COLORS[b.key] }} /> : null))}
          </div>
          <ul className="legend">
            {d.buckets.map((b) => (
              <li key={b.key}>
                <span className="sw" style={{ background: BUCKET_COLORS[b.key] }} />
                <span className="grow">{b.label}</span>
                <span className="num">{dollars(sel?.[b.key] ?? 0)}</span>
              </li>
            ))}
          </ul>
        </Card>
      </div>
      <FoldCard id="in-categories" title="By category">
        <ul className="cat-list">
          {categoryRows(o.categories, d.by_category).map(({ c, total_cents, count }) => (
            <li key={c?.id ?? "none"} className="cat-row">
              <a className="cat-main" href={c ? `#/income/${c.id}?month=${d.month.key}` : "#/transactions?category=none"}>
                <CategoryMark c={c} />
                <span className="grow">
                  <span className="t">{c?.name ?? "Uncategorized"}</span>
                  <span className="s">
                    {count} deposit{count === 1 ? "" : "s"}
                  </span>
                </span>
                <span className="num amt">{money(total_cents)}</span>
              </a>
            </li>
          ))}
        </ul>
      </FoldCard>
      <FoldCard
        id="in-payers"
        title="Who pays you"
        sub={<span className="sub">Deposits from confirmed payers are tagged automatically</span>}
        head={
          <button className="btn-outline" onClick={() => setAdding(!adding)}>
            Add payer
          </button>
        }
      >
        {adding && <PayerForm payers={d.payers} o={o} run={run} onDone={() => setAdding(false)} />}
        {d.sources.length === 0 && !adding && <div className="empty">No regular payers yet. Add one, or try “Find regular payers” after a few months of history</div>}
        <ul className="rec-list">
          {d.sources.map((s) => (
            <Source key={s.id} s={s} o={o} run={run} />
          ))}
        </ul>
      </FoldCard>
    </>
  )
}

/** A calendar year's income, the way a tax return wants it. */
export function IncomeYearPage({ o, version }: PageProps) {
  const [year, setYear] = useState(() => new URLSearchParams(location.hash.split("?")[1] ?? "").get("year")?.match(/^\d{4}$/)?.[0])
  const { d, trouble, waiting } = useLoad<IncomeYear>(() => api.incomeYear(year), [year, version])
  if (!d) return waiting
  const pick = (y: number) => {
    history.replaceState(history.state, "", `#/income/year?year=${y}`)
    window.lumaurelTrail?.record()
    setYear(String(y))
  }
  // Newest first; the arrows step through the years that have income, from the one asked for.
  const at = d.years.indexOf(Number(year ?? d.year))
  const now = at < 0 ? d.years.indexOf(d.year) : at
  const cat = (id: number | null) => o.categories.find((c) => c.id === id)
  const byCategory = new Map<number | null, { total: number; count: number }>()
  for (const l of d.lines) {
    const c = byCategory.get(l.category_id) ?? { total: 0, count: 0 }
    byCategory.set(l.category_id, { total: c.total + l.total_cents, count: c.count + l.count })
  }
  const cats = [...byCategory].sort((a, b) => b[1].total - a[1].total)
  const payers = new Set(d.lines.map((l) => l.payee)).size
  // Months before your bank history starts are missing, not zero, so the average leaves them out.
  const from = d.bank_history_from && d.bank_history_from > `${d.year}-01-07` && d.bank_history_from <= `${d.year}-12-31` ? d.bank_history_from : null
  const counted = d.months.slice(from ? Number(from.slice(5, 7)) - 1 : 0, d.through ? Number(d.through.slice(5, 7)) : 12)
  const months = counted.length
  const sub = d.through ? "Since Jan 1" : "The whole year"
  return (
    <>
      <PageHead title="Income by year" back={{ href: "#/income", label: "Income" }}>
        <div className="month-switch">
          <button className="icon-btn" aria-label="Previous year" disabled={now < 0 || now >= d.years.length - 1} onClick={() => pick(d.years[now + 1])}>
            <IPrev />
          </button>
          <span>{d.year}</span>
          <button className="icon-btn" aria-label="Next year" disabled={now <= 0} onClick={() => pick(d.years[now - 1])}>
            <INext />
          </button>
        </div>
      </PageHead>
      {trouble}
      <div className="kpis">
        <Stat label="Income" value={money(d.total_cents)} tone="good" sub={sub} />
        <Stat label="Monthly average" value={dollars(counted.reduce((s, m) => s + m[1], 0) / Math.max(1, months))} sub={`Over ${months} month${months === 1 ? "" : "s"}`} />
        <Stat label="Payers" value={String(payers)} sub={`In ${d.year}`} />
      </div>
      {from && <p className="hint">Your checking and savings history starts {longDate(from)}, so anything paid into them before that isn't counted here</p>}
      <Card title="By month">
        <MonthBars solid points={d.months} onPick={(k) => k <= o.today.slice(0, 7) && (location.hash = `#/income?month=${k}`)} color="var(--good)" label={`Income by month in ${d.year}`} />
      </Card>
      <FoldCard id="iy-categories" title="By category">
        {cats.length === 0 && <div className="empty">No income in {d.year}</div>}
        <ul className="cat-list">
          {cats.map(([id, c]) => (
            <li key={id ?? "none"} className="cat-row">
              <a className="cat-main" href={`#/transactions?category=${id ?? "none"}&show=all&from=${d.year}-01-01&to=${d.year}-12-31`}>
                <CategoryMark c={cat(id)} />
                <span className="grow">
                  <span className="t">{cat(id)?.name ?? "Uncategorized"}</span>
                  <span className="s">
                    {c.count} deposit{c.count === 1 ? "" : "s"}
                  </span>
                </span>
                <span className="num amt">{money(c.total)}</span>
              </a>
            </li>
          ))}
        </ul>
      </FoldCard>
      <FoldCard id="iy-payers" title="By payer">
        {d.lines.length === 0 && <div className="empty">No income in {d.year}</div>}
        <ul className="rec-list">
          {d.lines.map((l) => (
            <li key={`${l.payee}-${l.category_id}`} className="rec">
              <div className="grow">
                <div className="t">{l.name}</div>
                <div className="s">
                  {cat(l.category_id)?.name ?? "Uncategorized"} · {l.count} deposit{l.count === 1 ? "" : "s"}
                </div>
              </div>
              <div className="num amt">{money(l.total_cents)}</div>
            </li>
          ))}
        </ul>
        <p className="hint">
          What reached your accounts, so paychecks are after tax and anything withheld. Refunds, transfers and hidden accounts are left out. For your return, use the W-2 and 1099 forms you're sent and check them against this.
        </p>
      </FoldCard>
    </>
  )
}
