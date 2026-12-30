import { FormCard, usePhone } from "../components/Phone"
import { RowMenu } from "../components/Popover"
import { useRef, useState } from "react"
import { useLoad } from "../components/load"
import { CategoryMark } from "../components/CategoryMark"
import { CategorySelect } from "../components/CategorySelect"
import { api, type Category, type HysaRow, type RecurringItem, type RecurringPage as Data, type Suggestion } from "../api"
import { CADENCE_LABEL, changed, money, shortDate, signed, toInput, within } from "../format"
import { Chips, useReturnFocus } from "../components/Bits"
import { confirmDialog } from "../confirm"
import { FoldCard } from "../components/Fold"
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
  /** Follows what really posts (a loan payment), like a merchant bill does. */
  followsActual?: boolean
  /** Interest items only: the account's APY as typed (blank follows the automatic rate). */
  apy?: string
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

function RecurringForm({ draft, cats, cadences, submit, onSave, onCancel, interest }: { draft: Draft; cats: Category[]; cadences: Data["cadences"]; submit: string; onSave: (d: Draft) => Promise<boolean>; onCancel: () => void; interest?: HysaRow }) {
  useReturnFocus()
  const [d, setD] = useState(draft)
  const set = (k: keyof Draft) => (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => setD({ ...d, [k]: e.target.value })
  // A bill files under spending categories, a deposit under income ones (an already-saved odd one stays until you change it).
  const kind = d.direction === "in" ? "income" : "expense"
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
      {!interest && (
      <div className="field-block wide">
        <span>Is it a bill or a deposit?</span>
        <Chips
          label="Money in or out"
          value={d.direction}
          options={[
            { key: "out", label: "Bill (money out)" },
            { key: "in", label: "Deposit (money in)" },
          ]}
          onChange={(k) => {
            const want = k === "in" ? "income" : "expense"
            const keep = cats.find((c) => String(c.id) === d.category_id)?.kind === want
            setD({ ...d, direction: k, category_id: keep ? d.category_id : "" })
          }}
        />
      </div>
      )}
      {interest ? (
        <div className="field-block wide">
          <span>APY</span>
          <div className="rate-form">
            <span className="rate-box">
              <input
                className="input"
                inputMode="decimal"
                maxLength={6}
                aria-label="APY percent"
                placeholder={interest.apy ? interest.apy.percent.toFixed(2) : "3.80"}
                value={d.apy ?? ""}
                onChange={(e) => setD({ ...d, apy: e.target.value.replace(/[^0-9.]/g, "").replace(/^(\d*\.?\d{0,2}).*$/, "$1") })}
              />
              <span aria-hidden="true">%</span>
            </span>
          </div>
          <span className="muted">Leave it blank to use the automatic rate.</span>
        </div>
      ) : (
      <label>
        Amount
        <input className="input" required inputMode="decimal" placeholder="15.49" value={d.amount} onChange={set("amount")} />
        {(draft.payee || draft.followsActual) && <span className="muted">Kept until the next charge posts, then that amount is used</span>}
      </label>
      )}
      {!interest && (
        <>
          <div className="field-block wide">
            <span>Repeats</span>
            <Chips label="How often it repeats" value={d.cadence} options={cadences} onChange={(k) => setD({ ...d, cadence: k })} />
          </div>
          <label>
            Next date
            <input className="input" type="date" required value={d.next_date} onChange={set("next_date")} />
          </label>
        </>
      )}
      <label>
        Category
        <CategorySelect cats={cats} kinds={[kind]} value={d.category_id ? Number(d.category_id) : null} label="Category" placeholder="No category" none="No category" onChange={(c) => setD({ ...d, category_id: c == null ? "" : String(c) })} />
      </label>
      {!interest && (
        <label className="check" style={{ alignSelf: "end" }}>
          <input type="checkbox" checked={d.active} onChange={(e) => setD({ ...d, active: e.target.checked })} />
          Show in Upcoming
        </label>
      )}
      <div className="btn-row wide">
        <button className="btn-accent">{submit}</button>
        <button type="button" className="btn-ghost" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  )
}

/** A month of interest on a balance at a yearly rate (APY, compounding). */
const monthlyInterest = (balance: number | null, apy: number) => (balance && balance > 0 && apy > 0 ? Math.round(balance * ((1 + apy / 100) ** (1 / 12) - 1)) : 0)

