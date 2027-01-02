import { useEffect, useRef, useState, type ReactNode } from "react"
import type { Account, Category } from "../api"
import { dateRange } from "../format"
import { childrenOf, hiddenText, isPicked, isShown, partlyPicked, partlyShown, pick, pickedText, show } from "../categories"
import { categoryLabel } from "./CategoryMark"

/** A button that opens a list of choices. `on`: it's leaving something out, which shows on the button. `clear` puts it back to showing everything. */
export function FilterMenu({ label, text, disabled, clear, clearText = "Show all", on = !!clear, note, done, link, children }: { clearText?: string; /** Opened by a plain link. */ link?: boolean; /** Shown above the choices. */ note?: string; /** A button that closes it. */ done?: boolean; label: string; text: string; disabled?: boolean; clear?: () => void; on?: boolean; children: ReactNode | ((close: () => void) => ReactNode) }) {
  const [open, setOpen] = useState(false)
  const box = useRef<HTMLDivElement>(null)
  const pop = useRef<HTMLDivElement>(null)
  // Near the bottom of the screen, the page moves up to show all of it.
  useEffect(() => {
    if (open) pop.current?.scrollIntoView?.({ block: "nearest" })
  }, [open])
  const focusButton = () => box.current?.querySelector<HTMLElement>("button")?.focus()
  // A click or Tab elsewhere, or Esc, closes it.
  useEffect(() => {
    if (!open) return
    const away = (e: Event) => {
      const [to, me] = [e.target as Node, box.current]
      // Clicking a label's text focuses the page around the menu; that isn't leaving it.
      if (!me || me.contains(to) || (e.type === "focusin" && to.contains(me))) return
      // In the phone's sheet, closing the list would move this button from under the finger before it's pressed.
      const button = to instanceof Element && to.closest("a.btn-outline")
      if (button && button.closest("dialog")) return
      setOpen(false)
      // The tap that puts the menu away does only that, not what's under it (a transaction, say). Another menu opens.
      if (e.type !== "mousedown" || button || (to instanceof Element && to.closest(".filter-menu, .sheet-foot, .sheet-head, dialog.panel"))) return
      const swallow = (c: Event) => {
        c.stopPropagation()
        c.preventDefault()
      }
      window.addEventListener("click", swallow, { capture: true, once: true })
      window.addEventListener("mouseup", () => setTimeout(() => window.removeEventListener("click", swallow, true)), { once: true })
    }
    const esc = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return
      setOpen(false)
      focusButton()
    }
    document.addEventListener("mousedown", away)
    document.addEventListener("focusin", away)
    document.addEventListener("keydown", esc)
    return () => {
      document.removeEventListener("mousedown", away)
      document.removeEventListener("focusin", away)
      document.removeEventListener("keydown", esc)
    }
  }, [open])
  return (
    <div className="filter-menu" ref={box}>
      <button type="button" className={link ? "link-btn small" : on && !disabled ? "select on" : "select"} aria-label={`${label}: ${text}`} aria-expanded={open && !disabled} disabled={disabled} onClick={() => setOpen((o) => !o)}>
        {text}
      </button>
      {open && !disabled && (
        <div
          className="filter-pop"
          ref={pop}
          role="group"
          aria-label={label}
          onKeyDown={(e) => {
            // The arrows go from one tick box to the next.
            const at = e.target as HTMLInputElement
            if ((e.key !== "ArrowDown" && e.key !== "ArrowUp") || (at.type !== "checkbox" && at.type !== "search")) return
            e.preventDefault()
            const all = [...e.currentTarget.querySelectorAll<HTMLInputElement>('input[type="checkbox"], input[type="search"]')]
            all[all.indexOf(at) + (e.key === "ArrowDown" ? 1 : -1)]?.focus()
          }}
        >
          {note && <p className="hint">{note}</p>}
          <div className="filter-list">
            {typeof children === "function"
              ? children(() => {
                  setOpen(false)
                  focusButton()
                })
              : children}
          </div>
          {done && (
            <button
              type="button"
              className="link-btn small"
              onClick={() => {
                setOpen(false)
                focusButton()
              }}
            >
              Done
            </button>
          )}
          {clear && (
            <button
              type="button"
              className="link-btn small"
              onClick={() => {
                clear()
                focusButton()
              }}
            >
              {clearText}
            </button>
          )}
        </div>
      )}
    </div>
  )
}

export function Check({ on, some, sub, onChange, children }: { on: boolean; /** Part of what's in it is ticked. */ some?: boolean; /** Under the one above. */ sub?: boolean; onChange: (on: boolean) => void; children: ReactNode }) {
  return (
    <label className={sub ? "sub" : undefined}>
      <input
        ref={(box) => {
          if (box) box.indeterminate = !!some
        }}
        type="checkbox" checked={on} onChange={(e) => onChange(e.target.checked)} />
      <span>{children}</span>
    </label>
  )
}

