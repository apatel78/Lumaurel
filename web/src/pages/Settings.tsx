import { useEffect, useState } from "react"
import { AppearancePicker, CategoryMark } from "../components/CategoryMark"
import { api, tabCache, type CategoryFull, type SettingsInfo } from "../api"
import { Failed, Loading, PageHead } from "../components/Bits"
import { confirmDialog } from "../confirm"
import type { PageProps } from "./types"

export function SettingsPage({ version }: PageProps) {
  const [d, setD] = useState<SettingsInfo | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    api.settings().then(setD, (e: Error) => setError(e.message))
  }, [version])
  if (error) return <Failed error={error} />
  if (!d) return <Loading />
  const items: [string, string, string][] = [
    ["#/settings/categories", "Categories", `${d.categories} in use. Add, rename, recolor or archive`],
    ["#/rules", "Rules", `${d.rules} rule${d.rules === 1 ? "" : "s"}. Which merchant goes in which category`],
    ["#/recurring", "Recurring", "Bills and paychecks that repeat"],
    ["/settings/connections", "Connections", `${d.connections} connected. SimpleFIN, Plaid and sync status`],
    ["/settings/coverage", "Coverage", "Check every institution came through"],
    ["/settings/import", "Import CSV", "For accounts SimpleFIN and Plaid can't reach"],
    ["/settings/export", "Export", "Download your data as CSV"],
    ["/settings/security", "Security", `${d.passkeys} passkey${d.passkeys === 1 ? "" : "s"}. Devices and recovery codes`],
  ]
  return (
    <>
      <PageHead title="Settings" sub={`Last sync ${d.last_sync_label}`} />
      {d.dev_auth_bypass && (
        <div className="demo-banner warn-banner">
          Sign-in is turned off for local development (DEV_AUTH_BYPASS). This build refuses to start that way in production.
        </div>
      )}
      <div className="settings-grid">
        {items.map(([href, label, sub]) => (
          <a key={href} className="card settings-item" href={href}>
            <strong>{label}</strong>
            <span className="muted">{sub}</span>
          </a>
        ))}
      </div>
      <form method="post" action="/logout" onSubmit={() => tabCache.clear()}>
        <button className="btn-ghost bad">Sign out</button>
      </form>
    </>
  )
}

const KINDS = [
  ["expense", "Spending"],
  ["income", "Income"],
] as const

function CategoryRow({ c, run }: { c: CategoryFull; run: PageProps["run"] }) {
  const [edit, setEdit] = useState(false)
  const [name, setName] = useState(c.name)
  const [color, setColor] = useState(c.color)
  const [icon, setIcon] = useState(c.icon ?? "")
  if (edit)
    return (
      <li className="rec">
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
          <input className="input" autoFocus required maxLength={40} aria-label="Name" value={name} onChange={(e) => setName(e.target.value)} />
          <button className="btn-accent">Save</button>
          <button type="button" className="btn-ghost" onClick={() => setEdit(false)}>
            Cancel
          </button>
        </form>
      </li>
    )
  return (
    <li className={`rec ${c.archived ? "paused" : ""}`}>
      <CategoryMark c={c} />
      <div className="grow">
        <div className="t">{c.name}</div>
        <div className="s">
          {c.txn_count.toLocaleString()} transactions · {c.rule_count} rule{c.rule_count === 1 ? "" : "s"}
          {c.archived && " · archived"}
        </div>
      </div>
      <div className="btn-row">
        {c.kind === "expense" && !c.archived && (
          <a className="btn-ghost" href={`#/spending/${c.id}`}>
            Spending
          </a>
        )}
        <button className="btn-outline" onClick={() => setEdit(true)}>
          Edit
        </button>
        <button className="btn-ghost" onClick={() => run(api.archiveCategory(c.id, !c.archived))}>
          {c.archived ? "Restore" : "Archive"}
        </button>
        {c.archived && (
          <button
            className="btn-ghost bad"
            onClick={async () => {
              const used = c.txn_count ? ` Its ${c.txn_count.toLocaleString()} transaction${c.txn_count === 1 ? "" : "s"} will be re-filed by your rules, or left uncategorized.` : ""
              if (await confirmDialog(`Delete ${c.name} for good?${used} Its rules and limits are deleted too.`, { confirm: "Delete" })) run(api.deleteCategory(c.id))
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
    <>
      <PageHead title="Categories" back={{ href: "#/settings", label: "settings" }} sub="Archiving hides a category from pickers and stops new transactions going into it; past ones keep it. Archived categories can be deleted. Transfers between your accounts are detected automatically." />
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
          <input className="input" required maxLength={40} placeholder="Pets" aria-label="Name" value={f.name} onChange={(e) => setF({ ...f, name: e.target.value })} />
          <select className="select" aria-label="Kind" value={f.kind} onChange={(e) => setF({ ...f, kind: e.target.value })}>
            {KINDS.map(([k, l]) => (
              <option key={k} value={k}>
                {l}
              </option>
            ))}
          </select>
          <button className="btn-accent" disabled={!f.name.trim()}>
            Add
          </button>
        </form>
      </section>
      <div className="acct-grid">
        {KINDS.map(([k, l]) => (
          <section key={k} className="card">
            <h2>{l}</h2>
            <ul className="rec-list">
              {cats
                .filter((c) => c.kind === k)
                .map((c) => (
                  <CategoryRow key={`${c.id}-${c.name}-${c.color}-${c.archived}`} c={c} run={run} />
                ))}
            </ul>
          </section>
        ))}
      </div>
    </>
  )
}
