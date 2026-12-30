import { useEffect, useId, useMemo, useRef, useState } from "react"
import { api, type Category } from "../api"
import { CategoryMark, COLORS } from "./CategoryMark"
import { parentsOf, pickerOrder } from "../categories"
import { Popover } from "./Popover"

type Kind = Category["kind"]
const KIND_LABEL: Record<Kind, string> = { expense: "Spending", income: "Income", transfer: "Other" }
const NONE: number[] = []
const ALL: Kind[] = ["expense", "income", "transfer"]
/** Sent when a menu makes a category, so the app reloads its list. */
export const CATEGORY_MADE = "lumaurel:category-made"

type Option = { key: string; id: number | null | "new"; name: string; c?: Category }

interface Props {
  cats: Category[]
  value: number | null | ""
  onChange: (id: number | null) => void
  /** What it's for, to screen readers. */
  label: string
  placeholder?: string
  /** What having no category is called, where that's a choice. */
  none?: string
  /** The kinds on offer, in order. */
  kinds?: Kind[]
  /** Ones not to offer. */
  without?: number[]
  /** No making one here: the form around it does that. */
  noNew?: boolean
  /** Looks for the button other than a field's. */
  className?: string
  /** Only the name on the button, where the category's icon is already beside it. */
  noMark?: boolean
}

/** The one menu every category is picked from: type to find one, or make a new one at the bottom. */
export function CategorySelect({ cats, value, onChange, label, placeholder = "Choose category", none, kinds = ALL, without = NONE, noNew, className, noMark }: Props) {
  const button = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState<{ q: string } | null>(null)
  // One made here, until the app's own list has it.
  const [made, setMade] = useState<Category | null>(null)
  const all = useMemo(() => (made && !cats.some((c) => c.id === made.id) ? [...cats, made] : cats), [cats, made])
  const picked = value === "" || value == null ? undefined : all.find((c) => c.id === value)
  const close = (refocus: boolean) => {
    setOpen(null)
    if (refocus) button.current?.focus()
  }
  const pick = (id: number | null) => {
    close(true)
    if (id !== (value === "" ? null : value)) onChange(id)
  }
  return (
    <>
      <button
        ref={button}
        type="button"
        className={className ?? "select cat-select"}
        aria-label={picked ? `${label}: ${picked.name}` : className ? label : `${label}: ${placeholder}`}
        aria-haspopup="dialog"
        aria-expanded={!!open}
        onClick={() => setOpen((o) => (o ? null : { q: "" }))}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" || e.key === "ArrowUp") {
            e.preventDefault()
            setOpen({ q: "" })
          } else if (e.key.length === 1 && e.key !== " " && !e.metaKey && !e.ctrlKey && !e.altKey) {
            // Typing opens it with that letter already in the search.
            e.preventDefault()
            setOpen({ q: e.key })
          }
        }}
      >
        {picked && !noMark && <CategoryMark c={picked} />}
        <span className={picked || className ? "cat-select-name" : "cat-select-name muted"}>{picked?.name ?? placeholder}</span>
      </button>
      {open && button.current && (
        <Popover anchor={button.current} onClose={close} className="cat-pop">
          <Menu
            cats={all}
            value={value === "" ? null : value}
            label={label}
            none={none}
            kinds={kinds}
            without={without}
            noNew={noNew}
            start={open.q}
            onPick={pick}
            onMade={(c) => {
              setMade(c)
              window.dispatchEvent(new Event(CATEGORY_MADE))
              pick(c.id)
            }}
          />
        </Popover>
      )}
    </>
  )
}

