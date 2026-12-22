import { ReviewByMerchant } from "./ReviewByMerchant"
import { useEffect, useMemo, useRef, useState } from "react"
import { CategoryMark, categoryLabel } from "./CategoryMark"
import { api, type Account, type Category, type Trip, type Txn, type TxnPage } from "../api"
import { money, signed, txnDate } from "../format"
import { AddTransaction } from "./AddTransaction"
import { TxnPanel } from "./TxnPanel"
import { Failed, PendingTag } from "./Bits"
import { FoldHead, useCollapsed } from "./Fold"

type Show = "all" | "review" | "pending" | "trades"

interface Props {
  accounts: Account[]
  categories: Category[]
  uncategorized: number
  query: string
  /** Bumped by the parent to make this re-fetch (after a sync, say). */
  version: number
  onChanged: (message: string) => void
  /** The full Transactions page: more rows, paging. The Overview shows a short list. */
  full?: boolean
  today?: string
}

export function CategoryPill({ t, cats }: { t: Txn; cats: Category[] }) {
  const cat = cats.find((c) => c.id === t.category_id)
  if (t.split_count > 0) return <span className="pill">Split · {t.split_count}</span>
  // A buy or sell isn't spending, so it has no category to miss.
  if (!cat && t.kind === "investment" && !t.needs_review) return null
  if (!cat) return <span className="pill-empty">{t.needs_review ? "Choose category" : "No category"}</span>
  const also = cats.filter((c) => t.also_category_ids?.includes(c.id)).map((c) => c.name)
  return (
    <>
      <span className="pill">
        <CategoryMark c={cat} />
        <span className="pill-name">{cat.name}</span>
      </span>
      {also.length > 0 && (
        <span className="pill pill-more" title={`Also in ${also.join(", ")}`} aria-label={`Also in ${also.join(", ")}`} role="img">
          +{also.length}
        </span>
      )}
    </>
  )
}

export function CategorySelect({ cats, value, onChange, label, placeholder = "Choose category" }: { cats: Category[]; value: number | null | ""; onChange: (id: number) => void; label: string; placeholder?: string }) {
  return (
    <select className="select" aria-label={label} value={value ?? ""} onChange={(e) => e.target.value && onChange(Number(e.target.value))}>
      <option value="" disabled>
        {placeholder}
      </option>
      {(["expense", "income", "transfer"] as const).map((kind) => (
        <optgroup key={kind} label={kind === "expense" ? "Spending" : kind === "income" ? "Income" : "Other"}>
          {cats
            .filter((c) => c.kind === kind && (!c.archived || c.id === value))
            .map((c) => (
              <option key={c.id} value={c.id}>
                {categoryLabel(c)}
              </option>
            ))}
        </optgroup>
      ))}
    </select>
  )
}

type When = { key: string; from?: string; to?: string }