/** Track a savings account's interest: no amount to type, just the account and (if you want) your own APY. */
function InterestForm({ accounts, onSave, onCancel }: { accounts: HysaRow[]; onSave: (f: { account_id: string; apy: string }) => Promise<boolean>; onCancel: () => void }) {
  useReturnFocus()
  const [id, setId] = useState(accounts[0]?.id ?? "")
  const acct = accounts.find((a) => a.id === id)
  const auto = acct?.apy ? String(acct.apy.percent) : ""
  const [apy, setApy] = useState<string | null>(null)
  const shown = apy ?? auto
  const rate = Number(shown) || 0
  return (
    <form
      className="form-grid"
      onKeyDown={(e) => e.key === "Escape" && onCancel()}
      onSubmit={async (e) => {
        e.preventDefault()
        // Only your own rate is sent; left alone it follows the account's rate on every sync.
        await onSave({ account_id: id, apy: apy !== null && apy !== auto ? apy : "" })
      }}
    >
      <label className="wide">
        Account
        <select className="select" autoFocus value={id} onChange={(e) => { setId(e.target.value); setApy(null) }}>
          {accounts.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name} · {a.institution}
            </option>
          ))}
        </select>
      </label>
      <label>
        APY %
        <input className="input" inputMode="decimal" maxLength={6} placeholder="3.80" value={shown} onChange={(e) => setApy(e.target.value.replace(/[^0-9.]/g, "").replace(/^(\d*\.?\d{0,2}).*$/, "$1"))} />
      </label>
      <div className="hint wide">
        {rate > 0 ? (
          <>
            About <b>{money(monthlyInterest(acct?.balance_cents ?? null, rate))}</b> a month at {rate.toFixed(2)}% on {acct?.balance_cents == null ? "its balance" : money(acct.balance_cents)}.{" "}
          </>
        ) : (
          "No APY found yet, so type one. "
        )}
        {apy === null || apy === auto ? (acct?.apy ? `The rate is ${acct.apy.note.toLowerCase()}.` : "") : "This rate is yours."}
      </div>
      <div className="btn-row wide">
        <button className="btn-accent" disabled={!id || rate <= 0}>
          Track interest
        </button>
        <button type="button" className="btn-ghost" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </form>
  )
}

/** Share one loan payment between loans of your choosing: add or remove loans, set each share, or give one the rest. */
function SplitEditor({ item, loans, run, onDone }: { item: RecurringItem; loans: Data["loans"]; run: PageProps["run"]; onDone: () => void }) {
  const total = Math.abs(item.amount_cents)
  type Row = { account_id: string; amount: string }
  const [rows, setRows] = useState<Row[]>(() => {
    // Start from what the servicer's own rows say; the one loan left without a figure gets what remains.
    const active = loans.filter((l) => l.active)
    const start = (active.length ? active : loans).slice(0, 6)
    const given = start.reduce((n, l) => n + (l.due_cents ?? 0), 0)
    const without = start.filter((l) => !l.due_cents)
    return start.map((l) => ({
      account_id: l.id,
      amount: l.due_cents ? toInput(l.due_cents) : without.length === 1 && given > 0 && given < total ? toInput(total - given) : "",
    }))
  })
  const cents = (v: string) => Math.round(parseFloat(v) * 100) || 0
  const sum = rows.reduce((n, r) => n + cents(r.amount), 0)
  const left = total - sum
  const unused = loans.filter((l) => !rows.some((r) => r.account_id === l.id))
  const set = (i: number, patch: Partial<Row>) => setRows((rs) => rs.map((r, j) => (j === i ? { ...r, ...patch } : r)))
  const ok = rows.length >= 2 && left === 0 && rows.every((r) => cents(r.amount) > 0)
  return (
    <div className="split-form" onKeyDown={(e) => e.key === "Escape" && onDone()}>
      <div className="t">Split {money(total)} between your loans</div>
      <div className="muted" style={{ fontSize: 13 }}>
        Add the loans this payment covers, remove the ones it doesn't, and set each share. The shares have to add up to the payment.
      </div>
      <ul className="rec-list">
        {rows.map((r, i) => {
          const loan = loans.find((l) => l.id === r.account_id)
          return (
            <li key={r.account_id} className="split-line">
              <div className="split-top">
                <select className="select" aria-label="Loan" value={r.account_id} onChange={(e) => set(i, { account_id: e.target.value })}>
                  {[loan, ...unused].filter((l): l is Data["loans"][number] => !!l).map((l) => (
                    <option key={l.id} value={l.id}>
                      {l.name}
                    </option>
                  ))}
                </select>
                <span className="s">{loan?.active ? `${money(loan.balance_cents ?? 0)} owed` : "Nothing owed"}</span>
              </div>
              <div className="split-bottom">
              <span className="rate-box">
                <span aria-hidden="true">$</span>
                <input
                  className="input"
                  inputMode="decimal"
                  placeholder="0.00"
                  aria-label={`Share for ${loan?.name ?? "loan"}`}
                  value={r.amount}
                  onChange={(e) => set(i, { amount: e.target.value.replace(/[^0-9.]/g, "").replace(/^(\d*\.?\d{0,2}).*$/, "$1") })}
                />
              </span>
              {left > 0 && (
                <button type="button" className="btn-ghost" onClick={() => set(i, { amount: toInput(cents(r.amount) + left) })}>
                  Use the rest
                </button>
              )}
              <button type="button" className="btn-ghost bad" aria-label={`Remove ${loan?.name ?? "loan"}`} onClick={() => setRows((rs) => rs.filter((_, j) => j !== i))}>
                Remove
              </button>
              </div>
            </li>
          )
        })}
      </ul>
      <div className="btn-row">
        {unused.length > 0 && (
          <button type="button" className="btn-outline" onClick={() => setRows((rs) => [...rs, { account_id: (unused.find((l) => l.active) ?? unused[0]).id, amount: "" }])}>
            Add a loan
          </button>
        )}
        <span className={`hint ${left === 0 ? "" : "bad"}`}>{left === 0 ? "The shares add up." : left > 0 ? `${money(left)} still to assign` : `${money(-left)} too much`}</span>
      </div>
      <div className="btn-row">
        <button
          type="button"
          className="btn-accent"
          disabled={!ok}
          onClick={async () => {
            if (await run(api.splitRecurring(item.id, rows.map((r) => ({ account_id: r.account_id, amount: r.amount }))))) onDone()
          }}
        >
          Split it
        </button>
        <button type="button" className="btn-ghost" onClick={onDone}>
          Cancel
        </button>
      </div>
    </div>
  )
}

