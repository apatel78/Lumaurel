import { FormCard, usePhone } from "../components/Phone"
import { RowMenu } from "../components/Popover"
import { useState } from "react"
import { useLoad } from "../components/load"
import { CategoryMark } from "../components/CategoryMark"
import { api, type Rule, type RuleChange, type RulesPage as Data } from "../api"
import { cap, money, shortDate, signed, toInput } from "../format"
import { CategorySelect } from "../components/CategorySelect"
import { AlsoNote, AlsoPicker, fitting } from "../components/AlsoPicker"
import { BackLink, useReturnFocus } from "../components/Bits"
import { confirmDialog } from "../confirm"
import { FoldCard } from "../components/Fold"
import type { PageProps } from "./types"

interface Draft {
  field: string
  match: string
  pattern: string
  set_category_id: string
  also: number[]
  account_id: string
  amount_min: string
  amount_max: string
  priority: string
  enabled: boolean
}

const blank = (pattern = ""): Draft => ({ field: "payee", match: "contains", pattern, set_category_id: "", also: [], account_id: "", amount_min: "", amount_max: "", priority: "100", enabled: true })
const draftOf = (r: Rule): Draft => ({
  field: r.field,
  match: r.match,
  pattern: r.pattern,
  set_category_id: String(r.category_id),
  also: r.also_category_ids,
  account_id: r.account_id ?? "",
  amount_min: toInput(r.amount_min_cents),
  amount_max: toInput(r.amount_max_cents),
  priority: String(r.priority),
  enabled: r.enabled,
})

/** What the rule would do, with a few of the rows it moves. */
export function previewText(count: number, changes: RuleChange[]) {
  const rows = changes.map((c) => `${cap(shortDate(c.date))} · ${c.title} · ${signed(c.amount_cents)} → ${c.category ?? "Uncategorized"}${c.also?.length ? `, also in ${c.also.join(", ")}` : ""}`)
  if (count > changes.length) rows.push(`and ${(count - changes.length).toLocaleString()} more`)
  return [`Saving this rule changes ${count.toLocaleString()} transaction${count === 1 ? "" : "s"}`, ...rows].join("\n")
}

/** "2 transactions are now uncategorized", before it's done. */
export const wouldBe = (said: string) => said.replace(/ (is|are) now /, " would be ").replace("recategorized", "would be recategorized").replace("transactions changed", "transactions would change")