/** What a transaction can be, by the server's name for it. */
const TYPES = [
  { key: "expense", label: "Spending" },
  { key: "income", label: "Income" },
  { key: "transfer", label: "Transfers" },
  { key: "refund", label: "Refunds" },
  { key: "interest", label: "Interest" },
  { key: "fee", label: "Fees" },
  { key: "investment", label: "Trades" },
]

/** The types to leave out that an address lists ("transfer.refund"), in the menu's order. */
export const hiddenIn = (s: string | null) => TYPES.map((t) => t.key).filter((k) => s?.split(".").includes(k))

/** Untick the types you don't want in the list. */
export function TypeFilter({ hidden, onChange, trades, disabled }: { hidden: string[]; onChange: (hidden: string[]) => void; /** Trades can be in this list at all. */ trades: boolean; disabled?: boolean }) {
  const types = TYPES.filter((t) => trades || t.key !== "investment")
  const off = types.filter((t) => hidden.includes(t.key))
  const text = disabled || off.length === 0 ? "All types" : off.length === types.length - 1 ? `Only ${types.find((t) => !off.includes(t))!.label.toLowerCase()}` : off.length === 1 ? `${off[0].label} hidden` : `${off.length} types hidden`
  return (
    <FilterMenu label="Types" text={text} disabled={disabled} clear={off.length ? () => onChange([]) : undefined}>
      {types.map((t) => (
        <Check key={t.key} on={!hidden.includes(t.key)} onChange={(on) => onChange(on ? hidden.filter((k) => k !== t.key) : [...hidden, t.key])}>
          {t.label}
        </Check>
      ))}
    </FilterMenu>
  )
}

/** The categories an address lists ("3.12.none"; "3x" is 3 without the ones under it). */
export const categoriesIn = (s: string | null) => [...new Set((s ?? "").split(".").filter((c) => c === "none" || /^[1-9]\d{0,8}x?$/.test(c)))]

/** Tick the categories to show; with none ticked, everything shows. One brings the ones under it, which can be unticked. */
export function CategoryFilter({ cats, picked, onChange, disabled }: { cats: Category[]; picked: string[]; onChange: (picked: string[]) => void; disabled?: boolean }) {
  return (
    <FilterMenu label="Categories" text={disabled ? "All categories" : pickedText(picked, cats)} disabled={disabled} clear={picked.length ? () => onChange([]) : undefined}>
      <CategoryChecks
        cats={cats}
        on={(id) => isPicked(id, picked, cats)}
        some={(id) => partlyPicked(id, picked, cats)}
        set={(id, on) => onChange(id !== "none" ? pick(id, on, picked, cats) : on ? [...picked, id] : picked.filter((p) => p !== id))}
      />
    </FilterMenu>
  )
}

/** Which categories Overview shows. Ticked are the ones there now; the first change keeps the rest of them. */
export function FeaturedPicker({ cats, picked, shown, onChange }: { cats: Category[]; picked: string[]; shown: string[]; onChange: (ids: string[]) => void }) {
  return (
    <FilterMenu link label="Featured categories" text="Customize" note={picked.length ? "Tick what to show here" : "Showing the biggest. Change any to pick your own"} clear={picked.length ? () => onChange([]) : undefined} clearText="Show the biggest instead">
      <CategoryChecks cats={cats} on={(id) => shown.includes(id)} some={() => false} set={(id, on) => onChange(on ? [...shown, id] : shown.filter((s) => s !== id))} />
    </FilterMenu>
  )
}

/** Untick the categories to leave out. */
export function CategoryHider({ cats, hidden, onChange }: { cats: Category[]; hidden: string[]; onChange: (hidden: string[]) => void }) {
  return (
    <FilterMenu label="Categories" text={hidden.length ? `Without ${hiddenText(hidden, cats)}` : "All categories"} note="Untick what to leave out" clear={hidden.length ? () => onChange([]) : undefined}>
      <CategoryChecks
        cats={cats}
        on={(id) => isShown(id, hidden, cats)}
        some={(id) => partlyShown(id, hidden, cats)}
        set={(id, on) => onChange(show(id, on, hidden, cats))}
      />
    </FilterMenu>
  )
}

