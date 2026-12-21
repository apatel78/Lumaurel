import { useEffect, useRef, useState } from "react"
import { flushSync } from "react-dom"
import { AppearancePicker, CategoryMark } from "../components/CategoryMark"
import { api, tabCache, type CategoryFull, type SettingsInfo } from "../api"
import { Failed, Loading, PageHead } from "../components/Bits"
import { confirmDialog } from "../confirm"
import { askForPasskey } from "../demo"
import { isRounded, setRounded } from "../format"
import type { PageProps } from "./types"

/** Settings that reach banks, files or sign-in. */
const SHUT_WHILE_LOCKED = ["/settings/connections", "/settings/import", "/settings/export", "/settings/security"]

export function SettingsPage({ version }: PageProps) {
  const [d, setD] = useState<SettingsInfo | null>(null)
  const [error, setError] = useState<string | null>(null)
  // Locked into demo mode: the settings that reach banks, files or sign-in stay shut.
  const [locked, setLocked] = useState(false)
  useEffect(() => {
    api.settings().then(setD, (e: Error) => setError(e.message))
    api.demoLock().then((l) => setLocked(l.locked), () => {})
  }, [version])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const items: [string, string, string][] = [
    ["#/settings/general", "General", "Display and other app-wide options"],
    ["#/settings/categories", "Categories", "Categorize spending and income"],
    ["#/rules", "Autosort", "Autocategorize transactions when they appear"],
    ["#/recurring", "Recurring", "Edit bills and income that repeat"],
    ["/settings/connections", "Connections", "Manage financial institutions"],
    ["/settings/import", "Import Data", "Add CSV files from unsupported financial institutions"],
    ["/settings/export", "Export Data", "Download your data as a CSV file"],
    ["/settings/security", "Security", "Manage passkeys, devices, and recovery codes"],
  ]
  return (
    <>
      <PageHead title="Settings" />
      {d.dev_auth_bypass && (
        <div className="demo-banner warn-banner">
          Sign-in is turned off for local development (DEV_AUTH_BYPASS). This build refuses to start that way in production.
        </div>
      )}
      <div className="settings-grid">
        {items.map(([href, label, sub]) =>
          locked && SHUT_WHILE_LOCKED.includes(href) ? (
            <div key={href} className="card settings-item locked" aria-disabled="true">
              <strong>{label}</strong>
              <span className="muted">Locked while demo mode is on</span>
            </div>
          ) : (
            <a key={href} className="card settings-item" href={href}>
              <strong>{label}</strong>
              <span className="muted">{sub}</span>
            </a>
          ),
        )}
      </div>
      <form method="post" action="/logout" onSubmit={() => tabCache.clear()}>
        <button className="btn-ghost bad">Sign out</button>
      </form>
    </>
  )
}

/** App-wide options that aren't about money data. More will live here over time. */
export function GeneralPage({ run }: PageProps) {
  const [lock, setLock] = useState<{ required: boolean; locked: boolean } | null>(null)
  useEffect(() => {
    api.demoLock().then(setLock, () => setLock({ required: false, locked: false }))
  }, [])
  return (
    <>
      <PageHead title="General" back={{ href: "#/settings", label: "settings" }} />
      <div className="settings-grid">
        <label className="card settings-item rounded-setting">
          <span className="rounded-title">
            <strong>Rounded figures</strong>
            <span className="switch">
              <input
                type="checkbox"
                role="switch"
                aria-label="Rounded figures"
                checked={isRounded()}
                onChange={(e) => {
                  setRounded(e.target.checked)
                  // Every amount on screen changes, so draw the app again.
                  location.reload()
                }}
              />
              <span />
            </span>
          </span>
          <span className="muted">Show amounts to the nearest dollar</span>
        </label>
        <label className="card settings-item rounded-setting">
          <span className="rounded-title">
            <strong>Passkey to leave demo mode</strong>
            <span className="switch">
              <input
                type="checkbox"
                role="switch"
                aria-label="Require a passkey to turn off demo mode"
                checked={lock?.required ?? false}
                disabled={!lock || lock.locked}
                onChange={async (e) => {
                  const required = e.target.checked
                  // Turning it off takes your passkey, so it can't be switched off by whoever has the device.
                  let credential: unknown
                  if (!required) {
                    try {
                      credential = await askForPasskey()
                    } catch (err) {
                      alert((err as Error).message)
                      return
                    }
                  }
                  if (await run(api.setDemoLockRequired(required, credential))) setLock({ required, locked: lock?.locked ?? false })
                }}
              />
              <span />
            </span>
          </span>
          <span className="muted">
            {lock?.required
              ? "Anyone using this device in demo mode can't see your real numbers without your passkey"
              : "Require a passkey to turn off demo mode, so you can hand someone your device while it's on"}
          </span>
        </label>
      </div>
    </>
  )
}

const KINDS = [
  ["expense", "Spending"],
  ["income", "Income"],
] as const

type Handle = React.ButtonHTMLAttributes<HTMLButtonElement>

