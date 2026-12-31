import { PhoneRows, usePhone } from "../components/Phone"
import { RowPanel, useOpenRow } from "../components/TxnPanel"
import { useMemo, useState } from "react"
import { useLoad } from "../components/load"
import { api, type Category, type TripDetail, type TripInput, type TripSuggestion, type Txn } from "../api"
import { categoryColor, changed, dateRange, money, inCurrency, signed, toInput, txnDate } from "../format"
import { CategoryMark } from "../components/CategoryMark"
import { CategoryPill } from "../components/Transactions"
import { confirmDialog } from "../confirm"
import { BackLink, PendingTag, useReturnFocus } from "../components/Bits"
import { FoldCard } from "../components/Fold"
import type { PageProps } from "./types"

type Part = { category_id: number | null; spent_cents: number }

/** Where a trip's money went, largest first: each category's icon, name, amount and a bar against the largest. */
function CategoryRows({ parts, cats, share }: { parts: Part[]; cats: Category[]; share?: boolean }) {
  const all = parts.filter((p) => p.spent_cents !== 0).sort((a, b) => b.spent_cents - a.spent_cents)
  const max = Math.max(...all.map((p) => p.spent_cents), 1)
  const total = all.reduce((s, p) => s + Math.max(p.spent_cents, 0), 0)
  // On a card: the top three, and the rest as one line (never a line that hides just one).
  const rows = share || all.length <= 4 ? all : all.slice(0, 3)
  const rest = all.slice(rows.length)
  return (
    <div className={share ? "meter-list trip-where" : "meter-list"}>
      {rows.map((p) => {
        const c = cats.find((x) => x.id === p.category_id)
        return (
          <div className="meter" key={String(p.category_id)}>
            <div className="top">
              <span>
                <CategoryMark c={c} fallback="var(--dash)" />
                {c?.name ?? "Uncategorized"}
              </span>
              <span className="num muted">
                {/* Money back can leave a category below zero: it has no share and no bar. */}
                <b>{p.spent_cents < 0 ? signed(p.spent_cents) : money(p.spent_cents)}</b>
                {share && p.spent_cents > 0 && <span className="trip-share">{portion(p.spent_cents / total)}</span>}
              </span>
            </div>
            <div className="bar" aria-hidden="true">
              <div style={{ width: `${(Math.max(p.spent_cents, 0) / max) * 100}%`, background: c ? categoryColor(c) : "var(--dash)" }} />
            </div>
          </div>
        )
      })}
      {rest.length > 0 && (
        <div className="meter muted">
          <div className="top">
            <span>{rest.length} more</span>
            <span className="num">{money(rest.reduce((s, p) => s + p.spent_cents, 0))}</span>
          </div>
        </div>
      )}
    </div>
  )
}

const portion = (r: number) => (r < 0.01 ? "<1%" : `${Math.round(r * 100)}%`)

