import { useEffect, useRef, useState } from "react"
import { api, type CalcPlan, type ContributionKind, type Contributions, type Deposit, type Msg, type TaxKind } from "../api"
import { money, shortDate, toInput, txnDate, within } from "../format"
import type { PageProps } from "../pages/types"
import { Calculator } from "./Calculator401k"
import { SpendBar, useReturnFocus, YearSwitch } from "./Bits"
import { FoldCard } from "./Fold"
import { useLoad } from "./load"

type Run = PageProps["run"]
type Line = Contributions["y"]["lines"][number]

const KIND: Record<TaxKind, string> = { roth: "Roth", traditional: "Traditional", hsa: "HSA", hsa_invest: "Investing side of an HSA", k401: "401(k)", other: "Don't count" }
/** "a 401(k)", "an IRA", "an HSA" */
const NAMES: Record<ContributionKind, [what: string, a: string]> = { ira: ["IRA", "an IRA"], hsa: ["HSA", "an HSA"], k401: ["401(k)", "a 401(k)"] }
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

/** The tax year of money into a 401(k), IRA or HSA, in a transaction's panel. */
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
      {d.splits && d.year != null && <SplitOne key={`${d.own_cents}`} d={d} run={run} />}
      {d.why && !d.chosen && <div className="hint">{d.why}, so it doesn't use up your limit</div>}
    </section>
  )
}

/** "$1,200" or "60%" as a number; null when it isn't one. */
const amount = (s: string) => {
  const t = s.replace(/[$,%\s]/g, "")
  return /^(\d+\.?\d*|\.\d+)$/.test(t) ? Number(t) : null
}

/** One 401(k) deposit shared between you and your employer: change either side and the other follows. */
function SplitOne({ d, run, onClose }: { d: Deposit; run: (p: Promise<Msg>) => Promise<boolean>; onClose?: () => void }) {
  const start = [d.own_cents, d.cents - d.own_cents].map((c) => toInput(c) || "0")
  const [parts, setParts] = useState(start)
  const own = amount(parts[0])
  const cents = own == null ? null : Math.round(own * 100)
  const fine = cents != null && cents <= d.cents
  const set = (i: number, v: string) => {
    const n = amount(v)
    const rest = n == null ? null : d.cents - Math.round(n * 100)
    const other = rest == null || rest < 0 ? "" : toInput(rest) || "0"
    setParts(i ? [other, v] : [v, other])
  }
  const save = async (p: Promise<Msg>) => (await run(p)) && onClose?.()
  return (
    <form
      className={onClose ? "card-edit contrib-form" : "contrib-split"}
      aria-label={`Split ${money(d.cents)} on ${txnDate(d.date)}`}
      onSubmit={(e) => {
        e.preventDefault()
        if (fine) save(api.splitContribution(d.id, parts[0]))
      }}
    >
      <div className="form-grid">
        {["Yours", "Your employer's"].map((label, i) => (
          <label key={label}>
            {label}
            <input className="input" autoFocus={!!onClose && i === 0} inputMode="decimal" value={parts[i]} onChange={(e) => set(i, e.target.value)} />
          </label>
        ))}
      </div>
      {!fine && <p className="hint bad">Both parts have to add up to {money(d.cents)}</p>}
      {(onClose || d.split || parts[0] !== start[0]) && (
        <div className="btn-row">
          <button className="btn-accent" disabled={!fine}>
            Save
          </button>
          {d.split && (
            <button type="button" className="btn-ghost" onClick={() => save(api.splitContribution(d.id, null))}>
              Undo split
            </button>
          )}
          {onClose && (
            <button type="button" className="btn-ghost" onClick={onClose}>
              Cancel
            </button>
          )}
        </div>
      )}
    </form>
  )
}