function CategoryChecks({ cats, on, some, set }: { cats: Category[]; on: (id: string) => boolean; some: (id: string) => boolean; set: (id: string, on: boolean) => void }) {
  const [find, setFind] = useState("")
  const q = find.trim().toLowerCase()
  const has = (name: string) => name.toLowerCase().includes(q)
  const check = (c: Category, parent?: number) => {
    const id = String(c.id)
    return (
      <Check key={`${parent ?? ""}-${id}`} sub={parent != null} on={on(id)} some={some(id)} onChange={(v) => set(id, v)}>
        {`${categoryLabel(c)}${c.archived ? " (archived)" : ""}`}
      </Check>
    )
  }
  const kinds = (["expense", "income", "transfer"] as const).map((kind) => ({
    kind,
    name: kind === "expense" ? "Spending" : kind === "income" ? "Income" : "Other",
    // Looking for one shows it with what it's under, or with all that's under it.
    groups: cats
      .filter((c) => c.kind === kind && !c.parent_ids?.length)
      .map((c) => ({ c, under: childrenOf(c.id, cats).filter((x) => has(c.name) || has(x.name)) }))
      .filter(({ c, under }) => has(c.name) || under.length),
  }))
  return (
    <>
      <input type="search" className="input filter-find" placeholder="Find a category" aria-label="Find a category" value={find} onChange={(e) => setFind(e.target.value)} />
      {has("Uncategorized") && (
        <Check on={on("none")} onChange={(v) => set("none", v)}>
          Uncategorized
        </Check>
      )}
      {kinds.map(({ kind, name, groups }) =>
        groups.length ? (
          <div key={kind} role="group" aria-label={name}>
            <div className="filter-group" aria-hidden="true">{name}</div>
            {groups.flatMap(({ c, under }) => [check(c), ...under.map((x) => check(x, c.id))])}
          </div>
        ) : null,
      )}
      {!has("Uncategorized") && kinds.every((k) => !k.groups.length) && <p className="hint">No category called that</p>}
    </>
  )
}

/** Tick the accounts to show; with none ticked, everything shows. `missing`: the name of one that isn't in the list (it was closed). */
export function AccountFilter({ accounts, picked, onChange, missing }: { accounts: Account[]; picked: string[]; onChange: (picked: string[]) => void; missing?: string }) {
  const gone = picked.filter((id) => !accounts.some((a) => a.id === id))
  const goneName = (picked.length === 1 && missing) || "Closed account"
  const text = picked.length === 0 ? "All accounts" : picked.length === 1 ? (accounts.find((a) => a.id === picked[0])?.name ?? goneName) : `${picked.length} accounts`
  const check = (id: string, name: string) => (
    <Check key={id} on={picked.includes(id)} onChange={(on) => onChange(on ? [...picked, id] : picked.filter((k) => k !== id))}>
      {name}
    </Check>
  )
  return (
    <FilterMenu label="Accounts" text={text} clear={picked.length ? () => onChange([]) : undefined}>
      {gone.map((id) => check(id, goneName))}
      {[...new Set(accounts.map((a) => a.group_label))].map((group) => (
        <div key={group} role="group" aria-label={group}>
          <div className="filter-group" aria-hidden="true">{group}</div>
          {accounts.filter((a) => a.group_label === group).map((a) => check(a.id, a.name))}
        </div>
      ))}
    </FilterMenu>
  )
}

/** Amounts to show: keys of AMOUNTS, and "custom" for your own from and to. */
export type Amounts = { keys: string[]; min?: string; max?: string }

const AMOUNTS = [
  { key: "25", label: "Under $25", min: "", max: "24.99" },
  { key: "100", label: "$25 to $100", min: "25", max: "100" },
  { key: "500", label: "$100 to $500", min: "100", max: "500" },
  { key: "up", label: "$500 and up", min: "500", max: "" },
]

/** "$1,250.50" as "1250.50"; "" for what isn't an amount. */
const plain = (s?: string) => {
  const typed = (s ?? "").replace(/[$\s]/g, "")
  if (typed.includes(",") && !/^\d{1,3}(,\d{3})+(\.\d*)?$/.test(typed)) return ""
  const v = typed.replace(/,/g, "")
  return /^(\d+\.?\d{0,2}|\.\d{1,2})$/.test(v) ? v : ""
}
const isBad = (s?: string) => !!s?.trim() && !plain(s)

/** The amounts an address asks for: ?amount=25.up, or your own ?min=…&max=…. */
export function amountsIn(p: URLSearchParams): Amounts {
  const [min, max] = [p.get("min") ?? "", p.get("max") ?? ""]
  const keys = AMOUNTS.map((a) => a.key).filter((k) => p.get("amount")?.split(".").includes(k))
  return min || max ? { keys: [...keys, "custom"], min, max } : { keys }
}

