import { useEffect, useState } from "react"
import { api, type Category, type Txn } from "../api"
import { money, toInput } from "../format"
import { CategorySelect } from "./CategorySelect"

interface Line {
  category_id: number | ""
  amount: string
}

/** "12.50", "$1,200" → cents; NaN when it isn't an amount (the server takes the same ones). Blank is 0. */
export function lineCents(amount: string): number {
  const typed = amount.replace(/[$\s]/g, "").replace("−", "-")
  // Commas only where they group thousands: "12,50" isn't 1,250.
  if (typed.includes(",") && !/^[+-]?\d{1,3}(,\d{3})+(\.\d*)?$/.test(typed)) return NaN
  const v = typed.replace(/,/g, "")
  if (v === "") return 0
  return /^[+-]?(\d+(\.\d{0,2})?|\.\d{1,2})$/.test(v) ? Math.round(Math.abs(Number(v)) * 100) : NaN
}

/** Where the lines stand against the transaction's total. */
export function splitStatus(total: number, lines: Line[]): { left: number; /** Something typed isn't an amount. */ wrong: boolean; /** Something isn't filled in yet. */ missing: boolean; few: boolean; /** Two lines are in the same category. */ same: boolean; ready: boolean } {
  const used = lines.filter((l) => l.category_id !== "" || l.amount.trim() !== "")
  const cents = used.map((l) => lineCents(l.amount))
  const wrong = cents.some(Number.isNaN)
  const missing = used.some((l) => l.category_id === "" || lineCents(l.amount) === 0)
  const left = total - cents.reduce((s, c) => s + (Number.isNaN(c) ? 0 : c), 0)
  const few = used.length < 2
  const picked = used.map((l) => l.category_id).filter((c) => c !== "")
  const same = new Set(picked).size < picked.length
  return { left, wrong, missing, few, same, ready: !wrong && !missing && !few && !same && left === 0 }
}

interface Props {
  t: Txn
  categories: Category[]
  onCancel: () => void
  run: (p: Promise<{ message: string }>) => Promise<boolean>
}

/** Split one transaction across categories; the lines must add up to it exactly. */
export function SplitEditor({ t, categories, onCancel, run }: Props) {
  const total = Math.abs(t.amount_cents)
  const [lines, setLines] = useState<Line[] | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    let live = true
    if (t.split_count === 0) {
      setLines([
        { category_id: t.category_id ?? "", amount: toInput(total) },
        { category_id: "", amount: "" },
      ])
      return
    }
    api
      .splits(t.id)
      .then((s) => live && setLines(s.lines.map((l) => ({ category_id: l.category_id, amount: toInput(l.amount_cents) }))))
      .catch((e: Error) => live && setError(e.message))
    return () => {
      live = false
    }
  }, [t.id, t.split_count, t.category_id, total])

  if (error) return <div className="hint">Couldn't load the split: {error}</div>
  if (!lines) return <div className="hint">Loading…</div>

  const { left, wrong, missing, few, same, ready } = splitStatus(total, lines)
  const set = (i: number, l: Partial<Line>) => setLines(lines.map((x, j) => (j === i ? { ...x, ...l } : x)))
  const fill = (i: number) => {
    const others = lines.reduce((s, l, j) => s + (j === i ? 0 : lineCents(l.amount) || 0), 0)
    set(i, { amount: total - others > 0 ? toInput(total - others) : "" })
  }
  const save = () =>
    run(
      api.saveSplits(
        t.id,
        lines.filter((l) => l.category_id !== "" && l.amount.trim() !== "").map((l) => ({ category_id: Number(l.category_id), amount: l.amount })),
      ),
    )

  return (
    <div
      className="split-editor"
      onKeyDown={(e) => {
        // Escape leaves the split, not the whole panel.
        if (e.key !== "Escape") return
        e.preventDefault()
        e.stopPropagation()
        onCancel()
      }}
    >
      {lines.map((l, i) => (
        <div className="split-row" key={i}>
          <CategorySelect cats={categories} value={l.category_id} label={`Line ${i + 1} category`} kinds={t.amount_cents < 0 ? ["expense", "transfer"] : undefined} onChange={(c) => set(i, { category_id: c ?? "" })} />
          <input
            className="input num"
            aria-label={`Line ${i + 1} amount`}
            inputMode="decimal"
            placeholder="0.00"
            value={l.amount}
            onChange={(e) => set(i, { amount: e.target.value })}
          />
          <button className="btn-ghost split-rest" title="Put what's left here" aria-label={`Rest: put what's left in line ${i + 1}`} onClick={() => fill(i)}>
            Rest
          </button>
          <button
            className="icon-btn"
            aria-label={`Remove line ${i + 1}`}
            disabled={lines.length <= 2}
            onClick={() => setLines(lines.filter((_, j) => j !== i))}
          >
            ✕
          </button>
        </div>
      ))}
      <button className="link-btn" onClick={() => setLines([...lines, { category_id: "", amount: "" }])}>
        + Add a line
      </button>
      {/* Red only for a mistake, not for what you haven't got to yet. */}
      <div className={`hint num ${wrong || same || left < 0 ? "bad" : ""}`} role="status">
        {wrong
          ? "Type amounts like 12.50"
          : same
            ? "Pick a different category for each line"
          : left < 0
            ? `${money(-left)} too much`
            : left > 0
              ? `${money(left)} left to assign`
              : few
                ? "Pick a second category and move some of the amount to it"
                : missing
                  ? "Each line needs a category and an amount"
                  : "Adds up exactly"}
      </div>
      <div className="btn-row">
        <button className="btn-accent" disabled={!ready} onClick={save}>
          Save split
        </button>
        {t.split_count > 0 && (
          <button className="btn-outline" onClick={() => run(api.removeSplit(t.id))}>
            Remove split
          </button>
        )}
        <button className="btn-outline" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </div>
  )
}