const iso = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`

/** The first and last day a date choice means. */
export function datesOf(w: When, now = new Date()): { from?: string; to?: string } {
  const [y, m, d] = [now.getFullYear(), now.getMonth(), now.getDate()]
  switch (w.key) {
    case "month": return { from: iso(new Date(y, m, 1)) }
    case "last": return { from: iso(new Date(y, m - 1, 1)), to: iso(new Date(y, m, 0)) }
    case "90": return { from: iso(new Date(y, m, d - 89)) }
    case "year": return { from: iso(new Date(y, 0, 1)) }
    case "custom": return { from: w.from || undefined, to: w.to || undefined }
    default: return {}
  }
}

function DateFilter({ value, onChange }: { value: When; onChange: (w: When) => void }) {
  return (
    <>
      <select className="select" aria-label="Dates" value={value.key} onChange={(e) => onChange({ ...value, key: e.target.value })}>
        <option value="">Any date</option>
        <option value="month">This month</option>
        <option value="last">Last month</option>
        <option value="90">Last 90 days</option>
        <option value="year">This year</option>
        <option value="custom">Custom…</option>
      </select>
      {value.key === "custom" && (
        <span className="date-range">
          <input className="input" type="date" aria-label="From" max={value.to} value={value.from ?? ""} onChange={(e) => onChange({ ...value, from: e.target.value })} />
          <span className="muted">to</span>
          <input className="input" type="date" aria-label="To" min={value.from} value={value.to ?? ""} onChange={(e) => onChange({ ...value, to: e.target.value })} />
        </span>
      )}
    </>
  )
}

/** An amount choice: one of AMOUNTS, or your own from and to. */
type HowMuch = { key: string; min?: string; max?: string }

const AMOUNTS: (HowMuch & { label: string })[] = [
  { key: "", label: "Any amount" },
  { key: "25", label: "Under $25", max: "24.99" },
  { key: "100", label: "$25 to $100", min: "25", max: "100" },
  { key: "500", label: "$100 to $500", min: "100", max: "500" },
  { key: "up", label: "$500 and up", min: "500" },
]

function AmountFilter({ value, onChange }: { value: HowMuch; onChange: (a: HowMuch) => void }) {
  return (
    <>
      <select
        className="select"
        aria-label="Amount"
        value={value.key}
        onChange={(e) => onChange(AMOUNTS.find((a) => a.key === e.target.value) ?? { ...value, key: e.target.value })}
      >
        {AMOUNTS.map((a) => (
          <option key={a.key} value={a.key}>
            {a.label}
          </option>
        ))}
        <option value="custom">Custom…</option>
      </select>
      {value.key === "custom" && (
        <span className="date-range amounts">
          <input className="input" inputMode="decimal" aria-label="Lowest amount" placeholder="$ from" value={value.min ?? ""} onChange={(e) => onChange({ ...value, min: e.target.value })} />
          <span className="muted">to</span>
          <input className="input" inputMode="decimal" aria-label="Highest amount" placeholder="$ to" value={value.max ?? ""} onChange={(e) => onChange({ ...value, max: e.target.value })} />
        </span>
      )}
    </>
  )
}

const WHENS = ["month", "last", "90", "year"]

/** The filters an address like #/transactions?account=…&from=… opens with. */
function filtersIn(p: URLSearchParams) {
  const get = (k: string) => p.get(k) || undefined
  const none = p.get("category") === "none"
  const show = p.get("show")
  const [from, to, min, max] = [get("from"), get("to"), get("min"), get("max")]
  return {
    show: (show === "pending" || show === "trades" ? show : none && show !== "all" ? "review" : "all") as Show,
    category: none && show !== "all" ? "" : (p.get("category") ?? ""),
    account: p.get("account") ?? "",
    // Opened from a figure on Spending or Income: only what that counts, so the list adds up to it.
    counts: (["spending", "income"] as const).find((c) => c === p.get("counts")),
    when: (from || to ? { key: "custom", from, to } : { key: WHENS.find((w) => w === p.get("when")) ?? "" }) as When,
    amount: (AMOUNTS.find((a) => a.min === min && a.max === max) ?? { key: "custom", min, max }) as HowMuch,
  }
}

/** The address for these filters, so Back, a reload or a bookmark brings them back. */
function addressOf(f: ReturnType<typeof filtersIn>, q: string) {
  const p = new URLSearchParams()
  const put = (k: string, v?: string) => v && p.set(k, v)
  put("q", q)
  put("account", f.account)
  put("category", f.show === "review" ? "none" : f.category)
  put("show", f.show === "review" || (f.show === "all" && f.category !== "none") ? undefined : f.show)
  put("counts", f.counts)
  if (f.when.key === "custom") {
    put("from", f.when.from)
    put("to", f.when.to)
  } else put("when", f.when.key)
  put("min", f.amount.min?.trim())
  put("max", f.amount.max?.trim())
  return `#/transactions${p.size ? `?${p}` : ""}`
}

