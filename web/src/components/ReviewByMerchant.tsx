import { useState } from "react"
import { useLoad } from "./load"
import { api, type Category, type ReviewGroup } from "../api"
import { dateRange, signed, txnDate } from "../format"
import { AlsoPicker, fitting } from "./AlsoPicker"
import { CategorySelect } from "./CategorySelect"
import { usePhone } from "./Phone"
import { RowMenu } from "./Popover"

interface Actions {
  onSave: (ids: string[], category: number, always: boolean, also: number[]) => Promise<boolean>
  /** Leave them without a category and stop asking; `always` covers the merchant's new ones too. */
  onIgnore: (ids: string[], always: boolean) => Promise<boolean>
  /** Set when these are the ignored ones: asks about them again. */
  onRestore?: (payee: string) => Promise<boolean>
  /** Whether an ignored merchant's new transactions are ignored too. */
  onNewOnes?: (payee: string, on: boolean) => Promise<boolean>
}

/** One merchant's uncategorized transactions: pick a category for all of them, or untick the ones that don't belong. Nothing is saved until you press Save. */
function Group({ g, cats, onSave, onIgnore, onRestore, onNewOnes }: { g: ReviewGroup; cats: Category[] } & Actions) {
  const [cat, setCat] = useState<number | null>(g.suggestion?.category_id ?? null)
  const [also, setAlso] = useState<number[]>([])
  const main = cats.find((c) => c.id === cat)
  const [always, setAlways] = useState(false)
  const [open, setOpen] = useState(false)
  const [skip, setSkip] = useState<Set<string>>(new Set())
  const [saving, setSaving] = useState(false)
  const ids = g.rows.filter((r) => !skip.has(r.id)).map((r) => r.id)
  const all = ids.length === g.rows.length
  // What Save would file: the ticked ones.
  const total = g.rows.reduce((s, r) => (skip.has(r.id) ? s - r.amount_cents : s), g.total_cents)
  const phone = usePhone()
  const busy = async (p: Promise<boolean>) => {
    setSaving(true)
    await p
    setSaving(false)
  }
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
        <span className={`num review-sum ${total > 0 ? "good" : ""}`}>{signed(total)}</span>
        {onRestore ? (
          <div className="review-pick ignored">
            {g.payee && onNewOnes && (
              <label className="check" title="Ignore this merchant's new transactions too">
                <input type="checkbox" checked={!!g.new_ones_too} disabled={saving} onChange={(e) => busy(onNewOnes(g.payee, e.target.checked))} /> Also new ones
              </label>
            )}
            <button type="button" className="btn-outline" title="Asks about all of this merchant's again" disabled={saving} onClick={() => busy(onRestore(g.payee))}>
              Stop ignoring
            </button>
          </div>
        ) : (
        <div className="review-pick">
          <CategorySelect cats={cats} value={cat} label={`Category for ${g.name}`} none="No category" onChange={(c) => (setCat(c), setAlso(c == null ? [] : fitting(also, c, cats)))} />
          {g.payee && (!phone || (always && all)) && (
            <label className="check" title={all ? "Save makes an Autocategorize rule for this merchant; Ignore stops asking about it" : "This covers the whole merchant, so none can be left out"}>
              <input type="checkbox" checked={always && all} disabled={!all} onChange={(e) => setAlways(e.target.checked)} /> Also new ones
            </label>
          )}
          <button
            type="button"
            className="btn-accent"
            disabled={cat == null || !ids.length || saving}
            onClick={() => busy(onSave(ids, cat!, always && all, also))}
          >
            {all ? "Save" : `Save ${ids.length}`}
          </button>
          {phone ? (
            <RowMenu
              label={`More for ${g.name}`}
              items={ids.length && !saving ? [
                ...(g.payee && all ? [{ label: always ? "Save for these only" : "Save for new ones too", onPick: () => setAlways(!always) }] : []),
                { label: all ? "Ignore" : `Ignore ${ids.length}`, onPick: () => busy(onIgnore(ids, false)) },
                ...(g.payee && all ? [{ label: "Ignore new ones too", onPick: () => busy(onIgnore(ids, true)) }] : []),
              ] : []}
            />
          ) : (
          <button type="button" className="btn-outline" title="Leave without a category and stop asking" disabled={!ids.length || saving} onClick={() => busy(onIgnore(ids, always && all))}>
            {all ? "Ignore" : `Ignore ${ids.length}`}
          </button>
          )}
        </div>
        )}
      </div>
      {main && !onRestore && <AlsoPicker main={main} also={also} categories={cats} onChange={setAlso} />}
      {open && (
        <ul className="review-list">
          {g.rows.map((r) => (
            <li key={r.id}>
              <label>
                {!onRestore && <input
                  type="checkbox"
                  checked={!skip.has(r.id)}
                  onChange={() =>
                    setSkip((s) => {
                      const n = new Set(s)
                      if (!n.delete(r.id)) n.add(r.id)
                      return n
                    })
                  }
                />}
                <span className="muted review-date">{txnDate(r.date)}</span>
                <span className="grow">
                  {r.text} <span className="muted">· {r.account}</span>
                </span>
                <span className={`num ${r.amount_cents > 0 ? "good" : ""}`}>{signed(r.amount_cents)}</span>
              </label>
            </li>
          ))}
        </ul>
      )}
    </li>
  )
}

const NONE = {}

/** `filters`: the ones on the Transactions list, which apply here too. */
export function ReviewByMerchant({ cats, version, filters = NONE, filtered = false, ...actions }: { cats: Category[]; version: string; filters?: Record<string, string | undefined>; filtered?: boolean } & Actions) {
  const ignored = !!actions.onRestore
  const { d, trouble } = useLoad(() => api.review(ignored, filters), [version, filters])
  if (!d) return trouble ?? <div className="empty">Loading…</div>
  const groups = d.groups
  if (!groups.length) return <div className="empty">{filtered ? "No transactions match" : ignored ? "Nothing ignored" : "Nothing to review"}</div>
  return (
    <>
    {trouble}
    <ul className="review-groups">
      {groups.map((g) => (
        // What's left of a merchant after saving some of it starts fresh.
        <Group key={`${g.payee}-${g.count}`} g={g} cats={cats} {...actions} />
      ))}
    </ul>
    </>
  )
}
