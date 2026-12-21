import { useEffect, useState } from "react"
import { CategoryMark } from "../components/CategoryMark"
import { api, type Category, type RecurringItem, type RecurringPage as Data, type Suggestion } from "../api"
import { CADENCE_LABEL, dollars, longDate, money, signed, toInput } from "../format"
import { BackLink, Chips, useReturnFocus } from "../components/Bits"
import { confirmDialog } from "../confirm"
import type { PageProps } from "./types"

interface Draft {
  name: string
  amount: string
  direction: "out" | "in"
  cadence: string
  next_date: string
  category_id: string
  active: boolean
  payee?: string
}

const draftOf = (x: { name: string; amount_cents: number; cadence: string; next_date: string; category_id: number | null; active?: boolean; payee?: string }): Draft => ({
  name: x.name,
  amount: toInput(x.amount_cents),
  direction: x.amount_cents > 0 ? "in" : "out",
  cadence: x.cadence,
  next_date: x.next_date,
  category_id: x.category_id == null ? "" : String(x.category_id),
  active: x.active ?? true,
  payee: x.payee,
})

function RecurringForm({ draft, cats, cadences, submit, onSave, onCancel }: { draft: Draft; cats: Category[]; cadences: Data["cadences"]; submit: string; onSave: (d: Draft) => Promise<boolean>; onCancel: () => void }) {
  useReturnFocus()
  const [d, setD] = useState(draft)
  const set = (k: keyof Draft) => (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => setD({ ...d, [k]: e.target.value })
  return (
    <form
      className="form-grid"
      onKeyDown={(e) => e.key === "Escape" && onCancel()}
      onSubmit={async (e) => {
        e.preventDefault()
        await onSave(d)
      }}
    >
      <label>
        Name
        <input className="input" autoFocus required maxLength={100} value={d.name} onChange={set("name")} />
      </label>
      <div className="field-block wide">
        <span>Is it a bill or a deposit?</span>
        <Chips
          label="Money in or out"
          value={d.direction}
          options={[
            { key: "out", label: "Bill (money out)" },
            { key: "in", label: "Deposit (money in)" },
          ]}
          onChange={(k) => setD({ ...d, direction: k })}
        />
      </div>
      <label>
        Amount
        <input className="input" required inputMode="decimal" placeholder="15.49" value={d.amount} onChange={set("amount")} />
      </label>
      <div className="field-block wide">
        <span>Repeats</span>
        <Chips label="How often it repeats" value={d.cadence} options={cadences} onChange={(k) => setD({ ...d, cadence: k })} />
      </div>
      <label>
        Next date
        <input className="input" type="date" required value={d.next_date} onChange={set("next_date")} />
      </label>
      <label>
        Category
        <select className="select" value={d.category_id} onChange={set("category_id")}>
          <option value="">None</option>
          {cats.map((c) => (
            <option key={c.id} value={c.id}>
              {c.name}
            </option>
          ))}
        </select>
      </label>
      <label className="check" style={{ alignSelf: "end" }}>
        <input type="checkbox" checked={d.active} onChange={(e) => setD({ ...d, active: e.target.checked })} />
        Show in Upcoming
      </label>
      <div className="btn-row wide">
        <button className="btn-accent">{submit}</button>
        <button type="button" className="btn-ghost" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  )
}

const SORTS = [
  ["next", "Next due"],
  ["name", "A to Z"],
  ["high", "Highest to lowest"],
  ["low", "Lowest to highest"],
] as const
type Sort = (typeof SORTS)[number][0]
const savedSort = (): Sort => {
  const v = localStorage.getItem("lumaurel-recurring-sort")
  return SORTS.some(([k]) => k === v) ? (v as Sort) : "next"
}
const YEAR_TIMES: Record<string, number> = { weekly: 52, biweekly: 26, semimonthly: 24, quarterly: 4, yearly: 1 }
const VIEWS = [
  ["charge", "Each charge"],
  ["month", "Per month"],
  ["year", "Per year"],
] as const
type View = (typeof VIEWS)[number][0]
const savedView = (): View => {
  const v = localStorage.getItem("lumaurel-recurring-view")
  return VIEWS.some(([k]) => k === v) ? (v as View) : "charge"
}
const UNIT: Record<View, string> = { charge: "", month: "/mo", year: "/yr" }
const perYear = (i: RecurringItem) => Math.abs(i.amount_cents) * (YEAR_TIMES[i.cadence] ?? 12)

export function RecurringPage({ o, version, run }: PageProps) {
  const [data, setData] = useState<Data | null>(null)
  const [editing, setEditing] = useState<number | "new" | null>(null)
  const [tracking, setTracking] = useState<Suggestion | null>(null)
  const [sort, setSort] = useState<Sort>(savedSort)
  const [view, setView] = useState<View>(savedView)
  useEffect(() => {
    api.recurring().then(setData)
  }, [version])
  if (!data) return <div className="skeleton" style={{ height: 300 }} />
  const cats = o.categories.filter((c) => c.kind !== "transfer" && !c.archived)
  const save = (id: number | null) => async (d: Draft) => {
    const ok = await run(api.saveRecurring(id, { ...d, active: d.active }))
    if (ok) {
      setEditing(null)
      setTracking(null)
    }
    return ok
  }
  const sum = data.summary
  const order: Record<Sort, (a: RecurringItem, b: RecurringItem) => number> = {
    next: (a, b) => a.next_date.localeCompare(b.next_date),
    name: (a, b) => a.name.localeCompare(b.name),
    // By the amount on screen: each charge, per month or per year.
    high: (a, b) => Math.abs(shownCents(b)) - Math.abs(shownCents(a)),
    low: (a, b) => Math.abs(shownCents(a)) - Math.abs(shownCents(b)),
  }
  // The amount each row shows: one charge, or what it comes to a month or a year.
  const shownCents = (i: RecurringItem) => (view === "month" ? i.monthly_cents : view === "year" ? Math.sign(i.amount_cents) * perYear(i) : i.amount_cents)
  // Paused ones always go last.
  const sorted = [...data.items].sort((a, b) => Number(b.active) - Number(a.active) || order[sort](a, b) || a.name.localeCompare(b.name))
  const cat = (id: number | null) => o.categories.find((c) => c.id === id)

  const row = (i: RecurringItem) =>
    editing === i.id ? (
      <li key={i.id} className="rec-edit">
        <RecurringForm draft={draftOf(i)} cats={cats} cadences={data.cadences} submit="Save" onSave={save(i.id)} onCancel={() => setEditing(null)} />
      </li>
    ) : (
      <li key={i.id} className={`rec ${i.active ? "" : "paused"}`}>
        <CategoryMark c={cat(i.category_id)} />
        <div className="grow">
          <div className="t">{i.name}</div>
          <div className="s">
            {CADENCE_LABEL[i.cadence] ?? i.cadence} · {cat(i.category_id)?.name ?? "No category"}
            {i.active ? ` · Next ${longDate(i.next_date)}` : " · Paused"}
            {i.last_seen && ` · Last seen ${longDate(i.last_seen)}`}
          </div>
        </div>
        <div className={`num amt ${i.amount_cents > 0 ? "good" : ""}`}>
          {signed(shownCents(i), money)}
          {view !== "charge" && <span className="unit">{UNIT[view]}</span>}
        </div>
        <div className="btn-row">
          <button className="btn-outline" onClick={() => setEditing(i.id)}>
            Edit
          </button>
          <button className="btn-ghost" onClick={() => run(api.saveRecurring(i.id, { ...draftOf(i), active: !i.active }))}>
            {i.active ? "Pause" : "Resume"}
          </button>
          <button className="btn-ghost bad" aria-label={`Delete ${i.name}`} onClick={async () => (await confirmDialog(`Stop tracking ${i.name}?`, { confirm: "Stop tracking" })) && run(api.deleteRecurring(i.id))}>
            Delete
          </button>
        </div>
      </li>
    )

  return (
    <>
      <header className="head">
        <div className="head-left">
          <BackLink href="#/settings" label="Back to settings" />
          <h1>Recurring</h1>
        </div>
        <div className="head-right">
          <button className="btn-accent" onClick={() => setEditing("new")}>
            Add recurring
          </button>
        </div>
      </header>
      {editing === "new" && (
        <section className="card">
          <h2>New recurring item</h2>
          <RecurringForm
            draft={{ name: "", amount: "", direction: "out", cadence: "monthly", next_date: o.today, category_id: "", active: true }}
            cats={cats}
            cadences={data.cadences}
            submit="Add"
            onSave={save(null)}
            onCancel={() => setEditing(null)}
          />
        </section>
      )}

      <div className="kpis">
        <div className="kpi">
          <span className="label">Due in the next 30 days</span>
          <span className="value num">{dollars(sum.due_out_cents)}</span>
          <span className="sub">{sum.due_in_cents ? `${dollars(sum.due_in_cents)} coming in` : "bills due soon"}</span>
        </div>
        <div className="kpi">
          <span className="label">Next up</span>
          <span className="value num">{sum.next ? dollars(sum.next.amount_cents) : "—"}</span>
          <span className="sub">{sum.next ? `${sum.next.name} · ${longDate(sum.next.date)}` : data.suggestions.length ? `${data.suggestions.length} to confirm below` : "No bills yet"}</span>
        </div>
        <div className="kpi">
          <span className="label">Per year</span>
          <span className="value num">{dollars(sum.year_out_cents)}</span>
          <span className="sub">
            {sum.year_in_cents ? `${dollars(sum.year_in_cents)} in · ` : ""}about {dollars(Math.round(sum.year_out_cents / 12))} a month in bills
          </span>
        </div>
      </div>

      <section className="card">
        <div className="card-head">
          <h2>Tracking</h2>
          <div className="btn-row">
          <div className="seg" role="group" aria-label="Show amounts">
            {VIEWS.map(([k, label]) => (
              <button
                key={k}
                aria-pressed={view === k}
                onClick={() => {
                  setView(k)
                  localStorage.setItem("lumaurel-recurring-view", k)
                }}
              >
                {label}
              </button>
            ))}
          </div>
          {data.items.length > 1 && (
            <select
              className="select"
              aria-label="Sort tracked items"
              value={sort}
              onChange={(e) => {
                setSort(e.target.value as Sort)
                localStorage.setItem("lumaurel-recurring-sort", e.target.value)
              }}
            >
              {SORTS.map(([k, label]) => (
                <option key={k} value={k}>
                  {label}
                </option>
              ))}
            </select>
          )}
          </div>
        </div>
        {data.items.length === 0 && <div className="empty">Nothing yet. Track a suggestion below or add one yourself</div>}
        <ul className="rec-list">{sorted.map(row)}</ul>
      </section>

      {data.suggestions.length > 0 && (
        <section className="card">
          <h2>Looks recurring</h2>
          <div className="muted" style={{ fontSize: 13 }}>
            Found in your last four months of transactions. Track the ones that are real; dismiss the rest.
          </div>
          <ul className="rec-list">
            {data.suggestions.map((s) =>
              tracking?.payee === s.payee ? (
                <li key={s.payee} className="rec-edit">
                  <RecurringForm draft={draftOf(s)} cats={cats} cadences={data.cadences} submit="Track it" onSave={save(null)} onCancel={() => setTracking(null)} />
                </li>
              ) : (
                <li key={s.payee} className="rec">
                  <CategoryMark c={cat(s.category_id)} />
                  <div className="grow">
                    <div className="t">{s.name}</div>
                    <div className="s">
                      {CADENCE_LABEL[s.cadence]} · Seen {s.count} times · Next around {longDate(s.next_date)}
                    </div>
                  </div>
                  <div className={`num amt ${s.amount_cents > 0 ? "good" : ""}`}>{signed(s.amount_cents, money)}</div>
                  <div className="btn-row">
                    <button className="btn-accent" onClick={() => setTracking(s)}>
                      Track
                    </button>
                    <button className="btn-ghost" onClick={() => run(api.dismissRecurring(s))}>
                      Dismiss
                    </button>
                  </div>
                </li>
              ),
            )}
          </ul>
        </section>
      )}
    </>
  )
}