export function Transactions({ accounts, categories, uncategorized, query, version, onChanged, full, today }: Props) {
  // #/transactions?account=…&category=none links open the list already filtered.
  const [initial] = useState(() => filtersIn(new URLSearchParams(full ? location.hash.split("?")[1] : "")))
  // Only the Overview card folds; the full page is nothing but this list.
  const { isShut, toggle: fold } = useCollapsed()
  const shut = !full && isShut("ov-transactions")
  const [show, setShow] = useState<Show>(initial.show)
  const [category, setCategory] = useState(initial.category)
  const [account, setAccount] = useState(initial.account)
  const [counts, setCounts] = useState(initial.counts)
  const [when, setWhen] = useState<When>(initial.when)
  const [amount, setAmount] = useState<HowMuch>(initial.amount)
  const [adding, setAdding] = useState(false)
  const narrowed = !!(query.trim() || account || when.key || amount.key)
  // To review, on the full page: a merchant at a time, or one by one.
  const [mode, setMode] = useState<"merchant" | "one" | "ignored">("merchant")
  const merchants = !!full && show === "review" && mode !== "one" && !narrowed
  // Buys and sells would bury your spending, so they stay under Trades unless you're looking for them.
  const picked = accounts.find((a) => a.id === account)
  // A closed account isn't in the list; everything in it shows.
  const investing = !!account && (!picked || ["investments", "hsa"].includes(picked.group))
  const hideTrades = show === "all" && !investing && !query.trim()
  const [pages, setPages] = useState(1)
  const [rows, setRows] = useState<Txn[] | null>(null)
  const [meta, setMeta] = useState<Omit<TxnPage, "rows"> | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [reload, setReload] = useState(0)
  const [openId, setOpenId] = useState<string | null>(null)
  const [trips, setTrips] = useState<Trip[]>([])
  const [newTrip, setNewTrip] = useState<string | null>(null)

  const params = useMemo(
    () => ({
      q: query.trim() || undefined,
      category: show === "review" ? "review" : category || undefined,
      status: show === "pending" ? "pending" : undefined,
      account: account || undefined,
      kind: show === "trades" ? "investment" : undefined,
      trades: hideTrades ? "hide" : undefined,
      counts,
      min: amount.min?.trim() || undefined,
      max: amount.max?.trim() || undefined,
      ...datesOf(when),
    }),
    [query, show, category, account, hideTrades, counts, when, amount],
  )

  // Kept in the address: opening an account and coming Back finds the same list.
  useEffect(() => {
    if (!full) return
    const hash = addressOf({ show, category, account, counts, when, amount }, query.trim())
    if (hash === location.hash) return
    history.replaceState(history.state, "", hash)
    window.lumaurelTrail?.record()
  }, [full, show, category, account, counts, when, amount, query])

  useEffect(() => setPages(1), [params])
  useEffect(() => {
    let live = true
    setError(null)
    // Re-fetch every loaded page so edits show in place.
    Promise.all(Array.from({ length: pages }, (_, i) => api.transactions({ ...params, page: String(i + 1) })))
      .then((ps) => {
        if (!live) return
        setRows(ps.flatMap((p) => p.rows))
        const last = ps[ps.length - 1]
        setMeta({ more: last.more, count: last.count, inflow_cents: last.inflow_cents, outflow_cents: last.outflow_cents, elsewhere: last.elsewhere })
      })
      .catch((e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [params, version, reload, pages])
  useEffect(() => setSelected(new Set()), [params])
  useEffect(() => {
    api.trips().then((t) => setTrips(t.trips), () => {})
  }, [version, reload])

  const shown = full ? (rows ?? []) : (rows ?? []).slice(0, 25)
  const open = shown.find((r) => r.id === openId) ?? null
  const allChecked = shown.length > 0 && shown.every((r) => selected.has(r.id))
  const toggle = (id: string) =>
    setSelected((s) => {
      const n = new Set(s)
      if (n.has(id)) n.delete(id)
      else n.add(id)
      return n
    })

  // Shift-click picks everything between the last box and this one; Escape clears.
  const lastPick = useRef<number | null>(null)
  const pick = (i: number, shift: boolean) => {
    const from = lastPick.current
    lastPick.current = i
    if (!shift || from == null) return toggle(shown[i].id)
    const on = !selected.has(shown[i].id)
    setSelected((s) => {
      const n = new Set(s)
      for (const r of shown.slice(Math.min(from, i), Math.max(from, i) + 1)) {
        if (on) n.add(r.id)
        else n.delete(r.id)
      }
      return n
    })
  }
  useEffect(() => {
    if (!selected.size || openId) return
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setSelected(new Set())
    window.addEventListener("keydown", esc)
    return () => window.removeEventListener("keydown", esc)
  }, [selected.size, openId])

  const run = async (p: Promise<{ message: string }>) => {
    try {
      const r = await p
      onChanged(r.message)
      setSelected(new Set())
      setReload((n) => n + 1)
      return true
    } catch (e) {
      onChanged((e as Error).message)
      return false
    }
  }

  // The last bulk change can be put back; the button takes focus so the keyboard isn't lost.
  const [canUndo, setCanUndo] = useState(false)
  const undoButton = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    if (canUndo) undoButton.current?.focus()
  }, [canUndo])

  const ids = [...selected]
  const inTrip = shown.some((r) => selected.has(r.id) && r.trip_id != null)

  return (
    <>
    {adding && <AddTransaction accounts={accounts} categories={categories} today={today ?? iso(new Date())} run={run} onDone={() => setAdding(false)} />}
    <section className="tx-card">
      <div className={selected.size ? "tx-head selecting" : "tx-head"}>
        <div>
          {full ? (
            <h2>{merchants && mode === "ignored" ? "Ignored" : meta ? `${meta.count.toLocaleString()} transaction${meta.count === 1 ? "" : "s"}` : "Transactions"}</h2>
          ) : (
            <FoldHead title="Transactions" shut={shut} onToggle={() => fold("ov-transactions")} />
          )}
          {!shut && (
          <div className="seg" role="group" aria-label="Show">
            <button aria-pressed={show === "all"} title={hideTrades ? "Everything except trades" : undefined} onClick={() => setShow("all")}>
              All
            </button>
            <button aria-pressed={show === "review"} onClick={() => setShow("review")}>
              To review {uncategorized > 0 && <span className="badge">{uncategorized}</span>}
            </button>
            <button aria-pressed={show === "pending"} onClick={() => setShow("pending")}>
              Pending
            </button>
            <button aria-pressed={show === "trades"} title="Buys, sells and money moved inside investment accounts" onClick={() => setShow("trades")}>
              Trades
            </button>
          </div>
          )}
        </div>
        {!shut && (
        <div>
          {canUndo && selected.size === 0 && (
            <button ref={undoButton} className="btn-outline" onClick={async () => (await run(api.bulkUndo())) && setCanUndo(false)}>
              Undo category change
            </button>
          )}
          {selected.size > 0 ? (
            <>
              <span className="muted" style={{ fontSize: 13 }}>
                {selected.size} selected
              </span>
              <CategorySelect cats={categories} value="" label="Set category for selected" placeholder="Set category…" onChange={async (c) => (await run(api.bulkCategory(ids, c))) && setCanUndo(true)} />
              {show === "review" && (
                <button className="btn-outline" title="Leave without a category and stop asking" onClick={() => run(api.ignoreReview(ids, false))}>
                  Ignore
                </button>
              )}
              {newTrip == null ? (
                <select
                  className="select"
                  aria-label="Add selected to a trip"
                  value=""
                  onChange={(e) => {
                    const v = e.target.value
                    if (v === "new") setNewTrip("")
                    else if (v === "remove") run(api.removeFromTrip(ids))
                    else if (v) run(api.addToTrip(Number(v), ids))
                  }}
                >
                  <option value="">Add to trip…</option>
                  <option value="new">+ New trip from these</option>
                  {trips.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.name}
                    </option>
                  ))}
                  {inTrip && <option value="remove">Remove from trip</option>}
                </select>
              ) : (
                <form
                  className="inline-form"
                  onSubmit={async (e) => {
                    e.preventDefault()
                    const picked = shown.filter((r) => selected.has(r.id)).map((r) => r.date).sort()
                    if (await run(api.createTrip({ name: newTrip, start_date: picked[0], end_date: picked[picked.length - 1], ids }))) setNewTrip(null)
                  }}
                >
                  <input className="input" autoFocus placeholder="Trip name" aria-label="Trip name" value={newTrip} onChange={(e) => setNewTrip(e.target.value)} />
                  <button className="btn-accent" disabled={!newTrip.trim()}>
                    Create
                  </button>
                  <button type="button" className="btn-ghost" onClick={() => setNewTrip(null)}>
                    Cancel
                  </button>
                </form>
              )}
            </>
          ) : (
            <>
              <DateFilter value={when} onChange={setWhen} />
              {full && <AmountFilter value={amount} onChange={setAmount} />}
              <select className="select" aria-label="Category" value={category} disabled={show === "review"} onChange={(e) => setCategory(e.target.value)}>
                <option value="">All categories</option>
                <option value="none">Uncategorized</option>
                {categories.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                    {c.archived ? " (archived)" : ""}
                  </option>
                ))}
              </select>
              <select className="select" aria-label="Account" value={account} onChange={(e) => setAccount(e.target.value)}>
                <option value="">All accounts</option>
                {account && !picked && <option value={account}>{shown[0]?.account ?? "One account"}</option>}
                {accounts.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </select>
            </>
          )}
          {full && selected.size === 0 && (
            <a href="#/rules" title="Rules that categorize new transactions for you" style={{ fontSize: 13, padding: "0 4px" }}>
              Autocategorize
            </a>
          )}
          {full && selected.size === 0 && !adding && (
            <button className="btn-outline" onClick={() => setAdding(true)}>
              Add transaction
            </button>
          )}
          {!full && (
            <a href="#/transactions" style={{ fontSize: 13, padding: "0 4px" }}>
              See all
            </a>
          )}
        </div>
        )}
      </div>
      {full && show === "review" && !narrowed && (
        <div className="review-mode">
          <div className="seg" role="group" aria-label="Review">
            <button aria-pressed={mode === "merchant"} onClick={() => setMode("merchant")}>
              By merchant
            </button>
            <button aria-pressed={mode === "one"} onClick={() => setMode("one")}>
              One by one
            </button>
            <button aria-pressed={mode === "ignored"} onClick={() => setMode("ignored")}>
              Ignored
            </button>
          </div>
          {mode === "merchant" && <span className="muted">Pick a category and Save, or Ignore to leave it uncategorized. Open one to leave some out</span>}
          {mode === "ignored" && <span className="muted">Left uncategorized. They still count in your spending</span>}
        </div>
      )}
      {full && !merchants && meta && meta.count > 0 && (narrowed || category || show !== "all") && (
        <div className="tx-sums num">
          <span>
            In <b>{money(meta.inflow_cents)}</b>
          </span>
          <span>
            Out <b>{money(Math.abs(meta.outflow_cents))}</b>
          </span>
          <span>
            Net <b>{signed(meta.inflow_cents + meta.outflow_cents, money)}</b>
          </span>
          {counts && (
            <span>
              Only what counts as {counts} · <button className="link-btn small" onClick={() => setCounts(undefined)}>Show everything</button>
            </span>
          )}
          {!!meta.elsewhere && <span>{meta.elsewhere === 1 ? "1 is" : `${meta.elsewhere.toLocaleString()} are`} counted under another category</span>}
        </div>
      )}
      {shut ? null : merchants ? (
        <ReviewByMerchant
          key={mode}
          cats={categories}
          onIgnore={(picked, always) => run(api.ignoreReview(picked, always))}
          onNewOnes={(payee, on) => run(api.ignoreNewOnes(payee, on))}
          onRestore={mode === "ignored" ? (payee) => run(api.restoreReview(payee)) : undefined}
          version={`${version}-${reload}`}
          onSave={async (picked, c, always) => {
            const ok = await run(api.bulkCategory(picked, c, always))
            if (ok) setCanUndo(true)
            return ok
          }}
        />
      ) : (
      <div className="tx-scroll">
        <table className="tx tx-list">
          <thead>
            <tr>
              <th scope="col" style={{ width: "4%" }}>
                <input type="checkbox" aria-label="Select all" checked={allChecked} onChange={() => setSelected(allChecked ? new Set() : new Set(shown.map((r) => r.id)))} />
              </th>
              <th scope="col" style={{ width: "9%" }}>Date</th>
              <th scope="col" style={{ width: "33%" }}>Merchant</th>
              <th scope="col" style={{ width: "20%" }}>Category</th>
              <th scope="col" style={{ width: "20%" }}>Account</th>
              <th scope="col" className="r" style={{ width: "14%" }}>
                Amount
              </th>
            </tr>
          </thead>
          <tbody>
            {shown.map((t, i) => (
              <tr key={t.id} className={[openId === t.id ? "open" : "", t.pending ? "is-pending" : ""].join(" ").trim() || undefined} onClick={(e) => (e.target as HTMLElement).closest("input, button") || setOpenId(t.id)}>
                <td>
                  <input type="checkbox" aria-label={`Select ${t.title}`} checked={selected.has(t.id)} onChange={(e) => pick(i, (e.nativeEvent as MouseEvent).shiftKey)} />
                </td>
                <td className="muted">{txnDate(t.date)}</td>
                <td>
                  <div className="merchant">
                    <button className="link-btn" onClick={() => setOpenId(t.id)}>
                      {t.title}
                    </button>
                    <PendingTag pending={t.pending} />
                    {t.trip_name && <span className="trip-tag">{t.trip_name}</span>}
                  </div>
                  {t.text !== t.title && <div className="raw">{t.text}</div>}
                </td>
                <td>
                  <CategoryPill t={t} cats={categories} />
                </td>
                <td style={{ color: "var(--text-2)" }}>
                  {t.account}
                  {t.institution && <div className="raw">{t.institution}</div>}
                </td>
                <td className={`r num ${t.amount_cents > 0 ? "good" : ""}`} style={t.amount_cents > 0 ? { fontWeight: 600 } : undefined}>
                  {signed(t.amount_cents, money)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {error && <Failed error={error} retry={() => setReload((n) => n + 1)} />}
        {rows && shown.length === 0 && <div className="empty">{show === "review" ? "Nothing to review" : "No transactions match"}</div>}
        {!rows && !error && <div className="empty">Loading…</div>}
      </div>
      )}
      {!shut && !merchants && meta && (full ? meta.more : meta.count > shown.length) && (
        <div className="tx-foot">
          <span>
            Showing {shown.length} of {meta.count.toLocaleString()}
          </span>
          {full ? (
            <button className="btn-outline" onClick={() => setPages((p) => p + 1)}>
              Load more
            </button>
          ) : (
            <a href="#/transactions">Open full list</a>
          )}
        </div>
      )}
      {open && <TxnPanel t={open} categories={categories} trips={trips} onClose={() => setOpenId(null)} run={run} />}
    </section>
    </>
  )
}
