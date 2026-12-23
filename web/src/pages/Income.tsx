import { useState } from "react"
import { useLoad } from "../components/load"
import { api, type IncomePage as Data, type IncomeSource } from "../api"
import { dollars, growth, longDate, money, monthTitle, signed, txnDate, within } from "../format"
import { CategoryMark } from "../components/CategoryMark"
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
  const averageRate = d.average_months > 1 ? growth(d.average_cents, d.average_before_cents) : null
  return (
    <>
      <PageHead title="Income">
        <a className="btn-outline" href={`#/income/year?year=${d.month.key.slice(0, 4)}`}>
          By year
        </a>
        <MonthSwitch monthKey={month ?? d.month.key} label={d.month.label} current={!month || d.month.current} onChange={pick} />
      </PageHead>
      {trouble}
      <div className="kpis">
        <Stat label="Income" value={dollars(total)} tone="good" sub={d.month.current ? `Since ${txnDate(d.month.start)}` : `Over ${monthName}`} />
        <Stat
          label="Change"
          rate={growth(total, d.previous_cents)}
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
              <a className="cat-main" href={c ? `#/income/${c.id}?month=${d.month.key}` : `#/transactions?category=none&show=all&counts=income&from=${d.month.key}-01&to=${d.month.key}-${d.month.days_in_month}`}>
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
        {d.sources.length === 0 && !adding && <div className="empty">No regular payers yet. Add one, or they're suggested here after a few months of history</div>}
        <ul className="rec-list">
          {d.sources.map((s) => (
            <Source key={s.id} s={s} o={o} run={run} />
          ))}
        </ul>
      </FoldCard>
    </>
  )
}
