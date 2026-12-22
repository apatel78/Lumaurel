import { useEffect, useState } from "react"
import { api, type IncomePage as Data, type IncomeSource } from "../api"
import { dollars, longDate, money } from "../format"
import { CategoryMark } from "../components/CategoryMark"
import { Failed, Loading, MonthBars, MonthSwitch, PageHead, Stat } from "../components/Bits"
import { useHashMonth } from "./Spending"
import type { PageProps } from "./types"

const BUCKET_COLORS: Record<string, string> = { paychecks: "#53c556", interest: "#338ced", dividends: "#d28e05", other: "#9887ef" }

function Source({ s, o, run }: { s: IncomeSource; o: PageProps["o"]; run: PageProps["run"] }) {
  const incomeCats = o.categories.filter((c) => c.kind === "income")
  const [cat, setCat] = useState<number | null>(s.category_id ?? incomeCats[0]?.id ?? null)
  const catName = o.categories.find((c) => c.id === s.category_id)?.name
  return (
    <li className="rec">
      <span className="dot" style={{ background: s.status === "confirmed" ? "var(--good)" : s.status === "dismissed" ? "var(--faint)" : "var(--accent)" }} />
      <div className="grow">
        <div className="t">{s.name}</div>
        <div className="s">
          {s.cadence === "irregular" && s.deposit_count < 3 ? "Timing not clear yet" : s.cadence_label} · About {money(s.typical_cents)} · {s.deposit_count} deposits · Last {longDate(s.last_seen)}
          {s.status === "confirmed" && catName && ` · Tagged ${catName}`}
        </div>
      </div>
      {s.status === "suggested" ? (
        <div className="btn-row">
          <select className="select" aria-label={`Category for ${s.name}`} value={cat ?? ""} onChange={(e) => setCat(Number(e.target.value))}>
            {incomeCats.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
          <button className="btn-accent" onClick={() => run(api.confirmIncome(s.id, cat))}>
            Confirm
          </button>
          <button className="btn-ghost" onClick={() => run(api.dismissIncome(s.id))}>
            Dismiss
          </button>
        </div>
      ) : (
        <span className={`pill ${s.status === "dismissed" ? "muted" : ""}`}>{s.status === "confirmed" ? "Confirmed" : "Dismissed"}</span>
      )}
    </li>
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
  const [d, setD] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    api.income(month).then(setD, (e: Error) => setError(e.message))
  }, [month, version])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const sel = d.months[d.months.length - 1]
  const year = d.months.reduce((s, m) => s + m.total_cents, 0)
  const pick = (k: string | undefined) => setMonth(k && k >= o.today.slice(0, 7) ? undefined : k)
  const suggested = d.sources.filter((s) => s.status === "suggested")
  return (
    <>
      <PageHead title="Income">
        <button className="btn-outline" onClick={() => run(api.detectIncome())}>
          Find regular payers
        </button>
        <MonthSwitch monthKey={d.month.key} label={d.month.label} current={d.month.current} onChange={pick} />
      </PageHead>
      <div className="kpis">
        <Stat label={d.month.current ? "So far this month" : d.month.label} value={dollars(sel?.total_cents ?? 0)} tone="good" sub={d.month.label} />
        <Stat label="Monthly average" value={dollars(d.average_cents)} sub={d.average_months ? `Over ${d.average_months} full month${d.average_months === 1 ? "" : "s"}` : "No full month yet"} />
        <Stat label="Last 12 months" value={dollars(year)} />
        <Stat label="Regular payers" value={String(d.sources.filter((s) => s.status === "confirmed").length)} sub={suggested.length ? `${suggested.length} to review` : d.sources.length ? "all reviewed" : "none found yet"} />
      </div>
      <div className="row">
        <section className="card" style={{ flex: "2 1 480px" }}>
          <h2>Last 12 months</h2>
          <MonthBars points={d.months.map((m) => [m.month, m.total_cents])} selected={d.month.key} onPick={pick} color="var(--good)" label="Income by month" />
        </section>
        <section className="card" style={{ flex: "1 1 300px" }}>
          <h2>{d.month.label}</h2>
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
        </section>
      </div>
      <section className="card">
        <h2>By category</h2>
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
      </section>
      <section className="card">
        <div className="card-head">
          <h2>Who pays you</h2>
          <span className="muted" style={{ fontSize: 12 }}>
            Confirming a payer tags its deposits automatically
          </span>
        </div>
        {d.sources.length === 0 && <div className="empty">No regular payers found yet. Try “Find regular payers” after a few months of history</div>}
        <ul className="rec-list">
          {d.sources.map((s) => (
            <Source key={s.id} s={s} o={o} run={run} />
          ))}
        </ul>
      </section>
    </>
  )
}