function Deposits({ list, run, named }: { list: Deposit[]; run: Run; named?: boolean }) {
  const [splitting, setSplitting] = useState<string | null>(null)
  return (
    <ul className="rec-list contrib-deposits">
      {list.map((d) => (
        <li key={d.id}>
          <div className="rec">
            <div className="grow">
              <div className="t">{d.text}</div>
              <div className="s">{[txnDate(d.date), named && d.account, d.own_cents < d.cents && d.year != null && `${money(d.own_cents)} yours, ${money(d.cents - d.own_cents)} employer's`, d.why].filter(Boolean).join(", ")}</div>
            </div>
            <div className="num amt">{money(d.cents)}</div>
            {d.splits && d.year != null && splitting !== d.id && (
              <button type="button" className="btn-ghost" aria-label={`Split ${money(d.cents)} on ${txnDate(d.date)}`} onClick={() => setSplitting(d.id)}>
                Split
              </button>
            )}
            <TaxYear d={d} run={run} />
          </div>
          {splitting === d.id && <SplitOne d={d} run={run} onClose={() => setSplitting(null)} />}
        </li>
      ))}
    </ul>
  )
}

/** What went into all your 401(k)s (or IRAs, or HSAs) for a tax year, against the limit they share. */
export function ContributionsCard({ kind, version, run }: { kind: ContributionKind; version: number; run: Run }) {
  const [year, setYear] = useState<number>()
  const { d } = useLoad(() => api.contributions(kind, year), [kind, year, version])
  const [open, setOpen] = useState<string[]>([])
  /** The form that's open: "settings", "new", or a line's key. */
  const [form, setForm] = useState<string | null>(null)
  /** The 401(k) card swaps between what went in and what to put in. */
  const [calc, setCalc] = useState(false)
  const [calcYear, setCalcYear] = useState<number>()
  const typed = useRef<CalcPlan | null>(null)
  const puts = useRef<Record<number, string>>({})
  if (!d) return null
  const y = d.y
  const [what, aWhat] = NAMES[kind]
  const ahead = calc && d.calc ? d.calc.years.flatMap((l) => l ?? []) : []
  // From December, or once this year is full, there's only the next one to plan.
  const thisYear = Number(d.today.slice(0, 4))
  const full = ahead[0]?.year === thisYear && d.calc!.so_far.cents >= ahead[0].limit_cents
  const aim = ahead.find((l) => l.year === (calcYear ?? (full || d.today.slice(5, 7) === "12" ? thisYear + 1 : thisYear)))
  const unsure = y.lines.some((l) => l.whose)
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
      className={`card contrib${kind === "k401" ? " k401" : ""}`}
      head={
        <div className="btn-row">
          {kind === "k401" && (
            <div className="seg" role="group" aria-label="Show">
              {[false, true].map((c) => (
                <button key={String(c)} type="button" aria-pressed={calc === c} onClick={() => (setForm(null), setCalc(c))}>
                  {c ? "Calculator" : "Tracker"}
                </button>
              ))}
            </div>
          )}
          {aim ? <YearSwitch year={aim.year} years={ahead.map((l) => l.year).reverse()} onPick={setCalcYear} /> : <YearSwitch year={y.year} years={d.years} onPick={go} />}
          {form !== "settings" && (
            <button type="button" className="btn-ghost" aria-label={`Edit ${what} contribution settings`} onClick={() => setForm("settings")}>
              Edit
            </button>
          )}
        </div>
      }
    >
      {form === "settings" && <Settings key={y.year} d={d} kind={kind} calc={!!aim} onClose={close} run={run} />}
      {aim ? (
        <Calculator key={aim.year} today={d.today} older={d.birth_year != null} onBorn={(birth_year) => run(api.saveContributionSettings({ kind, year: y.year, birth_year, family: y.family, limit: toInput(d.own.k401_cents), roth_limit: "", accounts: {} }))} aim={aim} soFar={aim.year === thisYear ? d.calc!.so_far : null} start={typed.current ?? d.calc!.plan} put={puts.current[aim.year]} onPut={(s) => (puts.current[aim.year] = s)} onType={(p) => (typed.current = p)} />
      ) : (
        <>
      <div className={y.employer_cents > 0 ? "contrib-sides" : undefined}>
        <div>
          {y.employer_cents > 0 && <div className="k">You</div>}
          <div className="contrib-top">
            <span>
              {(y.at_least || unsure) && <span className="muted">{!unsure ? "At least " : y.at_least ? "About " : "Up to "}</span>}
              <b className="num">{money(y.total_cents)}</b>
              {y.limit_cents != null && <span className="muted"> of {money(y.limit_cents)}</span>}
            </span>
            {left != null && (left >= 0 ? <span className="num">{unsure ? (y.at_least ? "About " : "At least ") : y.at_least ? "Up to " : ""}{money(left)} left</span> : !unsure && <span className="num bad">{money(-left)} over</span>)}
          </div>
          {y.limit_cents != null && <SpendBar spent={y.total_cents} limit={y.limit_cents} max={Math.max(y.limit_cents, y.total_cents, 1)} color="var(--good)" />}
        </div>
        {/* No bar: their money doesn't use up your limit. */}
        {y.employer_cents > 0 &&
          [["Your employer", y.employer_cents], ["Together", y.total_cents + y.employer_cents]].map(([label, cents]) => (
            <div key={label} className="contrib-side">
              <div className="k">{label}</div>
              <b className="num">{money(Number(cents))}</b>
            </div>
          ))}
      </div>
      <p className="hint">
        {y.limit_cents == null
          ? `The ${y.year} limit isn't out yet. Edit to type your own`
          : [
              y.limit_cents !== y.usual_cents ? "Your own limit" : kind === "hsa" ? `${y.family ? "Family" : "Self-only"} limit${y.catch_up ? ", 55 or older" : ""}, employer money included` : `One limit for all your ${what}s${y.catch_up ? ", 50 or older" : ""}${kind === "k401" ? ", for your own money only" : ""}`,
              y.open ? `Open until ${txnDate(y.deadline)}` : `Closed ${txnDate(y.deadline)}`,
            ].join(". ")}
      </p>
      {left != null && left < 0 && !unsure && <p className="hint bad">
          {kind !== "k401" ? "Ask your provider about taking the extra out before the tax deadline" : `${d.birth_year == null ? "50 or older? Add your birth year under Edit. If not, ask" : "Ask"} your plan to take it out by April 15, ${y.year + 1}`}
        </p>}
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
        {y.lines.filter((l) => l.whose).map((l) => (
          <Whose key={l.account_id} line={l} run={run} />
        ))}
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
                {money(y.sent.cents)} sent to {aWhat} that isn't linked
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
            l.own_share && (l.own_share.share < 10_000 || l.own_share.from) && `${Math.round(l.own_share.share / 100)}% yours, ${Math.round(100 - l.own_share.share / 100)}% employer's${l.own_share.from ? ` since ${txnDate(l.own_share.from)}` : ""}`,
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
                    {l.own_share != null && form !== `split-${key}` && (
                      <button type="button" className="link-btn small" aria-label={`Change the split for ${l.name}`} onClick={() => setForm(`split-${key}`)}>
                        Edit split
                      </button>
                    )}
                  </div>
                  <div className="s">{said.filter(Boolean).join(", ")}</div>
                </div>
                <div className="num amt">
                  {l.complete || l.cents > 0 ? money(l.cents) : "—"}
                  {l.employer_cents > 0 && <div className="s">+ {money(l.employer_cents)} employer</div>}
                </div>
                {form !== key && (
                  <button type="button" className={l.complete ? "btn-ghost" : "btn-outline"} aria-label={`${l.complete ? "Edit" : "Add"} the ${y.year} total for ${l.name}`} onClick={() => setForm(key)}>
                    {l.complete ? "Edit" : "Add total"}
                  </button>
                )}
              </div>
              {form === `split-${key}` && <SplitAll line={l} today={d.today} run={run} onClose={close} />}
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
            Add {aWhat} that isn't linked
          </button>
          {y.not_counted.length > 0 && (
            <button type="button" className="link-btn small" aria-expanded={open.includes("not")} onClick={() => toggle("not")}>
              {open.includes("not") ? "Hide what isn't counted" : `${y.not_counted.length} deposit${y.not_counted.length === 1 ? "" : "s"} not counted`}
            </button>
          )}
        </div>
      )}
      {open.includes("not") && <Deposits list={y.not_counted} run={run} named />}
        </>
      )}
    </FoldCard>
  )
}