/** The three bars you drag a row by (or focus and press the arrow keys). */
function Grip(props: Handle) {
  return (
    <button type="button" className="grip" title="Drag to reorder" {...props}>
      <svg width={14} height={14} viewBox="0 0 24 24" stroke="currentColor" strokeWidth={2} strokeLinecap="round" aria-hidden="true">
        <path d="M4 6h16M4 12h16M4 18h16" />
      </svg>
    </button>
  )
}

/** How long a dropped row takes to settle into its place (matches .sorting in the CSS). */
const SETTLE_MS = 180

/** Lets a row follow the pointer while the others slide out of its way. Only transforms change
 *  until it's dropped; then `done` gets the new position (or the old one, if cancelled). */
function dragRow(list: HTMLElement, from: number, down: React.PointerEvent, done: (to: number) => void) {
  const rows = [...list.children] as HTMLElement[]
  const li = rows[from]
  const boxes = rows.map((r) => ({ top: r.offsetTop, height: r.offsetHeight }))
  const box = boxes[from]
  const startY = down.pageY
  let pointerY = down.clientY
  let to = from
  let frame = 0
  list.classList.add("sorting")
  li.classList.add("dragging")

  const update = () => {
    const last = boxes[boxes.length - 1]
    const dy = Math.max(boxes[0].top - box.top, Math.min(last.top + last.height - box.top - box.height, pointerY + window.scrollY - startY))
    li.style.transform = `translateY(${dy}px)`
    // It takes another row's place once its leading edge passes that row's middle.
    const top = box.top + dy
    to = from
    boxes.forEach((b, i) => {
      const middle = b.top + b.height / 2
      if (i > from && top + box.height > middle) to = Math.max(to, i)
      if (i < from && top < middle) to = Math.min(to, i)
    })
    rows.forEach((r, i) => {
      if (i === from) return
      const shift = i > from && i <= to ? -box.height : i < from && i >= to ? box.height : 0
      r.style.transform = shift ? `translateY(${shift}px)` : ""
    })
  }
  // Near the top or bottom of the window, scroll along.
  const scroll = () => {
    const by = pointerY < 70 ? -10 : pointerY > window.innerHeight - 70 ? 10 : 0
    if (by) {
      window.scrollBy(0, by)
      update()
    }
    frame = requestAnimationFrame(scroll)
  }
  const move = (e: PointerEvent) => {
    pointerY = e.clientY
    update()
  }
  const drop = (e: PointerEvent) => {
    window.removeEventListener("pointermove", move)
    window.removeEventListener("pointerup", drop)
    window.removeEventListener("pointercancel", drop)
    cancelAnimationFrame(frame)
    // Letting go over the row mustn't count as a click that opens it.
    const swallow = (c: Event) => c.stopPropagation()
    window.addEventListener("click", swallow, true)
    setTimeout(() => window.removeEventListener("click", swallow, true))
    if (e.type === "pointercancel") {
      to = from
      rows.forEach((r) => r !== li && (r.style.transform = ""))
    }
    const target = boxes[to]
    const rest = to > from ? target.top + target.height - box.height : target.top
    li.classList.add("settling")
    li.style.transform = `translateY(${rest - box.top}px)`
    setTimeout(() => {
      list.classList.remove("sorting")
      li.classList.remove("dragging", "settling")
      done(to)
      rows.forEach((r) => (r.style.transform = ""))
    }, SETTLE_MS)
  }
  window.addEventListener("pointermove", move)
  window.addEventListener("pointerup", drop)
  window.addEventListener("pointercancel", drop)
  frame = requestAnimationFrame(scroll)
}

/** One kind's categories, in an order you can drag. Saved when you let go. */
function CategoryList({ cats, run }: { cats: CategoryFull[]; run: PageProps["run"] }) {
  const list = useRef<HTMLUListElement>(null)
  const [order, setOrder] = useState(() => cats.map((c) => c.id))
  // The order last sent or received, so only real changes are saved.
  const stored = useRef(order.join())
  const busy = useRef(false)
  const saved = cats.map((c) => c.id).join()
  useEffect(() => {
    stored.current = saved
    setOrder(saved ? saved.split(",").map(Number) : [])
  }, [saved])

  const place = (id: number, to: number) => {
    const next = order.filter((x) => x !== id)
    next.splice(to, 0, id)
    // Draw the new order before the drag's transforms come off, so nothing flickers.
    flushSync(() => setOrder(next))
    if (next.join() !== stored.current) {
      stored.current = next.join()
      run(api.arrangeCategories(next))
    }
  }
  const drag = (id: number) => (down: React.PointerEvent) => {
    if (down.button !== 0 || busy.current || !list.current) return
    down.preventDefault()
    busy.current = true
    dragRow(list.current, order.indexOf(id), down, (to) => {
      busy.current = false
      place(id, to)
    })
  }
  const key = (id: number) => (e: React.KeyboardEvent) => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return
    e.preventDefault()
    place(id, Math.max(0, order.indexOf(id) + (e.key === "ArrowUp" ? -1 : 1)))
    // Moving a row can drop focus; keep it on the handle.
    ;(e.target as HTMLElement).focus()
  }

  const byId = new Map(cats.map((c) => [c.id, c]))
  return (
    <ul className="rec-list" ref={list}>
      {order.map((id) => {
        const c = byId.get(id)
        if (!c) return null
        return <CategoryRow key={`${c.id}-${c.name}-${c.color}`} c={c} run={run} grip={{ onPointerDown: drag(id), onKeyDown: key(id), "aria-label": `Move ${c.name}` }} />
      })}
    </ul>
  )
}

