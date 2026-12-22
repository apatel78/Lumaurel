import { RowPanel } from "../components/TxnPanel"
import { useEffect, useState } from "react"
import { api, type Category, type Trip, type TripDetail, type TripInput, type TripSuggestion, type Txn } from "../api"
import { categoryColor, dateRange, dollars, inCurrency, money, signed, toInput, txnDate } from "../format"
import { CategoryPill } from "../components/Transactions"
import { confirmDialog } from "../confirm"
import { PendingTag, useReturnFocus } from "../components/Bits"
import type { PageProps } from "./types"

function CategoryBar({ parts, cats }: { parts: { category_id: number | null; spent_cents: number }[]; cats: Category[] }) {
  const total = parts.reduce((s, p) => s + p.spent_cents, 0)
  if (!total) return null
  return (
    <div className="stack-bar" role="img" aria-label="Spending by category">
      {parts.map((p) => {
        const c = cats.find((x) => x.id === p.category_id)
        return <div key={String(p.category_id)} title={c?.name ?? "Uncategorized"} style={{ flex: `${p.spent_cents / total} 1 0`, background: categoryColor(c) }} />
      })}
    </div>
  )
}

function TripForm({ initial, onSave, onCancel, submit }: { initial?: Partial<TripDetail["trip"]>; onSave: (f: TripInput) => Promise<boolean>; onCancel?: () => void; submit: string }) {
  useReturnFocus()
  const [name, setName] = useState(initial?.name ?? "")
  const [start, setStart] = useState(initial?.start_date ?? "")
  const [end, setEnd] = useState(initial?.end_date ?? "")
  const [note, setNote] = useState(initial?.note ?? "")
  const [budget, setBudget] = useState(toInput(initial?.budget_cents))
  const [currency, setCurrency] = useState(initial?.currency ?? "")
  const [rate, setRate] = useState(initial?.fx_rate ? String(initial.fx_rate) : "")
  return (
    <form
      className="form-grid"
      onKeyDown={(e) => e.key === "Escape" && onCancel?.()}
      onSubmit={async (e) => {
        e.preventDefault()
        const ok = await onSave({ name, start_date: start || undefined, end_date: end || undefined, note: note || undefined, budget: budget || undefined, currency: currency || undefined, fx_rate: currency ? rate : undefined })
        if (ok && !initial) {
          setName("")
          setStart("")
          setEnd("")
          setNote("")
          setBudget("")
          setCurrency("")
          setRate("")
        }
      }}
    >
      <label>
        Name
        <input className="input" autoFocus={!initial?.name} required maxLength={100} placeholder="Austin long weekend" value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      <label>
        From
        <input className="input" type="date" value={start} onChange={(e) => setStart(e.target.value)} />
      </label>
      <label>
        To
        <input className="input" type="date" value={end} min={start || undefined} onChange={(e) => setEnd(e.target.value)} />
      </label>
      <label>
        Budget
        <input className="input" inputMode="decimal" placeholder="Optional" value={budget} onChange={(e) => setBudget(e.target.value)} />
      </label>
      <label>
        Currency spent
        <input className="input" maxLength={3} placeholder="EUR (optional)" value={currency} onChange={(e) => setCurrency(e.target.value.toUpperCase())} />
      </label>
      {currency && currency !== "USD" && (
        <label>
          {currency} per $1
          <input className="input" required inputMode="decimal" placeholder="0.92" value={rate} onChange={(e) => setRate(e.target.value)} />
        </label>
      )}
      <label className="wide">
        Note
        <input className="input" maxLength={500} placeholder="Optional" value={note} onChange={(e) => setNote(e.target.value)} />
      </label>
      <div className="btn-row wide">
        <button className="btn-accent" disabled={!name.trim()}>
          {submit}
        </button>
        {onCancel && (
          <button type="button" className="btn-ghost" onClick={onCancel}>
            Cancel
          </button>
        )}
      </div>
    </form>
  )
}