/** Banks call your money and your employer's the same thing, so you're asked once per 401(k). */
function Whose({ line, run }: { line: Line; run: Run }) {
  const [split, setSplit] = useState(false)
  return (
    <li className="contrib-line">
      <div className="rec">
        <div className="grow">
          <div className="t">Is all the money going into {line.name} yours?</div>
        </div>
        {!split && (
          <div className="btn-row">
            <button type="button" className="btn-outline" onClick={() => run(api.saveOwnShare(line.account_id!, 10_000))}>
              Yes
            </button>
            <button type="button" className="btn-ghost" onClick={() => setSplit(true)}>
              Some is my employer's
            </button>
          </div>
        )}
      </div>
      {split && <SplitAll line={line} today="" run={run} onClose={() => setSplit(false)} />}
    </li>
  )
}

/** How every deposit into a 401(k) is shared, in percents: of your pay (6 and 4) or of the deposit (60 and 40), it's the same. */
function SplitAll({ line, today, run, onClose }: { line: Line; today: string; run: Run; onClose: () => void }) {
  useReturnFocus()
  const had = line.own_share?.share
  // Changing it later leaves the deposits before as they were.
  const [from, setFrom] = useState(had == null ? "" : today)
  const [parts, setParts] = useState(had == null ? ["", ""] : [had / 100, (10_000 - had) / 100].map((n) => String(Math.round(n * 100) / 100)))
  const [you, them] = parts.map(amount)
  const sum = (you ?? 0) + (them ?? 0)
  const share = you == null || them == null || !sum ? null : Math.round((you / sum) * 10_000)
  // A payday can be several deposits, one for each fund.
  const auto = line.deposits.filter((x) => !x.split)
  const last = auto.reduce((d, x) => (x.date > d ? x.date : d), "")
  const total = auto.filter((x) => x.date === last).reduce((s, x) => s + x.cents, 0)
  const mine = share == null ? 0 : Math.round((total * share) / 10_000)
  return (
    <form
      className="card-edit contrib-form"
      aria-label={`Split every deposit into ${line.name}`}
      onSubmit={async (e) => {
        e.preventDefault()
        if (share != null && (await run(api.saveOwnShare(line.account_id!, share, from || null)))) onClose()
      }}
    >
      <div className="form-grid">
        {["You put in, %", "Your employer puts in, %"].map((label, i) => (
          <label key={label}>
            {label}
            <input className="input" autoFocus={i === 0} inputMode="decimal" placeholder={i ? "4" : "6"} value={parts[i]} onChange={(e) => setParts(parts.map((p, k) => (k === i ? e.target.value : p)))} />
          </label>
        ))}
        {had != null && (
          <label>
            Starting
            <input className="input" type="date" value={from} onChange={(e) => setFrom(e.target.value)} />
          </label>
        )}
      </div>
      <p className="hint">{from ? "Deposits before then stay as they are. Clear the date to change them all" : share == null || !total ? "Of your pay or of each deposit, either works" : `${money(mine)} yours and ${money(total - mine)} your employer's on ${txnDate(last)}`}</p>
      <div className="btn-row">
        <button className="btn-accent" disabled={share == null}>
          {from ? "Save" : "Split every deposit"}
        </button>
        <button type="button" className="btn-ghost" onClick={onClose}>
          Cancel
        </button>
      </div>
    </form>
  )
}