function RuleForm({ draft, data, o, submit, onSave, onCancel }: { draft: Draft; data: Data; o: PageProps["o"]; submit: string; onSave: (d: Draft) => Promise<boolean>; onCancel: () => void }) {
  useReturnFocus()
  const [d, setD] = useState(draft)
  const [more, setMore] = useState(!!(draft.account_id || draft.amount_min || draft.amount_max))
  const main = o.categories.find((c) => c.id === Number(d.set_category_id))
  const pickMain = (id: number) => {
    setD({ ...d, set_category_id: String(id), also: fitting(d.also, id, o.categories) })
  }
  const set = (k: Exclude<keyof Draft, "also" | "enabled">) => (e: React.ChangeEvent<HTMLInputElement | HTMLSelectElement>) => setD({ ...d, [k]: e.target.value })
  return (
    <form
      className="rule-form"
      onKeyDown={(e) => e.key === "Escape" && onCancel()}
      onSubmit={async (e) => {
        e.preventDefault()
        await onSave(d)
      }}
    >
      <div className="rule-sentence">
        <span>When the</span>
        <select className="select" aria-label="Field" value={d.field} onChange={set("field")}>
          {data.fields.map((f) => (
            <option key={f.key} value={f.key}>
              {f.label.toLowerCase()}
            </option>
          ))}
        </select>
        <select className="select" aria-label="Match" value={d.match} onChange={set("match")}>
          {data.matches.map((m) => (
            <option key={m.key} value={m.key}>
              {m.label}
            </option>
          ))}
        </select>
        <input className="input" autoFocus aria-label="Text to match" required maxLength={200} placeholder="UBER" value={d.pattern} onChange={set("pattern")} style={{ width: 200 }} />
        <span>file it under</span>
        <CategorySelect cats={o.categories} value={d.set_category_id ? Number(d.set_category_id) : ""} label="Category" onChange={(c) => c != null && pickMain(c)} />
      </div>
      {main && <AlsoPicker main={main} also={d.also} categories={o.categories} onChange={(also) => setD({ ...d, also })} />}
      {main && <AlsoNote main={main} also={d.also} categories={o.categories} />}
      {more ? (
        <div className="form-grid">
          <label>
            Only this account
            <select className="select" value={d.account_id} onChange={set("account_id")}>
              <option value="">Any account</option>
              {o.accounts.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            Amount at least
            <input className="input" inputMode="decimal" placeholder="Any" value={d.amount_min} onChange={set("amount_min")} />
          </label>
          <label>
            Amount at most
            <input className="input" inputMode="decimal" placeholder="Any" value={d.amount_max} onChange={set("amount_max")} />
          </label>
          <label>
            Priority (lower runs first)
            <input className="input" inputMode="numeric" value={d.priority} onChange={set("priority")} />
          </label>
        </div>
      ) : (
        <button type="button" className="link-btn" onClick={() => setMore(true)}>
          + Account, amount or priority
        </button>
      )}
      <div className="btn-row">
        <button className="btn-accent" disabled={!d.pattern.trim() || !d.set_category_id}>
          {submit}
        </button>
        <button type="button" className="btn-ghost" onClick={onCancel}>
          Cancel
        </button>
        <span className="muted" style={{ fontSize: 12 }}>
          Saving re-files every matching transaction, past and future. Ones you've set by hand stay as they are.
        </span>
      </div>
    </form>
  )
}

export function RulesPage({ o, version, run, query, search }: PageProps & { query: string; search?: React.ReactNode }) {
  const phone = usePhone()
  const { d: data, trouble, waiting } = useLoad<Data>(() => api.rules(), [version])
  // "Make a rule" on a transaction: its merchant and the categories it's in.
  const asked = new URLSearchParams(location.hash.split("?")[1] ?? "")
  const prefill = asked.get("pattern")
  const [editing, setEditing] = useState<number | "new" | null>(prefill ? "new" : null)
  if (!data) return waiting
  const save = (id: number | null) => async (d: Draft) => {
    const form = { ...d, also: d.also.join(","), enabled: d.enabled ? "1" : "0" }
    // Say how much a rule would change before it changes anything.
    try {
      const { count, changes } = await api.previewRule(id, form)
      if (count > 0 && !(await confirmDialog(previewText(count, changes), { confirm: "Save rule", danger: false }))) return false
    } catch (e) {
      run(Promise.reject(e))
      return false
    }
    const ok = await run(api.saveRule(id, form))
    if (ok) {
      setEditing(null)
      if (prefill) history.replaceState(null, "", "#/rules")
    }
    return ok
  }
  // A merchant's own rule goes before broader ones, so a second rule would do nothing: change that one instead.
  const own = prefill ? data.rules.find((r) => r.field === "payee" && r.match === "equals" && r.pattern === prefill.trim().toUpperCase()) : undefined
  const start = (): Draft => {
    const draft = own ? { ...draftOf(own), enabled: true } : blank(prefill ?? "")
    const live = o.categories.filter((c) => !c.archived)
    const main = live.find((c) => c.id === Number(asked.get("category")))
    if (!main) return draft
    const also = (asked.get("also") ?? "").split(",").map(Number).filter((id) => live.some((c) => c.id === id))
    return { ...draft, set_category_id: String(main.id), also: fitting(also, main.id, live) }
  }
  const cancelNew = () => {
    if (prefill) history.replaceState(history.state, "", "#/rules")
    setEditing(null)
  }
  // Say what happens to its transactions before it goes.
  const remove = async (r: Rule) => {
    try {
      const { message } = await api.previewDeleteRule(r.id)
      if (await confirmDialog(`Delete the rule for “${r.pattern}”?\n\n${wouldBe(message)}`, { confirm: "Delete" })) run(api.deleteRule(r.id))
    } catch (e) {
      run(Promise.reject(e))
    }
  }
  const label = (list: Data["fields"], k: string) => list.find((x) => x.key === k)?.label ?? k
  const q = query.trim().toUpperCase()
  const rules = q ? data.rules.filter((r) => r.pattern.toUpperCase().includes(q)) : data.rules

  return (
    <>
      <header className="head">
        <div className="head-left">
          <BackLink href="#/settings" label="Back to settings" />
          <h1>Autocategorize</h1>
        </div>
        <div className="head-right">
          {!phone && search}
          {!phone && (
            <button className="btn-outline" onClick={() => run(api.rerunRules())}>
              Re-run all rules
            </button>
          )}
          <button className="btn-accent" onClick={() => setEditing("new")}>
            New rule
          </button>
          {phone && <RowMenu label="More for rules" items={[{ label: "Re-run all rules", onPick: () => run(api.rerunRules()) }]} />}
        </div>
      </header>
      {phone && data.rules.length > 5 && search}
      {trouble}
      {editing === "new" && (
        <FormCard title={own ? "Change this merchant's rule" : "New rule"} onClose={cancelNew}>
          <RuleForm draft={start()} data={data} o={o} submit="Save rule" onSave={save(own?.id ?? null)} onCancel={cancelNew} />
        </FormCard>
      )}
      <FoldCard id="ru-rules" title={`${rules.length} rule${rules.length === 1 ? "" : "s"}`}>
        {rules.length === 0 && <div className="empty">No rules yet. Pick a category on a transaction with “Always use this” checked, or make one here</div>}
        <ul className="rec-list">
          {rules.map((r) => {
            const c = o.categories.find((x) => x.id === r.category_id)
            if (editing === r.id)
              return (
                <li key={r.id} className="rec-edit">
                  <RuleForm draft={draftOf(r)} data={data} o={o} submit="Save" onSave={save(r.id)} onCancel={() => setEditing(null)} />
                </li>
              )
            const also = r.also_category_ids.flatMap((id) => o.categories.find((x) => x.id === id)?.name ?? [])
            const extra = [r.account_name, r.amount_min_cents != null && `${money(r.amount_min_cents)}+`, r.amount_max_cents != null && `up to ${money(r.amount_max_cents)}`].filter(Boolean)
            return (
              <li key={r.id} className={`rec ${r.enabled ? "" : "paused"}`}>
                <CategoryMark c={c} />
                <div className="grow">
                  <div className="t">
                    {label(data.fields, r.field)} {label(data.matches, r.match)} <code>{r.pattern}</code> → {c?.name ?? "?"}
                    {also.length > 0 && `, also in ${also.join(", ")}`}
                    {c?.archived && " (archived, so this rule is off)"}
                  </div>
                  <div className="s">
                    {r.match_count} match{r.match_count === 1 ? "" : "es"}{extra.length ? ` · ${extra.join(" · ")}` : ""} · Priority {r.priority}
                    {!r.enabled && " · Off"}
                  </div>
                </div>
                <div className="btn-row">
                  <label className="switch" title={r.enabled ? "On" : "Off"}>
                    <input type="checkbox" role="switch" aria-label={`Rule ${r.pattern} on`} checked={r.enabled} onChange={() => run(api.toggleRule(r.id))} />
                    <span />
                  </label>
                  {phone ? (
                    <RowMenu
                      label={`More for ${r.pattern}`}
                      items={[
                        { label: "Edit", onPick: () => setEditing(r.id) },
                        { label: "Delete", bad: true, onPick: () => remove(r) },
                      ]}
                    />
                  ) : (
                    <>
                      <button className="btn-outline" aria-label={`Edit ${r.pattern}`} onClick={() => setEditing(r.id)}>
                        Edit
                      </button>
                      <button className="btn-ghost bad" aria-label={`Delete ${r.pattern}`} onClick={() => remove(r)}>
                        Delete
                      </button>
                    </>
                  )}
                </div>
              </li>
            )
          })}
        </ul>
      </FoldCard>
    </>
  )
}