export function TripsPage({ o, version, run }: PageProps) {
  const [trips, setTrips] = useState<Trip[] | null>(null)
  const [ideas, setIdeas] = useState<TripSuggestion[]>([])
  const [adding, setAdding] = useState(false)
  // The suggestion being turned into a trip.
  const [from, setFrom] = useState<TripSuggestion | null>(null)
  useEffect(() => {
    api.trips().then((t) => {
      setTrips(t.trips)
      setIdeas(t.suggestions ?? [])
    })
  }, [version])
  return (
    <>
      <header className="head">
        <div className="head-left">
          <h1>Trips</h1>
          <span className="muted">Group the spending from a trip to see what it really cost</span>
        </div>
        <div className="head-right">
          <button
            className="btn-accent"
            onClick={() => {
              setFrom(null)
              setAdding((a) => !a)
            }}
          >
            New trip
          </button>
        </div>
      </header>
      {adding && (
        <section className="card">
          <h2>New trip</h2>
          <TripForm
            key={from?.key ?? "new"}
            initial={from ? { start_date: from.start_date, end_date: from.end_date } : undefined}
            submit="Create trip"
            onCancel={() => setAdding(false)}
            onSave={async (f) => {
              const ok = await run(api.createTrip({ ...f, ids: from?.ids }))
              if (ok) setAdding(false)
              return ok
            }}
          />
          <p className="hint">Give it dates and the trip page will suggest the transactions from those days. You can also select transactions anywhere and choose “Add to trip”.</p>
        </section>
      )}
      {trips && trips.length === 0 && !adding && <div className="card empty">No trips yet. Make one, then add the flights, hotel and dinners to it</div>}
      {!adding && ideas.length > 0 && (
        <section className="card">
          <h2>Were these trips?</h2>
          <ul className="rec-list">
            {ideas.map((s) => (
              <li key={s.key} className="rec">
                <div className="grow">
                  <div className="t">{s.places.slice(0, 3).join(", ")}</div>
                  <div className="s">
                    {dateRange(s.start_date, s.end_date)} · {s.ids.length} charge{s.ids.length === 1 ? "" : "s"} · {dollars(s.total_cents)}
                  </div>
                </div>
                <div className="btn-row">
                  <button
                    className="btn-outline"
                    onClick={() => {
                      setFrom(s)
                      setAdding(true)
                    }}
                  >
                    Make a trip
                  </button>
                  <button className="btn-ghost" onClick={() => run(api.dismissTrip(s.key))}>
                    Not a trip
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
      <div className="trip-grid">
        {trips?.map((t) => (
          <a key={t.id} className="card trip-card" href={`#/trips/${t.id}`}>
            <div className="muted" style={{ fontSize: 12 }}>
              {dateRange(t.start_date ?? t.first_date, t.end_date ?? t.last_date)}
            </div>
            <h2>{t.name}</h2>
            <div className="num trip-total">{dollars(t.total_cents)}</div>
            <CategoryBar parts={t.by_category} cats={o.categories} />
            <div className="muted" style={{ fontSize: 12 }}>
              {t.count} transaction{t.count === 1 ? "" : "s"}
              {t.by_category[0] && ` · Mostly ${o.categories.find((c) => c.id === t.by_category[0].category_id)?.name ?? "uncategorized"}`}
            </div>
          </a>
        ))}
      </div>
    </>
  )
}

function TxnTable({ rows, cats, action, selectable, selected, onToggle, onOpen }: { rows: Txn[]; cats: Category[]; action?: (t: Txn) => React.ReactNode; selectable?: boolean; selected?: Set<string>; onToggle?: (id: string) => void; onOpen: (id: string) => void }) {
  return (
    <table className="tx tx-mini tx-trip">
      <tbody>
        {rows.map((t) => (
          <tr
            key={t.id}
            onClick={(e) => {
              if (!(e.target as Element).closest("a, button, input, select")) onOpen(t.id)
            }}
          >
            {selectable && (
              <td style={{ width: 32 }}>
                <input type="checkbox" aria-label={`Select ${t.title}`} checked={selected?.has(t.id)} onChange={() => onToggle?.(t.id)} />
              </td>
            )}
            <td className="muted" style={{ width: 70 }}>
              {txnDate(t.date)}
            </td>
            <td>
              <div className="merchant">
                <button className="link-btn" onClick={() => onOpen(t.id)}>
                  {t.title}
                </button>
                <PendingTag pending={t.pending} />
              </div>
              <div className="raw">{t.account}</div>
            </td>
            <td style={{ width: 170 }}>
              <CategoryPill t={t} cats={cats} />
            </td>
            <td className={`r num ${t.amount_cents > 0 ? "good" : ""}`} style={{ width: 120 }}>
              {signed(t.amount_cents, money)}
            </td>
            {action && (
              <td className="r" style={{ width: 90 }}>
                {action(t)}
              </td>
            )}
          </tr>
        ))}
      </tbody>
    </table>
  )
}

export function TripPage({ id, o, version, run }: PageProps & { id: number }) {
  const [d, setD] = useState<TripDetail | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [editing, setEditing] = useState(false)
  const [picked, setPicked] = useState<Set<string>>(new Set())
  const [tick, setTick] = useState(0)
  const [deleted, setDeleted] = useState(false)
  const [openId, setOpenId] = useState<string | null>(null)
  useEffect(() => {
    // After a delete, the refresh would ask for a trip that's gone.
    if (!deleted) api.trip(id).then(setD, (e: Error) => setError(e.message))
  }, [id, version, tick, deleted])
  const act = async (p: Promise<{ message: string }>) => {
    const ok = await run(p)
    if (ok) {
      setPicked(new Set())
      setTick((n) => n + 1)
    }
    return ok
  }
  if (error) return <div className="card empty bad">Couldn't load this trip: {error}</div>
  if (!d) return <div className="skeleton" style={{ height: 300 }} />
  const t = d.trip
  const byCat = new Map<number | null, number>()
  for (const r of d.rows) if (r.amount_cents < 0) byCat.set(r.category_id, (byCat.get(r.category_id) ?? 0) - r.amount_cents)
  const parts = [...byCat.entries()].map(([category_id, spent_cents]) => ({ category_id, spent_cents })).sort((a, b) => b.spent_cents - a.spent_cents)
  const days = t.start_date && t.end_date ? Math.round((+new Date(t.end_date) - +new Date(t.start_date)) / 864e5) + 1 : null

  return (
    <>
      <header className="head">
        <div className="head-left">
          <a href="#/trips" className="muted" data-back>
            ← Trips
          </a>
          <h1>{t.name}</h1>
        </div>
        <div className="head-right">
          <button className="btn-outline" onClick={() => setEditing((e) => !e)}>
            Edit
          </button>
          <button
            className="btn-ghost bad"
            onClick={async () => {
              if (!(await confirmDialog(`Delete “${t.name}”? Its transactions stay in your history`, { confirm: "Delete" }))) return
              setDeleted(true)
              // Replaced, so Back doesn't return to a trip that's gone.
              if (await run(api.deleteTrip(t.id))) location.replace("#/trips")
              else setDeleted(false)
            }}
          >
            Delete
          </button>
        </div>
      </header>
      {editing && (
        <section className="card">
          <TripForm
            initial={{ ...t }}
            submit="Save"
            onCancel={() => setEditing(false)}
            onSave={async (f) => {
              const ok = await act(api.updateTrip(t.id, f))
              if (ok) setEditing(false)
              return ok
            }}
          />
        </section>
      )}
      <div className="kpis">
        <div className="kpi">
          <span className="label">Total</span>
          <span className="value num">{dollars(t.total_cents)}</span>
          <span className="sub">
            {dateRange(t.start_date, t.end_date)}
            {t.currency && t.fx_rate && ` · About ${inCurrency(t.total_cents, t.currency, t.fx_rate)}`}
          </span>
        </div>
        <div className="kpi">
          <span className="label">Per day</span>
          <span className="value num">{days ? dollars(t.total_cents / days) : "—"}</span>
          <span className="sub">{days ? `${days} days` : "Add dates to see this"}</span>
        </div>
        {t.budget_cents != null && (
          <div className="kpi">
            <span className="label">{t.total_cents > t.budget_cents ? "Over budget" : "Budget left"}</span>
            <span className={`value num ${t.total_cents > t.budget_cents ? "bad" : ""}`}>{dollars(Math.abs(t.budget_cents - t.total_cents))}</span>
            <span className="sub">of {dollars(t.budget_cents)}</span>
          </div>
        )}
        <div className="kpi" style={{ gridColumn: "span 2" }}>
          <span className="label">Where it went</span>
          <CategoryBar parts={parts} cats={o.categories} />
          <ul className="legend" style={{ display: "flex", flexWrap: "wrap", gap: "4px 16px" }}>
            {parts.map((p) => {
              const c = o.categories.find((x) => x.id === p.category_id)
              return (
                <li key={String(p.category_id)}>
                  <span className="sw" style={{ background: categoryColor(c) }} />
                  {c?.name ?? "Uncategorized"} <span className="num muted">{dollars(p.spent_cents)}</span>
                </li>
              )
            })}
          </ul>
        </div>
      </div>
      {t.note && <p className="muted">{t.note}</p>}

      <section className="tx-card">
        <div className="tx-head">
          <h2>{d.rows.length} transaction{d.rows.length === 1 ? "" : "s"} in this trip</h2>
        </div>
        {d.rows.length ? (
          <TxnTable
            onOpen={setOpenId}
            rows={d.rows}
            cats={o.categories}
            action={(r) => (
              <button className="link-btn" onClick={() => act(api.removeFromTrip([r.id]))}>
                Remove
              </button>
            )}
          />
        ) : (
          <div className="empty">Nothing here yet. Pick from the suggestions below, or select transactions anywhere and choose “Add to trip”</div>
        )}
      </section>

      {(d.candidates.length + (d.bookings?.length ?? 0)) > 0 && (
        <section className="tx-card">
          <div className="tx-head">
            <div>
              <h2>Suggested for this trip</h2>
              <div className="muted" style={{ fontSize: 13 }}>
                Spending from the trip's dates (a day either side) and travel booked up to 90 days ahead. Repeating bills are left out
              </div>
            </div>
            <div>
              <button className="btn-outline" onClick={() => setPicked(new Set(picked.size === (d.candidates.length + (d.bookings?.length ?? 0)) ? [] : [...(d.bookings ?? []), ...d.candidates].map((c) => c.id)))}>
                {picked.size === (d.candidates.length + (d.bookings?.length ?? 0)) ? "Select none" : "Select all"}
              </button>
              <button className="btn-accent" disabled={!picked.size} onClick={() => act(api.addToTrip(t.id, [...picked]))}>
                Add {picked.size || ""} to trip
              </button>
            </div>
          </div>
          <TxnTable
            onOpen={setOpenId}
            rows={[...(d.bookings ?? []), ...d.candidates]}
            cats={o.categories}
            selectable
            selected={picked}
            onToggle={(id) =>
              setPicked((s) => {
                const n = new Set(s)
                if (n.has(id)) n.delete(id)
                else n.add(id)
                return n
              })
            }
          />
        </section>
      )}
      {[...d.rows, ...d.candidates, ...(d.bookings ?? [])]
        .filter((r) => r.id === openId)
        .map((r) => (
          <RowPanel key={r.id} t={r} categories={o.categories} run={act} onClose={() => setOpenId(null)} />
        ))}
    </>
  )
}