const SORTS = [
  ["next", "Next due"],
  ["name", "A to Z"],
  ["high", "Highest to lowest"],
  ["low", "Lowest to highest"],
  ["category", "Category"],
  ["type", "Type"],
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
  const phone = usePhone()
  const { d: data, setD: setData, trouble, waiting } = useLoad<Data>(() => api.recurring(), [version])
  const [editing, setEditing] = useState<number | "new" | "interest" | null>(null)
  const [splitting, setSplitting] = useState<number | null>(null)
  const [tracking, setTracking] = useState<Suggestion | null>(null)
  const [sort, setSort] = useState<Sort>(savedSort)
  const [view, setView] = useState<View>(savedView)
  // Categories just picked on a row, shown until they're saved.
  const [picked, setPicked] = useState<Record<number, { category_id: number | null }>>({})
  // A save rewrites the whole item, so they go one after another: two at once could undo each other.
  const saving = useRef<Promise<unknown>>(Promise.resolve())
  if (!data) return waiting
  const inTurn = <T,>(send: () => Promise<T>) => {
    const p = saving.current.then(send)
    saving.current = p.catch(() => {})
    return p
  }
  const setCategory = async (id: number, category_id: number | null) => {
    const pick = { category_id }
    setPicked((p) => ({ ...p, [id]: pick }))
    const ok = await run(inTurn(() => api.saveRecurring(id, { category_id: category_id ?? "" })))
    // Saved: keep it while the list loads again. If not, the row goes back to what it had.
    if (ok) setData((d) => d && { ...d, items: d.items.map((i) => (i.id === id ? { ...i, ...pick } : i)) })
    setPicked((p) => {
      // A later pick on the same row still stands.
      if (p[id] !== pick) return p
      const { [id]: _, ...rest } = p
      return rest
    })
  }
  const items = data.items.map((i) => (picked[i.id] ? { ...i, ...picked[i.id] } : i))
  const cats = o.categories.filter((c) => c.kind !== "transfer" && !c.archived)
  // An edit sends only what you changed.
  const save = (id: number | null, was?: RecurringItem) => async (d: Draft) => {
    const ok = await run(inTurn(() => api.saveRecurring(id, was ? changed({ ...d, followsActual: undefined }, draftOf(was)) : { ...d })))
    if (ok) {
      setEditing(null)
      setTracking(null)
    }
    return ok
  }
  const sum = data.summary
  // Per month when you're viewing per month; otherwise (each charge or per year) the year.
  const active = data.items.filter((i) => i.active)
  const totals =
    view === "month"
      ? { in: active.filter((i) => i.monthly_cents > 0).reduce((n, i) => n + i.monthly_cents, 0), out: -active.filter((i) => i.monthly_cents < 0).reduce((n, i) => n + i.monthly_cents, 0) }
      : { in: sum.year_in_cents, out: sum.year_out_cents }
  const cat = (id: number | null) => o.categories.find((c) => c.id === id)
  const order: Record<Sort, (a: RecurringItem, b: RecurringItem) => number> = {
    next: (a, b) => a.next_date.localeCompare(b.next_date),
    name: (a, b) => a.name.localeCompare(b.name),
    // By the amount on screen: each charge, per month or per year.
    high: (a, b) => Math.abs(shownCents(b)) - Math.abs(shownCents(a)),
    low: (a, b) => Math.abs(shownCents(a)) - Math.abs(shownCents(b)),
    // Categories A to Z, those without one last.
    category: (a, b) => {
      const x = cat(a.category_id)?.name
      const y = cat(b.category_id)?.name
      return x && y ? x.localeCompare(y) : x ? -1 : y ? 1 : 0
    },
    // Bills (money out) first, then income; soonest first within each.
    type: (a, b) => Number(a.amount_cents > 0) - Number(b.amount_cents > 0) || a.next_date.localeCompare(b.next_date),
  }
  // The amount each row shows: one charge, or what it comes to a month or a year.
  const shownCents = (i: RecurringItem) => (view === "month" ? i.monthly_cents : view === "year" ? Math.sign(i.amount_cents) * perYear(i) : i.amount_cents)
  // Paused ones always go last.
  const sorted = [...items].sort((a, b) => Number(b.active) - Number(a.active) || order[sort](a, b) || a.name.localeCompare(b.name))

  const pause = (i: RecurringItem) => run(inTurn(() => api.saveRecurring(i.id, { active: !i.active })))
  const remove = async (i: RecurringItem) => (await confirmDialog(`Delete ${i.name} from Recurring?\n\nIts transactions stay as they are.`, { confirm: "Delete" })) && run(api.deleteRecurring(i.id))
  const row = (i: RecurringItem) =>
    editing === i.id && i.interest ? (
      <li key={i.id} className="rec-edit">
        <RecurringForm
          draft={{ ...draftOf(i), apy: i.interest.apy?.source === "yours" ? String(i.interest.apy.percent) : "" }}
          interest={i.interest}
          cats={cats}
          cadences={data.cadences}
          submit="Save"
          onSave={async (d) => {
            const before = i.interest!.apy?.source === "yours" ? String(i.interest!.apy.percent) : ""
            const ok = await run(inTurn(() => api.saveRecurring(i.id, changed({ ...d, apy: undefined }, draftOf(i)))))
            if (ok && (d.apy ?? "") !== before) await run(api.saveApy(i.interest!.id, d.apy ?? ""))
            if (ok) setEditing(null)
            return ok
          }}
          onCancel={() => setEditing(null)}
        />
      </li>
    ) : editing === i.id ? (
      <li key={i.id} className="rec-edit">
        <RecurringForm draft={{ ...draftOf(i), followsActual: i.loan }} cats={cats} cadences={data.cadences} submit="Save" onSave={save(i.id, i)} onCancel={() => setEditing(null)} />
        {i.splittable && (
          <div className="split-section">
            {splitting === i.id ? (
              <SplitEditor item={i} loans={data.loans} run={run} onDone={() => setSplitting(null)} />
            ) : (
              <button type="button" className="btn-outline" onClick={() => setSplitting(i.id)}>
                Split between loans…
              </button>
            )}
          </div>
        )}
      </li>
    ) : (
      <li key={i.id} className={`rec ${i.active ? "" : "paused"}`}>
        <CategoryMark c={cat(i.category_id)} />
        <div className="grow">
          <div className="t">{i.name}</div>
          <div className="s">
            {i.interest ? `Monthly · ${i.interest.apy ? `${i.interest.apy.percent.toFixed(2)}% APY${i.interest.apy.source === "estimated" ? " (est.)" : ""}` : "No APY"}` : (CADENCE_LABEL[i.cadence] ?? i.cadence)}
            {" · "}
            <CategorySelect
              className="rec-cat"
              noMark
              cats={o.categories}
              kinds={[i.interest || i.amount_cents > 0 ? "income" : "expense"]}
              value={i.category_id}
              label={`Category for ${i.name}`}
              placeholder="No category"
              none="No category"
              onChange={(c) => setCategory(i.id, c)}
            />
            {i.active ? ` · Due ${within(shortDate(i.next_date))}` : " · Paused"}
          </div>
        </div>
        <div className={`num amt ${i.amount_cents > 0 ? "good" : ""}`}>
          {i.interest && "≈ "}
          {signed(shownCents(i))}
          {view !== "charge" && <span className="unit">{UNIT[view]}</span>}
        </div>
        {phone ? (
          <RowMenu
            label={`More for ${i.name}`}
            items={[
              { label: "Edit", onPick: () => setEditing(i.id) },
              { label: i.active ? "Pause" : "Resume", onPick: () => pause(i) },
              { label: "Delete", bad: true, onPick: () => remove(i) },
            ]}
          />
        ) : (
        <div className="btn-row">
          <button className="btn-outline" aria-label={`Edit ${i.name}`} onClick={() => setEditing(i.id)}>
            Edit
          </button>
          <button className="btn-ghost" aria-label={`${i.active ? "Pause" : "Resume"} ${i.name}`} onClick={() => pause(i)}>
            {i.active ? "Pause" : "Resume"}
          </button>
          <button className="btn-ghost bad" aria-label={`Delete ${i.name}`} onClick={() => remove(i)}>
            Delete
          </button>
        </div>
        )}
      </li>
    )

  return (
    <>
      <header className="head">
        <div className="head-left">
          <h1>Recurring</h1>
        </div>
        <div className="head-right">
          {data.hysa.some((h) => !h.tracked) && (
            <button className="btn-outline" onClick={() => setEditing("interest")}>
              Add interest
            </button>
          )}
          <button className="btn-accent" onClick={() => setEditing("new")}>
            Add recurring
          </button>
        </div>
      </header>
      {trouble}
      {editing === "interest" && (
        <FormCard title="Add interest" onClose={() => setEditing(null)}>
          <InterestForm
            accounts={data.hysa.filter((h) => !h.tracked)}
            onSave={async (f) => {
              const ok = await run(api.addInterest(f))
              if (ok) setEditing(null)
              return ok
            }}
            onCancel={() => setEditing(null)}
          />
        </FormCard>
      )}
      {editing === "new" && (
        <FormCard title="New recurring item" onClose={() => setEditing(null)}>
          <RecurringForm
            draft={{ name: "", amount: "", direction: "out", cadence: "monthly", next_date: o.today, category_id: "", active: true }}
            cats={cats}
            cadences={data.cadences}
            submit="Add"
            onSave={save(null)}
            onCancel={() => setEditing(null)}
          />
        </FormCard>
      )}

      <div className="kpis">
        <div className="kpi">
          <span className="label">Due in the next 30 days</span>
          <span className="value num">{money(sum.due_out_cents)}</span>
          <span className="sub">{sum.due_in_cents ? `${money(sum.due_in_cents)} coming in` : "Bills due soon"}</span>
        </div>
        <div className="kpi">
          <span className="label">Next up</span>
          <span className="value num">{sum.next ? money(sum.next.amount_cents) : "—"}</span>
          <span className="sub">{sum.next ? `${sum.next.name} · ${shortDate(sum.next.date)}` : data.suggestions.length ? `${data.suggestions.length} to confirm below` : "No bills yet"}</span>
        </div>
        <div className="kpi">
          <span className="label">{view === "month" ? "Net per month" : "Net per year"}</span>
          <span className={`value num ${totals.in - totals.out > 0 ? "good" : ""}`}>{signed(totals.in - totals.out)}</span>
          <span className="sub">
            {totals.in ? `${money(totals.in)} in · ` : ""}
            {money(totals.out)} out
          </span>
        </div>
      </div>

      <FoldCard id="re-tracking" title="Tracking" head={<><div className="btn-row">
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
          </div></>}>
        {data.items.length === 0 && <div className="empty">Nothing yet. Track a suggestion below or add one yourself</div>}
        <ul className="rec-list">{sorted.map(row)}</ul>
      </FoldCard>

      {data.suggestions.length > 0 && (
        <FoldCard id="re-suggested" title="Looks recurring">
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
                      {CADENCE_LABEL[s.cadence]} · Seen {s.count} times · Next around {within(shortDate(s.next_date))}
                    </div>
                  </div>
                  <div className={`num amt ${s.amount_cents > 0 ? "good" : ""}`}>{signed(s.amount_cents)}</div>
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
        </FoldCard>
      )}
    </>
  )
}
