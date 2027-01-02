import { useEffect, useRef, useState } from "react"
import { useLoad } from "../components/load"
import { RowMenu } from "../components/Popover"
import { AppearancePicker, CategoryMark } from "../components/CategoryMark"
import { alsoIn, childrenOf, listed, parentsOf, possibleChildren, possibleParents, reorder } from "../categories"
import { CategorySelect } from "../components/CategorySelect"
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
    ["#/settings/categories", "Categories", "Add, rename and reorder categories"],
    ["#/rules", "Autocategorize", "Categorize transactions when they appear"],
    ["/settings/connections", "Connections", "Manage financial institutions"],
    ["/settings/import", "Import Data", "Add CSV files from other institutions, or restore a backup"],
    ["/settings/export", "Export Data", "Download a spreadsheet or a full backup"],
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

/** Long enough for a few quick presses of an arrow key to be saved as one move. */
const ORDER_MS = 400

/** The categories of one kind in use, each with the ones under it, in an order you can drag. Saved when you let go. `all`: the archived ones too. */
function CategoryList({ cats, all, run }: { cats: CategoryFull[]; all: CategoryFull[]; run: PageProps["run"] }) {
  const [order, setOrder] = useState(() => cats.map((c) => c.id))
  const saved = cats.map((c) => c.id).join()
  // The order still to be saved, if any; one save at a time, and until it's done nothing that loads replaces what you see.
  const next = useRef<number[] | null>(null)
  const saving = useRef(false)
  const timer = useRef(0)
  const latest = useRef({ saved, run })
  latest.current = { saved, run }
  const show = (ids: string) => setOrder(ids ? ids.split(",").map(Number) : [])
  useEffect(() => {
    if (!next.current && !saving.current) show(saved)
  }, [saved])
  const flush = useRef(async () => {
    clearTimeout(timer.current)
    if (saving.current) return
    saving.current = true
    let ok = true
    while (next.current) {
      const ids = next.current
      next.current = null
      if (ids.join() !== latest.current.saved) ok = await latest.current.run(api.arrangeCategories(ids))
    }
    saving.current = false
    if (!ok) show(latest.current.saved)
  })
  // Leaving the page saves it right away.
  useEffect(() => {
    const save = flush.current
    window.addEventListener("pagehide", save)
    return () => {
      window.removeEventListener("pagehide", save)
      save()
    }
  }, [])
  const byId = new Map(cats.map((c) => [c.id, c]))
  const sorted = [...order.flatMap((id) => byId.get(id) ?? []), ...cats.filter((c) => !order.includes(c.id))]
  // One whose parents are all archived stands on its own here.
  const top = sorted.filter((c) => !c.parent_ids?.some((p) => byId.has(p)))
  // Only the ones dragged among trade places; the rest stay put.
  const place = (rows: CategoryFull[]) => {
    const ids = reorder(sorted.map((c) => c.id), rows.map((c) => c.id))
    setOrder(ids)
    next.current = ids
    clearTimeout(timer.current)
    timer.current = window.setTimeout(flush.current, ORDER_MS)
  }
  return (
    <SortableList items={top} label={(c) => c.name} onOrder={place}>
      {(c, grip) => {
        const under = childrenOf(c.id, sorted) as CategoryFull[]
        return (
          <li key={c.id} className="cat-group">
            <CategoryRow c={c} cats={all} run={run} grip={grip} />
            {under.length > 0 && (
              <SortableList items={under} label={(x) => `${x.name} in ${c.name}`} onOrder={place}>
                {(x, g) => (
                  <li key={x.id}>
                    <CategoryRow c={x} parent={c} cats={all} run={run} grip={g} />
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
        <CategorySelect
          noNew
          cats={cats}
          kinds={[c.kind]}
          without={cats.filter((x) => !rest.includes(x)).map((x) => x.id)}
          value={null}
          label={`Put an existing category under ${c.name}`}
          placeholder="Or pick an existing one"
          onChange={(id) => {
            const x = rest.find((r) => r.id === id)
            if (x) run(moveTo(x, [...(x.parent_ids ?? []), c.id]))
          }}
        />
      )}
      <button type="button" className="btn-ghost" onClick={onDone}>
        Done
      </button>
    </form>
  )
}

/** Only what it's under changes. */
const moveTo = (c: CategoryFull, parents: number[]) => api.updateCategory(c.id, { name: c.name, color: c.color, icon: c.icon ?? "", parents: parents.join(",") })

function CategoryRow({ c, parent, cats, run, grip }: { c: CategoryFull; /** The one it's listed under. */ parent?: CategoryFull; cats: CategoryFull[]; run: PageProps["run"]; grip?: Handle }) {
  const [open, setOpen] = useState<"edit" | "add" | null>(null)
  const row = useRef<HTMLDivElement>(null)
  // Closing a form puts the focus back on the button that opened it.
  const close = () => {
    const was = open
    setOpen(null)
    setTimeout(() => {
      const button = row.current?.querySelector<HTMLElement>(`[data-opens="${was}"]`)
      button?.focus()
      // On a phone it's in the row's menu.
      if (document.activeElement !== button) row.current?.querySelector<HTMLElement>(".row-menu")?.focus()
    })
  }
  const under = childrenOf(c.id, cats)
  if (open === "edit")
    return (
      <div className="rec" ref={row} data-id={c.id}>
        <EditCategory c={c} cats={cats} run={run} onDone={close} />
      </div>
    )
  const add = () => (open ? close() : setOpen("add"))
  const canAdd = !parent && !c.parent_ids?.length && !c.archived
  const takeOut = () => run(moveTo(c, (c.parent_ids ?? []).filter((p) => p !== parent?.id)))
  const archive = () => run(api.archiveCategory(c.id, !c.archived))
  const remove = async () => {
    const used = c.txn_count ? ` Its ${c.txn_count.toLocaleString()} transaction${c.txn_count === 1 ? "" : "s"} will be re-filed by your rules, or left uncategorized.` : ""
    if (await confirmDialog(`Delete ${c.name} for good?${used} Its rules and limits are deleted too${under.length ? ". Its subcategories stay" : ""}`, { confirm: "Delete" })) run(api.deleteCategory(c.id))
  }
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
        {grip && <Grip {...grip} />}
        <CategoryMark c={c} />
        <div className="grow">
          <a className="t" href={href}>
            {c.name}
          </a>
          <div className="s">
            {c.txn_count.toLocaleString()} transaction{c.txn_count === 1 ? "" : "s"}
            {c.rule_count > 0 && ` · ${c.rule_count} rule${c.rule_count === 1 ? "" : "s"}`}
            {parent && alsoIn(c, parent.id, cats)}
            {!parent && parentsOf(c, cats).length > 0 && ` · In ${listed(parentsOf(c, cats).map((p) => p.name))}`}
          </div>
        </div>
        <div className="btn-row wide-only">
          {canAdd && (
            <button className="btn-ghost" data-opens="add" aria-expanded={open === "add"} aria-label={`Add a subcategory to ${c.name}`} title={`Add a subcategory to ${c.name}`} onClick={add}>
              + Sub
            </button>
          )}
          <button className="btn-outline" data-opens="edit" aria-label={`Edit ${c.name}`} onClick={() => setOpen("edit")}>
            Edit
          </button>
          {parent && (
            <button className="btn-ghost" aria-label={`Take ${c.name} out of ${parent.name}`} title={`Take out of ${parent.name}`} onClick={takeOut}>
              Take out
            </button>
          )}
          <button className="btn-outline" aria-label={`${c.archived ? "Restore" : "Archive"} ${c.name}`} title={c.archived ? undefined : "Stops new transactions going here"} onClick={archive}>
            {c.archived ? "Restore" : "Archive"}
          </button>
          {c.archived && (
            <button className="btn-ghost bad" onClick={remove}>
              Delete
            </button>
          )}
        </div>
        <div className="small-only">
          <RowMenu
            label={`Options for ${c.name}`}
            items={[
              { label: "Edit", onPick: () => setOpen("edit") },
              ...(canAdd ? [{ label: "Add a subcategory", onPick: () => setOpen("add") }] : []),
              ...(parent ? [{ label: `Take out of ${parent.name}`, onPick: takeOut }] : []),
              { label: c.archived ? "Restore" : "Archive", onPick: archive },
              ...(c.archived ? [{ label: "Delete", bad: true, onPick: remove }] : []),
            ]}
          />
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
                </span></div>}>
              {list.length === archived && <div className="muted" style={{ fontSize: 13 }}>No {l.toLowerCase()} categories</div>}
              <CategoryList cats={list.filter((c) => !c.archived)} all={list} run={run} />
              {archived > 0 && (
                <div>
                  <div className="section-label">Archived</div>
                  <ul className="rec-list">
                    {list.filter((c) => c.archived).map((c) => (
                      <li key={c.id}>
                        <CategoryRow c={c} cats={list} run={run} />
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </Card>
          )
        })}
      </div>
    </div>
  )
}
