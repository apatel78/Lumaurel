import { useEffect, useState } from "react"
import { CategoryMark } from "../components/CategoryMark"
import { api, type Category, type RecurringItem, type RecurringPage as Data, type Suggestion } from "../api"
import { CADENCE_LABEL, dollars, longDate, money, signed, toInput } from "../format"
import { BackLink, useReturnFocus } from "../components/Bits"
import { confirmDialog } from "../confirm"
import type { PageProps } from "./types"

const plural = (n: number, w: string) => `${n} ${w}${n === 1 ? "" : "s"}`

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
      <label>
        Amount
        <span className="input-group">
          <select className="select" aria-label="Money in or out" value={d.direction} onChange={set("direction")}>
            <option value="out">Bill (out)</option>
            <option value="in">Deposit (in)</option>
          </select>
          <input className="input" required inputMode="decimal" placeholder="15.49" value={d.amount} onChange={set("amount")} />
        </span>
      </label>
      <label>
        Repeats
        <select className="select" value={d.cadence} onChange={set("cadence")}>
          {cadences.map((c) => (
            <option key={c.key} value={c.key}>
              {c.label}
            </option>
          ))}
        </select>
      </label>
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

export function RecurringPage({ o, version, run }: PageProps) {
  const [data, setData] = useState<Data | null>(null)
  const [editing, setEditing] = useState<number | "new" | null>(null)
  const [tracking, setTracking] = useState<Suggestion | null>(null)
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
  const active = data.items.filter((i) => i.active)
  const out = active.filter((i) => i.amount_cents < 0).reduce((s, i) => s + i.monthly_cents, 0)
  const inn = active.filter((i) => i.amount_cents > 0).reduce((s, i) => s + i.monthly_cents, 0)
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
            {i.active ? ` · next ${longDate(i.next_date)}` : " · paused"}
            {i.last_seen && ` · last seen ${longDate(i.last_seen)}`}
          </div>
        </div>
        <div className={`num amt ${i.amount_cents > 0 ? "good" : ""}`}>{signed(i.amount_cents, money)}</div>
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
          <span className="muted">Bills and paychecks that repeat. These drive the Upcoming card.</span>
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
          <span className="label">Bills per month</span>
          <span className="value num">{dollars(-out)}</span>
          <span className="sub">{!active.some((i) => i.amount_cents < 0) && data.suggestions.length ? `${data.suggestions.length} to confirm below` : plural(active.filter((i) => i.amount_cents < 0).length, "bill")}</span>
        </div>
        <div className="kpi">
          <span className="label">Deposits per month</span>
          <span className="value num good">{dollars(inn)}</span>
          <span className="sub">{plural(active.filter((i) => i.amount_cents > 0).length, "deposit")}</span>
        </div>
        <div className="kpi">
          <span className="label">Left after bills</span>
          <span className="value num">{dollars(inn + out)}</span>
          <span className="sub">each month, before everyday spending</span>
        </div>
      </div>

      <section className="card">
        <h2>Tracking</h2>
        {data.items.length === 0 && <div className="empty">Nothing yet. Track a suggestion below or add one yourself</div>}
        <ul className="rec-list">{data.items.map(row)}</ul>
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
                      {CADENCE_LABEL[s.cadence]} · seen {s.count} times · next around {longDate(s.next_date)}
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
