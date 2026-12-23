import { useEffect, useState } from "react"
import { api, type Year } from "../api"
import { MonthBars, PageHead, Stat } from "../components/Bits"
import { CategoryMark } from "../components/CategoryMark"
import { Card, FoldCard } from "../components/Fold"
import { INext, IPrev } from "../components/Icons"
import { useLoad } from "../components/load"
import { dollars, longDate, money, signed } from "../format"
import type { PageProps } from "./types"

/** What differs between the two pages. */
const KINDS = {
  income: {
    title: "Income",
    amount: "Income",
    one: "deposit",
    who: "Payers",
    by: "By payer",
    color: "var(--good)",
    missing: (day: string) => `Your checking and savings history starts ${day}, so anything paid into them before that isn't counted here`,
    note: "What reached your accounts, so paychecks are after tax and anything withheld. Refunds, transfers and hidden accounts are left out. For your return, use the W-2 and 1099 forms you're sent and check them against this.",
  },
  spending: {
    title: "Spending",
    amount: "Spent",
    one: "purchase",
    who: "Merchants",
    by: "By merchant",
    color: undefined,
    missing: (day: string) => `Your history starts ${day}, so anything you spent before that isn't counted here`,
    note: null,
  },
}
const FIRST_ROWS = 25
/** ?year= in the hash. */
const yearIn = () => new URLSearchParams(location.hash.split("?")[1] ?? "").get("year")?.match(/^\d{4}$/)?.[0]

/** A calendar year of income (the way a tax return wants it) or of spending. */
export function YearPage({ kind, o, version }: PageProps & { kind: keyof typeof KINDS }) {
  const k = KINDS[kind]
  const [all, setAll] = useState(false)
  const [year, setYear] = useState(yearIn)
  // The address changed under it (Back, or typed in).
  useEffect(() => {
    const changed = () => setYear(yearIn())
    window.addEventListener("hashchange", changed)
    return () => window.removeEventListener("hashchange", changed)
  }, [])
  const { d, trouble, waiting } = useLoad<Year>(() => api.year(kind, year), [kind, year, version])
  if (!d) return waiting
  const pick = (y: number) => {
    history.replaceState(history.state, "", `#/${kind}/year?year=${y}`)
    window.lumaurelTrail?.record()
    setYear(String(y))
  }
  // Newest first; the arrows step through the years that have any, from the one asked for.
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
  // Months before your history starts are missing, not zero, so the average leaves them out.
  const from = d.history_from && d.history_from > `${d.year}-01-07` && d.history_from <= `${d.year}-12-31` ? d.history_from : null
  // Nor do the month it starts partway through and the one under way, unless there's nothing else yet.
  const [first, last] = [from ? Number(from.slice(5, 7)) - 1 : 0, d.through ? Number(d.through.slice(5, 7)) : 12]
  const whole = d.months.slice(from ? first + (from.slice(8) > "07" ? 1 : 0) : 0, d.through ? last - 1 : 12)
  const counted = whole.length ? whole : d.months.slice(first, last)
  const months = counted.length
  const sub = d.through ? "Since Jan 1" : "The whole year"
  return (
    <>
      <PageHead title={`${k.title} by year`} back={{ href: `#/${kind}`, label: k.title }}>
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
        <Stat label={k.amount} value={money(d.total_cents)} tone={kind === "income" ? "good" : undefined} sub={sub} />
        <Stat label="Monthly average" value={dollars(counted.reduce((s, m) => s + m[1], 0) / Math.max(1, months))} sub={`Over ${months} ${whole.length ? "full " : ""}month${months === 1 ? "" : "s"}`} />
        <Stat label={k.who} value={payers.toLocaleString()} sub={`In ${d.year}`} />
      </div>
      {from && <p className="hint">{k.missing(longDate(from))}</p>}
      <Card title="By month">
        <MonthBars solid points={d.months} onPick={(m) => m <= o.today.slice(0, 7) && (location.hash = `#/${kind}?month=${m}`)} color={k.color} label={`${k.title} by month in ${d.year}`} />
      </Card>
      <FoldCard id={`${kind}-year-categories`} title="By category">
        {cats.length === 0 && <div className="empty">No {kind} in {d.year}</div>}
        <ul className="cat-list">
          {cats.map(([id, c]) => (
            <li key={id ?? "none"} className="cat-row">
              <a className="cat-main" href={`#/transactions?category=${id ?? "none"}&show=all&counts=${kind}&from=${d.year}-01-01&to=${d.year}-12-31`}>
                <CategoryMark c={cat(id)} />
                <span className="grow">
                  <span className="t">{cat(id)?.name ?? "Uncategorized"}</span>
                  <span className="s">
                    {c.count} {c.total < 0 ? "refund" : k.one}{c.count === 1 ? "" : "s"}
                  </span>
                </span>
                <span className="num amt">{c.total < 0 ? signed(c.total, money) : money(c.total)}</span>
              </a>
            </li>
          ))}
        </ul>
      </FoldCard>
      <FoldCard id={`${kind}-year-names`} title={k.by}>
        {d.lines.length === 0 && <div className="empty">No {kind} in {d.year}</div>}
        <ul className="rec-list">
          {(all ? d.lines : d.lines.slice(0, FIRST_ROWS)).map((l) => (
            <li key={`${l.payee}-${l.category_id}`} className="rec">
              <div className="grow">
                <div className="t">{l.name}</div>
                <div className="s">
                  {cat(l.category_id)?.name ?? "Uncategorized"} · {l.count} {l.total_cents < 0 ? "refund" : k.one}{l.count === 1 ? "" : "s"}
                </div>
              </div>
              <div className="num amt">{l.total_cents < 0 ? signed(l.total_cents, money) : money(l.total_cents)}</div>
            </li>
          ))}
        </ul>
        {d.lines.length > FIRST_ROWS && (
          <button className="link-btn small" onClick={() => setAll(!all)}>
            {all ? "Show fewer" : `Show all ${d.lines.length.toLocaleString()}`}
          </button>
        )}
        {k.note && <p className="hint">{k.note}</p>}
      </FoldCard>
    </>
  )
}
