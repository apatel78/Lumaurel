import { useEffect, useState } from "react"
import { api, type Contributions, type Deposit, type Msg, type TaxKind } from "../api"
import { money, shortDate, toInput, txnDate, within } from "../format"
import type { PageProps } from "../pages/types"
import { SpendBar, useReturnFocus, YearSwitch } from "./Bits"
import { FoldCard } from "./Fold"
import { useLoad } from "./load"

type Run = PageProps["run"]
type Line = Contributions["y"]["lines"][number]

const KIND: Record<TaxKind, string> = { roth: "Roth", traditional: "Traditional", hsa: "HSA", hsa_invest: "Investing side of an HSA", other: "Don't count" }
const dayBefore = (iso: string) => {
  const d = new Date(`${iso}T00:00:00Z`)
  d.setUTCDate(d.getUTCDate() - 1)
  return d.toISOString().slice(0, 10)
}

/** Which tax year a deposit counts for, or that it isn't a contribution. Saved as soon as it's picked. */
export function TaxYear({ d, run }: { d: Deposit; run: (p: Promise<Msg>) => Promise<boolean> }) {
  return (
    <select className="select" aria-label={`Tax year for ${money(d.cents)} on ${txnDate(d.date)}`} value={d.year ?? (d.ask ? "" : 0)} onChange={(e) => run(api.setContribution(d.id, e.target.value === "auto" ? null : Number(e.target.value)))}>
      {d.ask && <option value="">Is it a contribution?</option>}
      {d.years.map((y) => (
        <option key={y} value={y}>
          For {y}
        </option>
      ))}
      <option value={0}>Not a contribution</option>
      {d.chosen && <option value="auto">Undo my choice</option>}
    </select>
  )
}