/** What the server is asked for: "0-24.99,500-". */
export function rangesOf(a: Amounts): string | undefined {
  const ranges = AMOUNTS.filter((r) => a.keys.includes(r.key)).map((r) => `${r.min}-${r.max}`)
  const [min, max] = [plain(a.min), plain(a.max)]
  if (a.keys.includes("custom") && (min || max)) ranges.push(`${min}-${max}`)
  return ranges.join(",") || undefined
}

/** Tick the amounts to show; Custom takes your own. With none ticked, everything shows. */
export function AmountFilter({ value, onChange }: { value: Amounts; onChange: (a: Amounts) => void }) {
  const { keys } = value
  const custom = keys.includes("custom")
  const [min, max] = [plain(value.min), plain(value.max)]
  const own = min && max ? `$${min} to $${max}` : min ? `$${min} and up` : max ? `Up to $${max}` : "Custom amount"
  // Neighbors read as one range: "$100 and up".
  const ticked = AMOUNTS.flatMap((a, i) => (keys.includes(a.key) ? [i] : []))
  const [lo, hi] = [ticked[0], ticked[ticked.length - 1]]
  const joined = ticked.length > 1 && !custom && hi - lo === ticked.length - 1
  const span = !joined ? "" : lo === 0 && hi === AMOUNTS.length - 1 ? "Any amount" : lo === 0 ? `Up to $${AMOUNTS[hi].max}` : hi === AMOUNTS.length - 1 ? `$${AMOUNTS[lo].min} and up` : `$${AMOUNTS[lo].min} to $${AMOUNTS[hi].max}`
  const text = keys.length === 0 ? "Any amount" : joined ? span : keys.length > 1 ? `${keys.length} amounts` : custom ? own : AMOUNTS.find((a) => a.key === keys[0])!.label
  const check = (key: string, label: string) => (
    <Check key={key} on={keys.includes(key)} onChange={(on) => onChange({ ...value, keys: on ? [...keys, key] : keys.filter((k) => k !== key) })}>
      {label}
    </Check>
  )
  return (
    <FilterMenu label="Amounts" text={text} clear={keys.length ? () => onChange({ keys: [] }) : undefined}>
      {AMOUNTS.map((a) => check(a.key, a.label))}
      {check("custom", "Custom")}
      {custom && (
        <div className="filter-range">
          <input className="input" inputMode="decimal" aria-label="Lowest amount" placeholder="$ from" aria-invalid={isBad(value.min)} value={value.min ?? ""} onChange={(e) => onChange({ ...value, min: e.target.value })} />
          <span className="muted">to</span>
          <input className="input" inputMode="decimal" aria-label="Highest amount" placeholder="$ to" aria-invalid={isBad(value.max)} value={value.max ?? ""} onChange={(e) => onChange({ ...value, max: e.target.value })} />
        </div>
      )}
    </FilterMenu>
  )
}

export type When = { key: string; from?: string; to?: string }

const WHENS = [
  { key: "", label: "Any date" },
  { key: "month", label: "This month" },
  { key: "last", label: "Last month" },
  { key: "90", label: "Last 90 days" },
  { key: "year", label: "This year" },
  { key: "custom", label: "Custom" },
]

/** The dates to show: one of these, or your own from and to. */
export function DateFilter({ value, onChange }: { value: When; onChange: (w: When) => void }) {
  const { from, to } = value
  const own = from && to ? dateRange(from, to) : from ? `From ${dateRange(from, null)}` : to ? `Until ${dateRange(to, null)}` : "Custom dates"
  const text = value.key === "custom" ? own : (WHENS.find((w) => w.key === value.key)?.label ?? "Any date")
  return (
    <FilterMenu label="Dates" text={text} on={!!value.key}>
      {(close) => (
        <>
      {WHENS.map((w) => (
        // A tap picks it and is done; the arrow keys go through them with the menu open.
        <label key={w.key} onClick={(e) => e.detail > 0 && w.key !== "custom" && (e.preventDefault(), onChange({ ...value, key: w.key }), close())}>
          <input type="radio" name="dates" checked={value.key === w.key} onChange={() => onChange({ ...value, key: w.key })} />
          <span>{w.label}</span>
        </label>
      ))}
      {value.key === "custom" && (
        <div className="filter-range dates">
          <input className="input" type="date" aria-label="From" max={to || undefined} value={from ?? ""} onChange={(e) => onChange({ ...value, from: e.target.value })} />
          <span className="muted">to</span>
          <input className="input" type="date" aria-label="To" min={from || undefined} value={to ?? ""} onChange={(e) => onChange({ ...value, to: e.target.value })} />
        </div>
      )}
        </>
      )}
    </FilterMenu>
  )
}