function TripForm({ initial, onSave, onCancel, submit }: { initial?: Partial<TripDetail["trip"]>; onSave: (f: TripInput) => Promise<boolean>; onCancel?: () => void; submit: string }) {
  useReturnFocus()
  const [name, setName] = useState(initial?.name ?? "")
  const [start, setStart] = useState(initial?.start_date ?? "")
  const [end, setEnd] = useState(initial?.end_date ?? "")
  const [note, setNote] = useState(initial?.note ?? "")
  const [budget, setBudget] = useState(toInput(initial?.budget_cents))
  const [currency, setCurrency] = useState(initial?.currency ?? "")
  const [rate, setRate] = useState(initial?.fx_rate ? String(initial.fx_rate) : "")
  // What the trip has now: saving sends only what you changed (empty clears it).
  const [saved] = useState({ name, start_date: start, end_date: end, note, budget, currency, fx_rate: currency ? rate : "" })
  return (
    <form
      className="form-grid"
      onKeyDown={(e) => e.key === "Escape" && onCancel?.()}
      onSubmit={async (e) => {
        e.preventDefault()
        const f = { name, start_date: start, end_date: end, note, budget, currency, fx_rate: currency ? rate : "" }
        const ok = await onSave(initial?.id == null ? f : changed(f, saved))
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
  const { d, trouble } = useLoad(() => api.trips(), [version])
  const trips = d?.trips
  const ideas = d?.suggestions ?? []
  const [adding, setAdding] = useState(false)
  // The suggestion being turned into a trip.
  const [from, setFrom] = useState<TripSuggestion | null>(null)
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
      {trouble}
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
        <FoldCard id="tr-ideas" title="Were these trips?">
          <ul className="rec-list">
            {ideas.map((s) => (
              <li key={s.key} className="rec">
                <div className="grow">
                  <div className="t">{s.places.slice(0, 3).join(", ")}</div>
                  <div className="s">
                    {dateRange(s.start_date, s.end_date)} · {s.ids.length} charge{s.ids.length === 1 ? "" : "s"} · {money(s.total_cents)}
                  </div>
                </div>
                <div className="btn-row">
                  <button
                    className="btn-accent"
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
        </FoldCard>
      )}
      <div className="trip-grid">
        {trips?.map((t) => (
          <a key={t.id} className="card trip-card" href={`#/trips/${t.id}`}>
            <div className="muted" style={{ fontSize: 12 }}>
              {dateRange(t.start_date ?? t.first_date, t.end_date ?? t.last_date)}
            </div>
            <h2>{t.name}</h2>
            <div className="num trip-total">{money(t.total_cents)}</div>
            <CategoryRows parts={t.by_category} cats={o.categories} />
            <div className="muted" style={{ fontSize: 12 }}>
              {t.count} transaction{t.count === 1 ? "" : "s"}
            </div>
          </a>
        ))}
      </div>
    </>
  )
}

function TxnTable({ rows, cats, inTrip, action, selectable, selected, onToggle, onOpen }: { rows: Txn[]; cats: Category[]; inTrip?: boolean; action?: (t: Txn) => React.ReactNode; selectable?: boolean; selected?: Set<string>; onToggle?: (id: string) => void; onOpen: (id: string) => void }) {
  if (usePhone())
    return (
      <PhoneRows
        rows={rows}
        cats={cats}
        onOpen={onOpen}
        amount={(t) => ({ tone: t.amount_cents > 0 ? "good" : "", text: signed(t.amount_cents) })}
        where={(t) => (inTrip && (t.kind === "transfer" || t.kind === "investment") ? "Not counted, it's a transfer" : inTrip ? null : t.account)}
        untripped={inTrip}
        picking={selectable ? { picked: selected ?? new Set(), toggle: (id) => onToggle?.(id) } : undefined}
        action={action}
      />
    )
  return (
    <table className="tx tx-mini tx-trip">
      <tbody>
        {rows.map((t) => (
          <tr
            key={t.id}
            className={t.pending ? "is-pending" : undefined}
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
              <div className="raw">
                {t.account}
                {inTrip && (t.kind === "transfer" || t.kind === "investment") && " · Not counted, it's a transfer"}
              </div>
            </td>
            <td style={{ width: 170 }}>
              <CategoryPill t={t} cats={cats} />
            </td>
            <td className={`r num ${t.amount_cents > 0 ? "good" : ""}`} style={{ width: 120 }}>
              {signed(t.amount_cents)}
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
  const [editing, setEditing] = useState(false)
  const [picked, setPicked] = useState<Set<string>>(new Set())
  const [tick, setTick] = useState(0)
  const [deleted, setDeleted] = useState(false)
  // After a delete, the refresh would ask for a trip that's gone.
  const { d, trouble, waiting } = useLoad<TripDetail>(() => (deleted ? new Promise(() => {}) : api.trip(id)), [id, version, tick, deleted])
  const all = useMemo(() => d && [...d.rows, ...d.candidates, ...(d.bookings ?? [])], [d])
  const [open, setOpenId] = useOpenRow(all)
  const act = async (p: Promise<{ message: string }>) => {
    const ok = await run(p)
    if (ok) {
      setPicked(new Set())
      setTick((n) => n + 1)
    }
    return ok
  }
  if (!d) return waiting
  const t = d.trip
  const days = t.start_date && t.end_date ? Math.round((+new Date(t.end_date) - +new Date(t.start_date)) / 864e5) + 1 : null

  return (
    <>
      <header className="head">
        <div className="head-left">
          <BackLink href="#/trips" label="Back to Trips" />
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
      {trouble}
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
          <span className="value num">{money(t.total_cents)}</span>
          <span className="sub">
            {dateRange(t.start_date, t.end_date)}
            {t.currency && t.fx_rate && ` · About ${inCurrency(t.total_cents, t.currency, t.fx_rate)}`}
          </span>
        </div>
        <div className="kpi">
          <span className="label">Per day</span>
          <span className="value num">{days ? money(t.total_cents / days) : "—"}</span>
          <span className="sub">{days ? `${days} day${days === 1 ? "" : "s"}` : "Add dates to see this"}</span>
        </div>
        {t.budget_cents != null && (
          <div className="kpi">
            <span className="label">{t.total_cents > t.budget_cents ? "Over budget" : "Budget left"}</span>
            <span className={`value num ${t.total_cents > t.budget_cents ? "bad" : ""}`}>{money(Math.abs(t.budget_cents - t.total_cents))}</span>
            <span className="sub">of {money(t.budget_cents)}</span>
          </div>
        )}
      </div>
      {d.by_category.some((p) => p.spent_cents !== 0) && (
        <section className="card">
          <h2>Where it went</h2>
          <CategoryRows parts={d.by_category} cats={o.categories} share />
        </section>
      )}
      {t.note && <p className="muted">{t.note}</p>}

      <FoldCard id="tr-transactions" className="tx-card" title={`${d.rows.length} transaction${d.rows.length === 1 ? "" : "s"} in this trip`}>
        {d.rows.length ? (
          <TxnTable
            inTrip
            onOpen={setOpenId}
            rows={d.rows}
            cats={o.categories}
            action={(r) => (
              <button className="link-btn" aria-label={`Remove ${r.title}`} onClick={() => act(api.removeFromTrip([r.id]))}>
                Remove
              </button>
            )}
          />
        ) : (
          <div className="empty">Nothing here yet. Pick from the suggestions below, or select transactions anywhere and choose “Add to trip”</div>
        )}
      </FoldCard>

      {(d.candidates.length + (d.bookings?.length ?? 0)) > 0 && (
        <FoldCard
          id="tr-suggested"
          className="tx-card"
          title="Suggested for this trip"
          head={<div className="btn-row">
              <button className="btn-outline" onClick={() => setPicked(new Set(picked.size === (d.candidates.length + (d.bookings?.length ?? 0)) ? [] : [...(d.bookings ?? []), ...d.candidates].map((c) => c.id)))}>
                {picked.size === (d.candidates.length + (d.bookings?.length ?? 0)) ? "Select none" : "Select all"}
              </button>
              <button className="btn-accent" disabled={!picked.size} onClick={() => act(api.addToTrip(t.id, [...picked]))}>
                Add {picked.size || ""} to trip
              </button>
            </div>}
        >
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
        </FoldCard>
      )}
      {open && <RowPanel t={open} categories={o.categories} run={act} onClose={() => setOpenId(null)} />}
    </>
  )
}