/** The tax year of money into an IRA or HSA, in a transaction's panel. */
export function TaxYearSection({ id, version, run }: { id: string; version: unknown; run: (p: Promise<Msg>) => Promise<boolean> }) {
  const [d, setD] = useState<Deposit | null>(null)
  useEffect(() => {
    let live = true
    api.contribution(id).then(
      (r) => live && setD(r.deposit),
      () => {},
    )
    return () => {
      live = false
    }
  }, [id, version])
  if (!d || d.id !== id) return null
  return (
    <section className="panel-sec">
      <h3>Contribution</h3>
      <TaxYear d={d} run={run} />
      {d.why && !d.chosen && <div className="hint">{d.why}, so it doesn't use up your limit</div>}
    </section>
  )
}

function Deposits({ list, run, named }: { list: Deposit[]; run: Run; named?: boolean }) {
  return (
    <ul className="rec-list contrib-deposits">
      {list.map((d) => (
        <li key={d.id} className="rec">
          <div className="grow">
            <div className="t">{d.text}</div>
            <div className="s">{[txnDate(d.date), named && d.account, d.why].filter(Boolean).join(", ")}</div>
          </div>
          <div className="num amt">{money(d.cents)}</div>
          <TaxYear d={d} run={run} />
        </li>
      ))}
    </ul>
  )
}

/** What went into all your IRAs (or HSAs) for a tax year, against the limit they share. */
export function ContributionsCard({ kind, version, run }: { kind: "ira" | "hsa"; version: number; run: Run }) {
  const [year, setYear] = useState<number>()
  const { d } = useLoad(() => api.contributions(kind, year), [kind, year, version])
  const [open, setOpen] = useState<string[]>([])
  /** The form that's open: "settings", "new", or a line's key. */
  const [form, setForm] = useState<string | null>(null)
  if (!d) return null
  const y = d.y
  const what = kind === "ira" ? "IRA" : "HSA"
  const toggle = (k: string) => setOpen(open.includes(k) ? open.filter((x) => x !== k) : [...open, k])
  const go = (n: number) => {
    setForm(null)
    setYear(n)
  }
  const close = () => setForm(null)
  const left = y.limit_cents == null ? null : y.limit_cents - y.total_cents
  const roth = y.roth_limit_cents
  return (
    <FoldCard
      id={`contributions-${kind}`}
      title={`${what} contributions`}
      className="card contrib"
      head={
        <div className="btn-row">
          <YearSwitch year={y.year} years={d.years} onPick={go} />
          {form !== "settings" && (
            <button type="button" className="btn-ghost" aria-label={`Edit ${what} contribution settings`} onClick={() => setForm("settings")}>
              Edit
            </button>
          )}
        </div>
      }
    >
      {form === "settings" && <Settings key={y.year} d={d} kind={kind} onClose={close} run={run} />}
      <div className="contrib-top">
        <span>
          {y.at_least && <span className="muted">At least </span>}
          <b className="num">{money(y.total_cents)}</b>
          {y.limit_cents != null && <span className="muted"> of {money(y.limit_cents)}</span>}
        </span>
        {left != null && (left >= 0 ? <span className="num">{y.at_least ? "Up to " : ""}{money(left)} left</span> : <span className="num bad">{money(-left)} over</span>)}
      </div>
      {y.limit_cents != null && <SpendBar spent={y.total_cents} limit={y.limit_cents} max={Math.max(y.limit_cents, y.total_cents, 1)} color="var(--good)" />}
      <p className="hint">
        {y.limit_cents == null
          ? `The ${y.year} limit isn't out yet. Edit to type your own`
          : [
              y.limit_cents !== y.usual_cents ? "Your own limit" : kind === "hsa" ? `${y.family ? "Family" : "Self-only"} limit${y.catch_up ? ", 55 or older" : ""}, employer money included` : `One limit for all your IRAs${y.catch_up ? ", 50 or older" : ""}`,
              y.open ? `Open until ${txnDate(y.deadline)}` : `Closed ${txnDate(y.deadline)}`,
            ].join(". ")}
      </p>
      {left != null && left < 0 && <p className="hint bad">Ask your provider about taking the extra out before the tax deadline</p>}
      {roth != null && (
        <p className={`hint ${y.roth_cents > roth ? "bad" : ""}`}>
          Roth: {money(y.roth_cents)} of your {money(roth)}
        </p>
      )}
      {d.before && (
        <p className="contrib-note">
          You can still add {d.before.at_least ? "up to " : ""}
          {money(d.before.left_cents)} for {d.before.year} until {within(shortDate(d.before.deadline))}{" "}
          <button type="button" className="link-btn" onClick={() => go(d.before!.year)}>
            See {d.before.year}
          </button>
        </p>
      )}
      <ul className="rec-list">
        {y.ask.map((a) => (
          <li key={a.id} className="rec">
            <div className="grow">
              <div className="t">
                {money(a.cents)} into {a.account}. Is it a contribution?
              </div>
              <div className="s">
                {txnDate(a.date)}, {a.text}
              </div>
            </div>
            <div className="btn-row">
              <button type="button" className="btn-outline" onClick={() => run(api.setContribution(a.id, y.year))}>
                Yes
              </button>
              <button type="button" className="btn-ghost" onClick={() => run(api.setContribution(a.id, 0))}>
                No, it moved
              </button>
            </div>
          </li>
        ))}
        {y.sent && form !== "new" && (
          <li className="rec">
            <div className="grow">
              <div className="t">
                {money(y.sent.cents)} sent to an {what} that isn't linked
              </div>
              <div className="s">
                From {y.sent.from}, last on {txnDate(y.sent.last)}
              </div>
            </div>
            <div className="btn-row">
              <button type="button" className="btn-outline" onClick={() => setForm("new")}>
                Add it
              </button>
              <button type="button" className="btn-ghost" onClick={() => run(api.dismissSent(y.sent!.ids))}>
                Dismiss
              </button>
            </div>
          </li>
        )}
        {y.lines.map((l) => {
          const key = l.account_id ?? `typed-${l.typed!.id}`
          const said = [
            kind === "ira" && KIND[l.kind],
            l.account_id ? l.institution : kind === "ira" ? "not linked" : "Not linked",
            l.typed && l.typed.cents > 0 ? `${money(l.typed.cents)} entered up to ${txnDate(l.typed.as_of)}` : !l.complete && (l.since ? `only since ${txnDate(l.since)}` : "no history here"),
          ]
          return (
            <li key={key} className="contrib-line">
              <div className="rec">
                <div className="grow">
                  <div className="t">
                    {l.name}
                    {l.deposits.length > 0 && (
                      <button type="button" className="link-btn small" aria-expanded={open.includes(key)} onClick={() => toggle(key)}>
                        {open.includes(key) ? "Hide" : `${l.deposits.length} deposit${l.deposits.length === 1 ? "" : "s"}`}
                      </button>
                    )}
                  </div>
                  <div className="s">{said.filter(Boolean).join(", ")}</div>
                </div>
                <div className="num amt">{l.complete || l.cents > 0 ? money(l.cents) : "—"}</div>
                {form !== key && (
                  <button type="button" className={l.complete ? "btn-ghost" : "btn-outline"} aria-label={`${l.complete ? "Edit" : "Add"} the ${y.year} total for ${l.name}`} onClick={() => setForm(key)}>
                    {l.complete ? "Edit" : "Add total"}
                  </button>
                )}
              </div>
              {form === key && <Total d={d} kind={kind} line={l} onClose={close} run={run} />}
              {open.includes(key) && <Deposits list={l.deposits} run={run} />}
            </li>
          )
        })}
      </ul>
      {form === "new" ? (
        <Total d={d} kind={kind} onClose={close} run={run} />
      ) : (
        <div className="contrib-foot">
          <button type="button" className="btn-outline" onClick={() => setForm("new")}>
            Add an {what} that isn't linked
          </button>
          {y.not_counted.length > 0 && (
            <button type="button" className="link-btn small" aria-expanded={open.includes("not")} onClick={() => toggle("not")}>
              {open.includes("not") ? "Hide what isn't counted" : `${y.not_counted.length} deposit${y.not_counted.length === 1 ? "" : "s"} not counted`}
            </button>
          )}
        </div>
      )}
      {open.includes("not") && <Deposits list={y.not_counted} run={run} named />}
    </FoldCard>
  )
}

/** One account's total for the year, copied from its provider. Without a line: one that isn't linked. */
function Total({ d, kind, line, onClose, run }: { d: Contributions; kind: "ira" | "hsa"; line?: Line; onClose: () => void; run: Run }) {
  useReturnFocus()
  const y = d.y
  const linked = line?.account_id
  const [name, setName] = useState(line?.name ?? "")
  const [type, setType] = useState<TaxKind>(line?.kind ?? (kind === "hsa" ? "hsa" : "roth"))
  const [amount, setAmount] = useState(line ? (line.cents ? toInput(line.cents) : "") : y.sent ? toInput(y.sent.cents) : "")
  const [asOf, setAsOf] = useState(d.today)
  const [busy, setBusy] = useState(false)
  const send = async (p: Promise<Msg>) => {
    setBusy(true)
    const ok = await run(p)
    setBusy(false)
    if (ok) onClose()
  }
  const save = (amount: string, as_of: string) => send(api.saveContributionTotal({ id: line?.typed?.id ?? null, account_id: linked ?? null, name, kind: type, year: y.year, amount, as_of }))
  // Nothing went in before its first day here: say so with a 0 up to then.
  const start = line?.since && !line.complete ? [dayBefore(line.since), y.deadline, d.today].sort()[0] : null
  return (
    <form
      className="card-edit contrib-form"
      aria-label={line ? `${y.year} total for ${line.name}` : "An account that isn't linked"}
      onSubmit={(e) => {
        e.preventDefault()
        save(amount, asOf)
      }}
    >
      <div className="form-grid">
        {!linked && (
          <label>
            Account
            <input className="input" autoFocus={!line} required maxLength={100} placeholder={kind === "ira" ? "Fidelity Roth IRA" : "Old employer's HSA"} value={name} onChange={(e) => setName(e.target.value)} />
          </label>
        )}
        {!linked && kind === "ira" && (
          <label>
            Type
            <select className="select" value={type} onChange={(e) => setType(e.target.value as TaxKind)}>
              <option value="roth">Roth</option>
              <option value="traditional">Traditional</option>
            </select>
          </label>
        )}
        <label>
          Contributed for {y.year}
          <input className="input" autoFocus={!!line} required inputMode="decimal" placeholder="$3,000" value={amount} onChange={(e) => setAmount(e.target.value)} />
        </label>
        <label>
          As of
          <input className="input" type="date" required min={`${y.year}-01-01`} max={d.today} value={asOf} onChange={(e) => setAsOf(e.target.value)} />
        </label>
      </div>
      <p className="hint">
        {kind === "hsa" ? "Include what your employer put in. " : ""}Leave out rollovers{kind === "ira" ? " and matches" : ""}. {linked ? "Later deposits add to it" : "Update it when more goes in"}
      </p>
      <div className="btn-row">
        <button className="btn-accent" disabled={busy}>
          Save
        </button>
        {start && start >= `${y.year}-01-01` && (
          <button type="button" className="btn-outline" disabled={busy} onClick={() => save("0", start)}>
            Nothing before {txnDate(line!.since!)}
          </button>
        )}
        <button type="button" className="btn-ghost" onClick={onClose}>
          Cancel
        </button>
        {line?.typed && (
          <button type="button" className="btn-ghost" disabled={busy} onClick={() => send(api.deleteContributionTotal(line.typed!.id))}>
            {linked ? "Remove what I entered" : "Remove"}
          </button>
        )}
      </div>
    </form>
  )
}

/** What the limit depends on, and what each account is. */
function Settings({ d, kind, onClose, run }: { d: Contributions; kind: "ira" | "hsa"; onClose: () => void; run: Run }) {
  useReturnFocus()
  const y = d.y
  const [f, setF] = useState({
    birth_year: d.birth_year ? String(d.birth_year) : "",
    family: y.family,
    limit: toInput(kind === "ira" ? d.own.ira_cents : d.own.hsa_cents),
    roth_limit: toInput(d.own.roth_cents),
  })
  const [kinds, setKinds] = useState<Record<string, TaxKind>>({})
  const [busy, setBusy] = useState(false)
  const set = (more: Partial<typeof f>) => setF({ ...f, ...more })
  return (
    <form
      className="card-edit contrib-form"
      aria-label="Contribution settings"
      onSubmit={async (e) => {
        e.preventDefault()
        setBusy(true)
        const ok = await run(api.saveContributionSettings({ kind, year: y.year, ...f, accounts: kinds }))
        setBusy(false)
        if (ok) onClose()
      }}
    >
      <div className="form-grid">
        <label>
          Year you were born (optional)
          <input className="input" autoFocus inputMode="numeric" maxLength={4} placeholder={kind === "ira" ? "Raises the limit from 50" : "Raises the limit from 55"} value={f.birth_year} onChange={(e) => set({ birth_year: e.target.value })} />
        </label>
        {kind === "hsa" && (
          <label>
            Health plan covers
            <select className="select" value={f.family ? "family" : "self"} onChange={(e) => set({ family: e.target.value === "family" })}>
              <option value="self">Only me</option>
              <option value="family">My family</option>
            </select>
          </label>
        )}
        <label>
          Your own {y.year} limit (optional)
          <input className="input" inputMode="decimal" placeholder={y.usual_cents != null ? money(y.usual_cents) : "$7,500"} value={f.limit} onChange={(e) => set({ limit: e.target.value })} />
        </label>
        {kind === "ira" && (
          <label>
            Lower Roth limit (optional)
            <input className="input" inputMode="decimal" placeholder="If your income reduces it" value={f.roth_limit} onChange={(e) => set({ roth_limit: e.target.value })} />
          </label>
        )}
        {d.accounts.map((a) => (
          <label key={a.id}>
            {a.name}
            <select className="select" value={kinds[a.id] ?? a.kind} onChange={(e) => setKinds({ ...kinds, [a.id]: e.target.value as TaxKind })}>
              {(kind === "ira" ? (["roth", "traditional", "other"] as const) : (["hsa", "hsa_invest", "other"] as const)).map((k) => (
                <option key={k} value={k}>
                  {KIND[k]}
                </option>
              ))}
            </select>
          </label>
        ))}
      </div>
      <p className="hint">The limit is for one person, so don't count accounts that are someone else's{kind === "ira" ? " or a 401(k)" : ""}</p>
      <div className="btn-row">
        <button className="btn-accent" disabled={busy}>
          Save
        </button>
        <button type="button" className="btn-ghost" onClick={onClose}>
          Cancel
        </button>
      </div>
    </form>
  )
}
