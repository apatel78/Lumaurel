import { useEffect, useState } from "react"
import { api, type Category, type ReviewGroup } from "../api"
import { dateRange, money, signed, txnDate } from "../format"
import { CategorySelect } from "./Transactions"

/** One merchant's uncategorized transactions: pick a category for all of them, or untick the ones that don't belong. Nothing is saved until you press Save. */
function Group({ g, cats, onSave }: { g: ReviewGroup; cats: Category[]; onSave: (ids: string[], category: number, always: boolean) => Promise<boolean> }) {
  const [cat, setCat] = useState<number | null>(g.suggestion?.category_id ?? null)
  const [always, setAlways] = useState(false)
  const [open, setOpen] = useState(false)
  const [skip, setSkip] = useState<Set<string>>(new Set())
  const [saving, setSaving] = useState(false)
  const ids = g.rows.filter((r) => !skip.has(r.id)).map((r) => r.id)
  const all = ids.length === g.rows.length
  return (
    <li className="review">
      <div className="review-row">
        <button type="button" className="review-name" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
          <span className={`fold-chev${open ? "" : " shut"}`} aria-hidden="true">
            <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M3 5.25 7 9l4-3.75" />
            </svg>
          </span>
          <span>
            <span className="t">{g.name}</span>
            <span className="s">
              {g.count} transaction{g.count === 1 ? "" : "s"} · {g.first_date === g.last_date ? txnDate(g.last_date) : dateRange(g.first_date, g.last_date)}
              {g.suggestion && ` · Same as ${g.suggestion.from} in Recurring`}
            </span>
          </span>
        </button>
        <span className={`num review-sum ${g.total_cents > 0 ? "good" : ""}`}>{signed(g.total_cents, money)}</span>
        <div className="review-pick">
          <CategorySelect cats={cats} value={cat} label={`Category for ${g.name}`} onChange={setCat} />
          {cat != null && g.payee && (
            <label className="check" title={all ? "Makes an Autosort rule for this merchant" : "A rule covers the whole merchant, so none can be left out"}>
              <input type="checkbox" checked={always && all} disabled={!all} onChange={(e) => setAlways(e.target.checked)} /> Also new ones
            </label>
          )}
          <button
            type="button"
            className="btn-accent"
            disabled={cat == null || !ids.length || saving}
            onClick={async () => {
              setSaving(true)
              await onSave(ids, cat!, always && all)
              setSaving(false)
            }}
          >
            {all ? "Save" : `Save ${ids.length}`}
          </button>
        </div>
      </div>
      {open && (
        <ul className="review-list">
          {g.rows.map((r) => (
            <li key={r.id}>
              <label>
                <input
                  type="checkbox"
                  checked={!skip.has(r.id)}
                  onChange={() =>
                    setSkip((s) => {
                      const n = new Set(s)
                      if (!n.delete(r.id)) n.add(r.id)
                      return n
                    })
                  }
                />
                <span className="muted review-date">{txnDate(r.date)}</span>
                <span className="grow">
                  {r.description} <span className="muted">· {r.account}</span>
                </span>
                <span className={`num ${r.amount_cents > 0 ? "good" : ""}`}>{signed(r.amount_cents, money)}</span>
              </label>
            </li>
          ))}
        </ul>
      )}
    </li>
  )
}

export function ReviewByMerchant({ cats, version, onSave }: { cats: Category[]; version: string; onSave: (ids: string[], category: number, always: boolean) => Promise<boolean> }) {
  const [groups, setGroups] = useState<ReviewGroup[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    let live = true
    api.review().then((r) => live && setGroups(r.groups), (e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [version])
  if (error) return <div className="empty bad">Couldn't load these: {error}</div>
  if (!groups) return <div className="empty">Loading…</div>
  if (!groups.length) return <div className="empty">Nothing to review</div>
  return (
    <ul className="review-groups">
      {groups.map((g) => (
        // What's left of a merchant after saving some of it starts fresh.
        <Group key={`${g.payee}-${g.count}`} g={g} cats={cats} onSave={onSave} />
      ))}
    </ul>
  )
}