function CategoryRow({ c, run, grip }: { c: CategoryFull; run: PageProps["run"]; grip: Handle }) {
  const [edit, setEdit] = useState(false)
  const [name, setName] = useState(c.name)
  const [color, setColor] = useState(c.color)
  const [icon, setIcon] = useState(c.icon ?? "")
  if (edit)
    return (
      <li className="rec" data-id={c.id}>
        <form
          className="inline-form grow"
          onSubmit={async (e) => {
            e.preventDefault()
            if (await run(api.updateCategory(c.id, { name, color, icon }))) setEdit(false)
          }}
        >
          <AppearancePicker
            value={{ color, icon }}
            onChange={(v) => {
              setColor(v.color)
              setIcon(v.icon)
            }}
          />
          <input className="input" autoFocus maxLength={40} aria-label="Name" value={name} onChange={(e) => setName(e.target.value)} />
          <button className="btn-accent">Save</button>
          <button type="button" className="btn-outline" onClick={() => setEdit(false)}>
            Cancel
          </button>
        </form>
      </li>
    )
  // The row opens the category's page, archived or not; its buttons do their own thing.
  const href = `#/${c.kind === "income" ? "income" : "spending"}/${c.id}?from=categories`
  return (
    <li
      className={`rec cat-link ${c.archived ? "paused" : ""}`}
      data-id={c.id}
      onClick={(e) => {
        if (!(e.target as Element).closest("a, button")) location.hash = href
      }}
    >
      <Grip {...grip} />
      <CategoryMark c={c} />
      <div className="grow">
        <a className="t" href={href}>
          {c.name}
        </a>
        <div className="s">
          {c.txn_count.toLocaleString()} transaction{c.txn_count === 1 ? "" : "s"} · {c.rule_count} rule{c.rule_count === 1 ? "" : "s"}
          {c.archived && " · Archived"}
        </div>
      </div>
      <div className="btn-row">
        <button className="btn-outline" onClick={() => setEdit(true)}>
          Edit
        </button>
        <button className="btn-outline" title={c.archived ? undefined : "Stops new transactions going here"} onClick={() => run(api.archiveCategory(c.id, !c.archived))}>
          {c.archived ? "Restore" : "Archive"}
        </button>
        {c.archived && (
          <button
            className="btn-outline bad"
            onClick={async () => {
              const used = c.txn_count ? ` Its ${c.txn_count.toLocaleString()} transaction${c.txn_count === 1 ? "" : "s"} will be re-filed by your rules, or left uncategorized.` : ""
              if (await confirmDialog(`Delete ${c.name} for good?${used} Its rules and limits are deleted too`, { confirm: "Delete" })) run(api.deleteCategory(c.id))
            }}
          >
            Delete
          </button>
        )}
      </div>
    </li>
  )
}

export function CategoriesPage({ version, run }: PageProps) {
  const [cats, setCats] = useState<CategoryFull[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [f, setF] = useState({ name: "", kind: "expense", color: "#338ced", icon: "" })
  useEffect(() => {
    api.categories().then((r) => setCats(r.categories), (e: Error) => setError(e.message))
  }, [version])
  if (error) return <Failed error={error} />
  if (!cats) return <Loading />
  return (
    <div className="cat-page">
      <PageHead title="Categories" back={{ href: "#/settings", label: "settings" }} />
      <section className="card">
        <h2>New category</h2>
        <form
          className="inline-form"
          onSubmit={async (e) => {
            e.preventDefault()
            if (await run(api.createCategory(f))) setF({ ...f, name: "", icon: "" })
          }}
        >
          <AppearancePicker value={{ color: f.color, icon: f.icon }} onChange={(v) => setF({ ...f, ...v })} />
          <input className="input" maxLength={40} placeholder="Pets" aria-label="Name" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} />
          <div className="seg" role="group" aria-label="Kind">
            {KINDS.map(([k, l]) => (
              <button type="button" key={k} aria-pressed={f.kind === k} onClick={() => setF({ ...f, kind: k })}>
                {l}
              </button>
            ))}
          </div>
          <button className="btn-accent">
            Add
          </button>
        </form>
      </section>
      <div className="acct-grid">
        {KINDS.map(([k, l]) => {
          const list = cats.filter((c) => c.kind === k)
          const archived = list.filter((c) => c.archived).length
          return (
            <section key={k} className="card">
              <div className="kind-head">
                <h2>{l}</h2>
                <span className="count" aria-label={`${list.length - archived} in use`}>
                  {list.length - archived}
                </span>
                {archived > 0 && <span className="muted">{archived} archived</span>}
              </div>
              <CategoryList cats={list} run={run} />
            </section>
          )
        })}
      </div>
    </div>
  )
}
