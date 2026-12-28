import { useEffect, useRef, useState } from "react"
import { useLoad } from "../components/load"
import { AppearancePicker, CategoryMark } from "../components/CategoryMark"
import { alsoIn, childrenOf, optionLabel, possibleChildren, possibleParents, reorder } from "../categories"
import { Check, FilterMenu } from "../components/FilterMenu"
import { api, tabCache, type CategoryFull, type SettingsInfo } from "../api"
import { PageHead } from "../components/Bits"
import { Grip, SortableList, type Handle } from "../components/Sortable"
import { confirmDialog } from "../confirm"
import { askForPasskey } from "../demo"
import { isRounded, setRounded } from "../format"
import { Card } from "../components/Fold"
import type { PageProps } from "./types"

/** Settings that reach banks, files or sign-in. */
const SHUT_WHILE_LOCKED = ["/settings/connections", "/settings/import", "/settings/export", "/settings/security"]

export function SettingsPage({ version }: PageProps) {
  const { d, trouble, waiting } = useLoad<SettingsInfo>(() => api.settings(), [version])
  // Locked into demo mode: the settings that reach banks, files or sign-in stay shut.
  const [locked, setLocked] = useState(false)
  useEffect(() => {
    api.demoLock().then((l) => setLocked(l.locked), () => {})
  }, [version])
  if (!d) return waiting
  const items: [string, string, string][] = [
    ["#/settings/general", "General", "Display and other app-wide options"],
    ["#/settings/categories", "Categories", "Categorize spending and income"],
    ["#/rules", "Autocategorize", "Categorize transactions when they appear"],
    ["/settings/connections", "Connections", "Manage financial institutions"],
    ["/settings/import", "Import Data", "Add CSV files from other institutions, or restore a backup"],
    ["/settings/export", "Export Data", "Download a full backup or CSV files"],
    ["/settings/security", "Security", "Manage passkeys, devices, and recovery codes"],
  ]
  return (
    <>
      <PageHead title="Settings" />
      {trouble}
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
        <button className="btn-ghost">Sign out</button>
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
                  if (await run(api.setDemoLockRequired(required, credential))) api.demoLock().then(setLock, () => setLock({ required, locked: false }))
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

/** One kind's categories, each with the ones under it, in an order you can drag. Saved when you let go. */
function CategoryList({ cats, run }: { cats: CategoryFull[]; run: PageProps["run"] }) {
  const [order, setOrder] = useState(() => cats.map((c) => c.id))
  // The order last sent or received, so only real changes are saved.
  const stored = useRef(order.join())
  const saved = cats.map((c) => c.id).join()
  useEffect(() => {
    stored.current = saved
    setOrder(saved ? saved.split(",").map(Number) : [])
  }, [saved])
  const byId = new Map(cats.map((c) => [c.id, c]))
  const sorted = order.flatMap((id) => byId.get(id) ?? [])
  // Only the ones dragged among trade places; the rest stay put.
  const place = (next: CategoryFull[]) => {
    const ids = reorder(order, next.map((c) => c.id))
    setOrder(ids)
    if (ids.join() !== stored.current) {
      stored.current = ids.join()
      run(api.arrangeCategories(ids))
    }
  }
  return (
    <SortableList items={sorted.filter((c) => !c.parent_ids?.length)} label={(c) => c.name} onOrder={place}>
      {(c, grip) => {
        const under = childrenOf(c.id, sorted) as CategoryFull[]
        return (
          <li key={c.id} className="cat-group">
            <CategoryRow c={c} cats={sorted} run={run} grip={grip} />
            {under.length > 0 && (
              <SortableList items={under} label={(x) => `${x.name} in ${c.name}`} onOrder={place}>
                {(x, g) => (
                  <li key={x.id}>
                    <CategoryRow c={x} parent={c} cats={sorted} run={run} grip={g} />
                  </li>
                )}
              </SortableList>
            )}
          </li>
        )
      }}
    </SortableList>
  )
}

/** Tick the categories one goes under, or the ones that go under it. */
function FamilyPicker({ label, note, options, picked, onChange }: { label: string; note: string; options: CategoryFull[]; picked: number[]; onChange: (picked: number[]) => void }) {
  const name = (p: CategoryFull) => `${p.name}${p.archived ? " (archived)" : ""}`
  const names = options.filter((p) => picked.includes(p.id)).map(name)
  return (
    <div className="family-pick">
      <span className="muted">{label}</span>
      <FilterMenu label={label} text={names.join(", ") || "None"} note={note} done>
        {options.map((p) => (
          <Check key={p.id} on={picked.includes(p.id)} onChange={(on) => onChange(on ? [...picked, p.id] : picked.filter((x) => x !== p.id))}>
            {p.icon ? `${p.icon} ${name(p)}` : name(p)}
          </Check>
        ))}
      </FilterMenu>
    </div>
  )
}
const PARENT_NOTE = "Pick one or more. It counts in full in each"

function EditCategory({ c, cats, run, onDone }: { c: CategoryFull; cats: CategoryFull[]; run: PageProps["run"]; onDone: () => void }) {
  const [name, setName] = useState(c.name)
  const [look, setLook] = useState({ color: c.color, icon: c.icon ?? "" })
  const [parents, setParents] = useState(c.parent_ids ?? [])
  const [under, setUnder] = useState(() => childrenOf(c.id, cats).map((x) => x.id))
  const above = possibleParents(c, cats)
  const below = possibleChildren(c, cats)
  return (
    <form
      className="inline-form cat-edit"
      onKeyDown={(e) => e.key === "Escape" && !e.defaultPrevented && !(e.target as Element).closest(".filter-menu, .look-picker") && onDone()}
      onSubmit={async (e) => {
        e.preventDefault()
        if (await run(api.updateCategory(c.id, { name, ...look, parents: parents.join(","), children: under.join(",") }))) onDone()
      }}
    >
      <AppearancePicker value={look} onChange={setLook} />
      <input className="input" autoFocus maxLength={40} aria-label="Name" value={name} onChange={(e) => setName(e.target.value)} />
      <div className="family">
        {above.length > 0 && <FamilyPicker label="Subcategory of" note={PARENT_NOTE} options={above} picked={parents} onChange={setParents} />}
        {(under.length > 0 || (parents.length === 0 && below.length > 0)) && <FamilyPicker label="Subcategories" note={`Pick what goes under ${c.name}`} options={below} picked={under} onChange={setUnder} />}
      </div>
      <div className="btn-row">
        <button className="btn-accent">Save</button>
        <button type="button" className="btn-ghost" onClick={onDone}>
          Cancel
        </button>
      </div>
    </form>
  )
}

/** Puts new or existing categories under one, as many as you like. */
function AddUnder({ c, cats, run, onDone }: { c: CategoryFull; cats: CategoryFull[]; run: PageProps["run"]; onDone: () => void }) {
  const [name, setName] = useState("")
  const rest = possibleChildren(c, cats).filter((x) => !x.parent_ids?.includes(c.id))
  return (
    <form
      className="inline-form cat-add"
      onKeyDown={(e) => e.key === "Escape" && onDone()}
      onSubmit={async (e) => {
        e.preventDefault()
        if (await run(api.createCategory({ name, kind: c.kind, color: c.color, icon: "", parents: String(c.id) }))) setName("")
      }}
    >
      <input className="input" autoFocus maxLength={40} placeholder={`New subcategory of ${c.name}`} aria-label={`New subcategory of ${c.name}`} value={name} onChange={(e) => setName(e.target.value)} />
      <button className="btn-accent">Add</button>
      {rest.length > 0 && (
        <select
          className="select"
          aria-label={`Put an existing category under ${c.name}`}
          value=""
          onChange={(e) => {
            const x = rest.find((r) => r.id === Number(e.target.value))
            if (x) run(moveTo(x, [...(x.parent_ids ?? []), c.id]))
          }}
        >
          <option value="" disabled>
            Or pick an existing one
          </option>
          {rest.map((x) => (
            <option key={x.id} value={x.id}>
              {optionLabel(x, cats)}
            </option>
          ))}
        </select>
      )}
      <button type="button" className="btn-ghost" onClick={onDone}>
        Done
      </button>
    </form>
  )
}

/** Only what it's under changes. */
const moveTo = (c: CategoryFull, parents: number[]) => api.updateCategory(c.id, { name: c.name, color: c.color, icon: c.icon ?? "", parents: parents.join(",") })

function CategoryRow({ c, parent, cats, run, grip }: { c: CategoryFull; /** The one it's listed under. */ parent?: CategoryFull; cats: CategoryFull[]; run: PageProps["run"]; grip: Handle }) {
  const [open, setOpen] = useState<"edit" | "add" | null>(null)
  const row = useRef<HTMLDivElement>(null)
  // Closing a form puts the focus back on the button that opened it.
  const close = () => {
    const was = open
    setOpen(null)
    setTimeout(() => row.current?.querySelector<HTMLElement>(`[data-opens="${was}"]`)?.focus())
  }
  const under = childrenOf(c.id, cats)
  if (open === "edit")
    return (
      <div className="rec" ref={row} data-id={c.id}>
        <EditCategory c={c} cats={cats} run={run} onDone={close} />
      </div>
    )
  // The row opens the category's page, archived or not; its buttons do their own thing.
  const href = `#/${c.kind === "income" ? "income" : "spending"}/${c.id}?from=categories`
  return (
    <>
      <div
        className={`rec cat-link ${c.archived ? "paused" : ""}`}
        ref={row}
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
            {c.txn_count.toLocaleString()} transaction{c.txn_count === 1 ? "" : "s"}
            {c.rule_count > 0 && ` · ${c.rule_count} rule${c.rule_count === 1 ? "" : "s"}`}
            {parent && alsoIn(c, parent.id, cats)}
            {c.archived && " · Archived"}
          </div>
        </div>
        <div className="btn-row">
          {!parent && !c.archived && (
            <button className="btn-ghost" data-opens="add" aria-expanded={open === "add"} aria-label={`Add a subcategory to ${c.name}`} title={`Add a subcategory to ${c.name}`} onClick={() => (open ? close() : setOpen("add"))}>
              + Sub
            </button>
          )}
          <button className="btn-outline" data-opens="edit" onClick={() => setOpen("edit")}>
            Edit
          </button>
          {parent && (
            <button className="btn-ghost" aria-label={`Take ${c.name} out of ${parent.name}`} title={`Take out of ${parent.name}`} onClick={() => run(moveTo(c, (c.parent_ids ?? []).filter((p) => p !== parent.id)))}>
              Take out
            </button>
          )}
          <button className="btn-outline" title={c.archived ? undefined : "Stops new transactions going here"} onClick={() => run(api.archiveCategory(c.id, !c.archived))}>
            {c.archived ? "Restore" : "Archive"}
          </button>
          {c.archived && (
            <button
              className="btn-ghost bad"
              onClick={async () => {
                const used = c.txn_count ? ` Its ${c.txn_count.toLocaleString()} transaction${c.txn_count === 1 ? "" : "s"} will be re-filed by your rules, or left uncategorized.` : ""
                if (await confirmDialog(`Delete ${c.name} for good?${used} Its rules and limits are deleted too${under.length ? ". Its subcategories stay" : ""}`, { confirm: "Delete" })) run(api.deleteCategory(c.id))
              }}
            >
              Delete
            </button>
          )}
        </div>
      </div>
      {open === "add" && <AddUnder c={c} cats={cats} run={run} onDone={close} />}
    </>
  )
}

export function CategoriesPage({ version, run }: PageProps) {
  const { d, trouble, waiting } = useLoad(() => api.categories(), [version])
  const [f, setF] = useState({ name: "", kind: "expense", color: "#338ced", icon: "", parents: [] as number[] })
  if (!d) return waiting
  const cats: CategoryFull[] = d.categories
  const parents = possibleParents({ kind: f.kind, parent_ids: f.parents }, cats)
  return (
    <div className="cat-page">
      <PageHead title="Categories" back={{ href: "#/settings", label: "settings" }} />
      {trouble}
      <Card title="New category">
        <form
          className="inline-form"
          onSubmit={async (e) => {
            e.preventDefault()
            if (await run(api.createCategory({ ...f, parents: f.parents.join(",") }))) setF({ ...f, name: "", icon: "", parents: [] })
          }}
        >
          <AppearancePicker value={{ color: f.color, icon: f.icon }} onChange={(v) => setF({ ...f, ...v })} />
          <input className="input" maxLength={40} placeholder="Pets" aria-label="Name" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} />
          <div className="seg" role="group" aria-label="Kind">
            {KINDS.map(([k, l]) => (
              <button type="button" key={k} aria-pressed={f.kind === k} onClick={() => setF({ ...f, kind: k, parents: [] })}>
                {l}
              </button>
            ))}
          </div>
          {parents.length > 0 && <FamilyPicker label="Subcategory of" note={PARENT_NOTE} options={parents} picked={f.parents} onChange={(p) => setF({ ...f, parents: p })} />}
          <button className="btn-accent">
            Add
          </button>
        </form>
      </Card>
      <div className="acct-grid">
        {KINDS.map(([k, l]) => {
          const list = cats.filter((c) => c.kind === k)
          const archived = list.filter((c) => c.archived).length
          return (
            <Card key={k} title={l} head={<div className="kind-head"><span className="count" aria-label={`${list.length - archived} in use`}>
                  {list.length - archived}
                </span>
                {archived > 0 && <span className="muted">{archived} archived</span>}</div>}>
              <CategoryList cats={list} run={run} />
            </Card>
          )
        })}
      </div>
    </div>
  )
}