/** One account's total for the year, copied from its provider. Without a line: one that isn't linked. */
function Total({ d, kind, line, onClose, run }: { d: Contributions; kind: ContributionKind; line?: Line; onClose: () => void; run: Run }) {
  useReturnFocus()
  const y = d.y
  const linked = line?.account_id
  const [name, setName] = useState(line?.name ?? "")
  const [type, setType] = useState<TaxKind>(line?.kind ?? (kind === "ira" ? "roth" : kind))
  const [amount, setAmount] = useState(line ? (line.cents ? toInput(line.cents) : "") : y.sent ? toInput(y.sent.cents) : "")
  const [employer, setEmployer] = useState(line?.typed?.employer_cents != null ? toInput(line.typed.employer_cents) || "0" : "")
  const [asOf, setAsOf] = useState(d.today)
  const [busy, setBusy] = useState(false)
  const send = async (p: Promise<Msg>) => {
    setBusy(true)
    const ok = await run(p)
    setBusy(false)
    if (ok) onClose()
  }
  const save = (amount: string, as_of: string) => send(api.saveContributionTotal({ id: line?.typed?.id ?? null, account_id: linked ?? null, name, kind: type, year: y.year, amount, ...(kind === "k401" && { employer }), as_of }))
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
            <input className="input" autoFocus={!line} required maxLength={100} placeholder={kind === "ira" ? "Fidelity Roth IRA" : `Old employer's ${NAMES[kind][0]}`} value={name} onChange={(e) => setName(e.target.value)} />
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
          {kind === "k401" ? "Your part for" : "Contributed for"} {y.year}
          <input className="input" autoFocus={!!line} required inputMode="decimal" placeholder="$3,000" value={amount} onChange={(e) => setAmount(e.target.value)} />
        </label>
        {kind === "k401" && (
          <label>
            Your employer put in (optional)
            <input className="input" inputMode="decimal" placeholder="$1,500" value={employer} onChange={(e) => setEmployer(e.target.value)} />
          </label>
        )}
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
function Settings({ d, kind, calc, onClose, run }: { d: Contributions; kind: ContributionKind; /** Only what the calculator uses. */ calc: boolean; onClose: () => void; run: Run }) {
  useReturnFocus()
  const y = d.y
  const [f, setF] = useState({
    birth_year: d.birth_year ? String(d.birth_year) : "",
    family: y.family,
    limit: toInput(d.own[`${kind}_cents`]),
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
          <input className="input" autoFocus inputMode="numeric" maxLength={4} placeholder={kind === "hsa" ? "Raises the limit from 55" : "Raises the limit from 50"} value={f.birth_year} onChange={(e) => set({ birth_year: e.target.value })} />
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
        {!calc && <label>
          Your own {y.year} limit (optional)
          <input className="input" inputMode="decimal" placeholder={y.usual_cents != null ? money(y.usual_cents) : "$7,500"} value={f.limit} onChange={(e) => set({ limit: e.target.value })} />
        </label>}
        {kind === "ira" && (
          <label>
            Lower Roth limit (optional)
            <input className="input" inputMode="decimal" placeholder="If your income reduces it" value={f.roth_limit} onChange={(e) => set({ roth_limit: e.target.value })} />
          </label>
        )}
        {!calc && d.accounts.map((a) => (
          <label key={a.id}>
            {a.name}
            <select className="select" value={kinds[a.id] ?? a.kind} onChange={(e) => setKinds({ ...kinds, [a.id]: e.target.value as TaxKind })}>
              {({ ira: ["roth", "traditional", "other"], hsa: ["hsa", "hsa_invest", "other"], k401: ["k401", "other"] } as const)[kind].map((k) => (
                <option key={k} value={k}>
                  {KIND[k]}
                </option>
              ))}
            </select>
          </label>
        ))}
      </div>
      {!calc && <p className="hint">The limit is for one person, so don't count accounts that are someone else's</p>}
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