function Menu({ cats, value, label, none, kinds, without, noNew, start, onPick, onMade }: { cats: Category[]; value: number | null; label: string; none?: string; kinds: Kind[]; without: number[]; noNew?: boolean; start: string; onPick: (id: number | null) => void; onMade: (c: Category) => void }) {
  const id = useId()
  const [q, setQ] = useState(start)
  const [making, setMaking] = useState(false)
  const search = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const want = q.trim().toLowerCase()
  const groups = kinds.map((kind) => ({
    kind,
    options: pickerOrder(cats)
      .filter((c) => (c.kind === kind || (c.id === value && !kinds.includes(c.kind) && kind === kinds[0])) && (!c.archived || c.id === value) && !without.includes(c.id) && c.name.toLowerCase().includes(want))
      .map((c): Option => ({ key: String(c.id), id: c.id, name: c.name, c })),
  }))
  const found = groups.flatMap((g) => g.options)
  // Transfers are built in, so there's no making more of them.
  const canMake = !noNew && kinds.some((k) => k !== "transfer")
  const exact = cats.some((c) => c.name.toLowerCase() === want)
  const options: Option[] = [...(none && !want ? [{ key: "none", id: null, name: none }] : []), ...found, ...(canMake && !exact ? [{ key: "new", id: "new" as const, name: want ? `New category “${q.trim()}”` : "New category" }] : [])]
  // Enter takes a name that starts with what you typed before one that only has it inside.
  const best = () => (want ? (found.find((o) => o.name.toLowerCase().startsWith(want)) ?? options[0]) : (options.find((o) => o.id === value) ?? options[0]))
  const [at, setAt] = useState<string | null>(null)
  const active = options.find((o) => o.key === at) ?? best()

  useEffect(() => {
    // On a touch screen the keyboard would cover the list; tap the search box if you want it.
    if (start || !window.matchMedia?.("(pointer: coarse)").matches) search.current?.focus()
    else list.current?.focus()
  }, [start, making])
  useEffect(() => {
    list.current?.querySelector('[data-active="true"]')?.scrollIntoView?.({ block: "nearest" })
  }, [active?.key, making])

  if (making) return <NewCategory cats={cats} name={exact ? "" : q.trim()} kinds={kinds.filter((k) => k !== "transfer")} onBack={() => setMaking(false)} onMade={onMade} />

  const take = (o: Option | undefined) => (o?.id === "new" ? setMaking(true) : o && onPick(o.id))
  const row = (o: Option) => (
    <div
      key={o.key}
      id={`${id}-${o.key}`}
      role="option"
      aria-selected={o.id === value}
      data-active={o.key === active?.key}
      className={o.id === "new" ? "pop-item cat-new" : "pop-item"}
      onPointerMove={() => o.key !== active?.key && setAt(o.key)}
      onClick={() => take(o)}
    >
      {o.c ? <CategoryMark c={o.c} /> : o.id === "new" ? <span className="cat-icon" aria-hidden="true">+</span> : null}
      <span className="grow">
        {o.name}
        {o.c && parentsOf(o.c, cats).length > 0 && <span className="muted"> ({parentsOf(o.c, cats).map((p) => p.name).join(", ")})</span>}
      </span>
      {o.id === value && (
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M2.5 7.5l3 3 6-7" />
        </svg>
      )}
    </div>
  )
  const shown = groups.filter((g) => g.options.length)
  return (
    <div
      className="cat-menu"
      role="dialog"
      aria-label={label}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault()
          return take(active)
        }
        const step = { ArrowDown: 1, ArrowUp: -1 }[e.key]
        if (!step || !options.length) return
        e.preventDefault()
        setAt(options[(options.findIndex((o) => o.key === active?.key) + step + options.length) % options.length].key)
      }}
    >
      <input
        ref={search}
        className="input"
        role="combobox"
        aria-label={`Find a category`}
        aria-expanded="true"
        aria-controls={`${id}-list`}
        aria-activedescendant={active && `${id}-${active.key}`}
        autoComplete="off"
        placeholder="Find a category"
        value={q}
        onChange={(e) => {
          setQ(e.target.value)
          setAt(null)
        }}
      />
      <div className="pop-list" role="listbox" id={`${id}-list`} aria-label="Categories" tabIndex={-1} aria-activedescendant={active && `${id}-${active.key}`} ref={list}>
        {options[0]?.id === null && row(options[0])}
        {shown.map((g) => (
          <div key={g.kind} role="group" aria-label={KIND_LABEL[g.kind]}>
            {shown.length > 1 && (
              <div className="filter-group" aria-hidden="true">
                {KIND_LABEL[g.kind]}
              </div>
            )}
            {g.options.map(row)}
          </div>
        ))}
        {want && !found.length && <div className="pop-none muted">No category called that</div>}
        {options[options.length - 1]?.id === "new" && row(options[options.length - 1])}
      </div>
    </div>
  )
}

function NewCategory({ cats, name: start, kinds, onBack, onMade }: { cats: Category[]; name: string; kinds: Kind[]; onBack: () => void; onMade: (c: Category) => void }) {
  const [name, setName] = useState(start)
  const [kind, setKind] = useState(kinds[0])
  const [error, setError] = useState("")
  const [busy, setBusy] = useState(false)
  return (
    <form
      className="cat-make"
      aria-label="New category"
      onSubmit={async (e) => {
        e.preventDefault()
        if (busy) return
        setBusy(true)
        // A color no other category has yet, while there is one.
        const color = COLORS.find((x) => !cats.some((c) => c.color.toLowerCase() === x)) ?? COLORS[cats.length % COLORS.length]
        try {
          const r = await api.createCategory({ name, kind, color, icon: "", parents: "" })
          onMade({ id: r.id, key: null, name: name.trim(), kind, color, icon: null })
        } catch (x) {
          setError((x as Error).message)
          setBusy(false)
        }
      }}
    >
      <strong>New category</strong>
      <input className="input" autoFocus maxLength={40} aria-label="Name" placeholder="Pets" value={name} onChange={(e) => (setName(e.target.value), setError(""))} />
      {kinds.length > 1 && (
        <div className="seg" role="group" aria-label="Kind">
          {kinds.map((k) => (
            <button type="button" key={k} aria-pressed={kind === k} onClick={() => setKind(k)}>
              {KIND_LABEL[k]}
            </button>
          ))}
        </div>
      )}
      {error && (
        <span className="bad" role="alert">
          {error}
        </span>
      )}
      <div className="btn-row">
        <button className="btn-accent" disabled={!name.trim() || busy}>
          Add
        </button>
        <button type="button" className="btn-ghost" onClick={onBack}>
          Back
        </button>
      </div>
    </form>
  )
}
