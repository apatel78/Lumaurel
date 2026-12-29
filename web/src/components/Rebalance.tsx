import { useEffect, useState } from "react"
import { api, type InvestPage, type RebalancePlan } from "../api"
import { money, shareOf, shares, shortDate, signed, typeColor } from "../format"
import { positions, rebalance, type Position, type Trade } from "../rebalance"
import type { PageProps } from "../pages/types"
import { Check, FilterMenu } from "./FilterMenu"
import { FoldCard } from "./Fold"

/** A target as it's being typed. `fresh`: something you don't own yet, with a symbol and price of your own. */
interface Row {
  key: string
  percent: string
  fresh?: { symbol: string; price: string }
}
interface Draft {
  rows: Row[]
  pay: RebalancePlan["pay"]
  from: string[] | null
  whole: boolean
}

const number = (s: string) => {
  const typed = s.replace(/[$%\s]/g, "")
  if (typed.includes(",") && !/^\d{1,3}(,\d{3})+(\.\d*)?$/.test(typed)) return null
  const v = typed.replace(/,/g, "")
  return /^(\d+\.?\d*|\.\d+)$/.test(v) ? Number(v) : null
}
/** "12.5" or "12.5%", from 0 to 100. Not "12,5": it could be read as 125. */
const percentOf = (s: string) => {
  const v = s.replace(/%/g, "").trim()
  return /^(\d+\.?\d{0,2}|\.\d{1,2})$/.test(v) && Number(v) <= 100 ? Number(v) : null
}
const badPercent = (s: string) => !!s.trim() && percentOf(s) == null

function draftOf(plan: RebalancePlan | null | undefined, owned: Position[]): Draft {
  if (!plan) return { rows: [], pay: "deposit", from: null, whole: false }
  return {
    ...plan,
    rows: plan.targets.map((t) => ({
      key: t.key,
      percent: t.percent == null ? "" : String(t.percent),
      fresh: owned.some((p) => p.key === t.key) ? undefined : { symbol: t.symbol ?? t.key, price: t.price_cents ? (t.price_cents / 100).toFixed(2) : "" },
    })),
  }
}

/** What's typed, as the server keeps it and the sums use it. A symbol you turn out to own is that holding. */
function planOf(d: Draft): RebalancePlan {
  return {
    targets: d.rows.map((r) => {
      const price = r.fresh ? number(r.fresh.price) : null
      const symbol = r.fresh?.symbol.trim().toUpperCase()
      return { key: symbol || r.key, percent: percentOf(r.percent), symbol: symbol || null, price_cents: price ? Math.max(1, Math.round(price * 100)) : null }
    }),
    pay: d.pay,
    from: d.from,
    whole: d.whole,
  }
}

const NEW = "new:"
/** Changes you haven't saved, by the accounts they're for, so looking at other accounts doesn't lose them. */
const drafts = new Map<string, Draft>()

function TradeText({ t, owned }: { t: Trade | undefined; owned?: Position }) {
  if (!t) return <span className="muted">—</span>
  if (!t.cents) return <span className="muted">No trade needed</span>
  const verb = t.cents > 0 ? "Buy" : "Sell"
  const amount = money(Math.abs(t.cents))
  const all = t.cents < 0 && owned && t.shares === owned.quantity
  return (
    <>
      <strong className="num">{`${verb} ${amount}`}</strong>
      <span className="s num">
        {t.shares == null ? "No price, so no share count" : `${all ? "All " : ""}${shares(t.shares)} ${owned?.type === "crypto" ? "coins" : t.shares === 1 ? "share" : "shares"}`}
        {t.gain != null && t.gain !== 0 && `, ${signed(t.gain)} ${t.gain > 0 ? "gain" : "loss"}`}
      </span>
    </>
  )
}

/** What to buy and sell to make things a set share of the accounts shown. */
export function Rebalance({ d, run }: { d: InvestPage; run: PageProps["run"] }) {
  const { owned, cash } = positions(d.holdings)
  const scope = d.selected?.join() ?? "all"
  const saved = draftOf(d.rebalance, owned)
  const [draft, setDraftState] = useState<Draft>(() => drafts.get(scope) ?? saved)
  const [busy, setBusy] = useState(false)
  const setDraft = (next: Draft) => {
    drafts.set(scope, next)
    setDraftState(next)
  }
  const { rows, pay, from, whole } = draft
  const plan = planOf(draft)
  const total = owned.reduce((s, p) => s + p.value, 0) + cash
  const find = (key: string) => owned.find((p) => p.key === key)
  const listed = new Set(plan.targets.map((t) => t.key))
  const twice = listed.size < plan.targets.length
  const nameless = rows.some((r) => r.fresh && !r.fresh.symbol.trim())
  const bad = rows.some((r) => badPercent(r.percent))
  const answer = rebalance(owned, cash, plan)
  const ok = !twice && answer.problem === null ? answer : null
  const typed = plan.targets.some((t) => t.percent != null)
  const changed = JSON.stringify(plan) !== JSON.stringify(planOf(saved))
  const others = owned.filter((p) => !listed.has(p.key))

  const edit = (i: number, more: Partial<Row>) => setDraft({ ...draft, rows: rows.map((r, j) => (j === i ? { ...r, ...more } : r)) })
  const add = (key: string) => {
    if (!key) return
    setDraft({ ...draft, rows: [...rows, key === NEW ? { key: `${NEW}${Date.now()}`, percent: "", fresh: { symbol: "", price: "" } } : { key, percent: "" }] })
  }
  const save = async () => {
    setBusy(true)
    if (await run(api.saveRebalance(d.selected ?? [], plan))) drafts.delete(scope)
    setBusy(false)
  }

  const paid = ok && [
    ok.deposit > 0 && `Deposit ${money(ok.deposit)}`,
    ok.cashUsed > 0 && `${ok.deposit > 0 ? "use" : "Use"} ${money(ok.cashUsed)} of your cash`,
  ].filter(Boolean).join(" and ")
  const oldest = [...rows.flatMap((r) => find(r.key)?.asOf ?? []), ...(ok?.raise ?? []).flatMap((t) => find(t.key)?.asOf ?? [])].sort()[0]
  const problem = twice
    ? "The same stock is listed twice. Remove one"
    : answer.problem === "over"
      ? `Targets add up to ${Number(answer.sum.toFixed(2))}%. Lower them to 100% or less`
      : answer.problem === "full"
        ? `Targets add up to 100%, but ${money(answer.rest)} of other holdings and cash would stay. Lower a target, or give those a target too`
        : null

  const canSave = changed && !busy && !problem && !nameless && !bad
  const outcome = problem ?? (typed && ok ? paid || (ok.toCash >= 50 ? `${money(ok.toCash)} goes to cash` : ok.raise.length || [...ok.trades.values()].some((t) => t.cents) ? "The sales cover the buys" : "You're on target") : null)
  // Read out once typing stops, not at every key.
  const [said, setSaid] = useState("")
  useEffect(() => {
    const t = setTimeout(() => setSaid(outcome ?? ""), 600)
    return () => clearTimeout(t)
  }, [outcome])

  if (!owned.length) return null
  return (
    <FoldCard id="rebalance" title="Rebalance" className="card rebal" head={changed && <button type="button" className="btn-accent" disabled={!canSave} onClick={save}>Save targets</button>}>
      {rows.length === 0 ? (
        <p className="muted rebal-intro">Pick a stock and the percentage you want it to be.</p>
      ) : (
        <ul className="rec-list rebal-list">
          {rows.map((r, i) => {
            const p = r.fresh ? undefined : find(r.key)
            const name = p ? p.symbol || p.name : r.fresh?.symbol.trim().toUpperCase() || "new stock"
            const t = ok?.trades.get(plan.targets[i].key)
            return (
              <li key={r.key} className="rebal-row">
                {r.fresh ? (
                  <div className="rebal-name rebal-new">
                    <input className="input" aria-label="Symbol" placeholder="Symbol" maxLength={20} autoFocus={!r.fresh.symbol} autoCapitalize="characters" autoCorrect="off" spellCheck={false} value={r.fresh.symbol} onChange={(e) => edit(i, { fresh: { ...r.fresh!, symbol: e.target.value } })} onBlur={() => find(plan.targets[i].key) && !rows.some((x) => x.key === plan.targets[i].key) && edit(i, { key: plan.targets[i].key, fresh: undefined })} />
                    <input className="input" aria-label={`Price per share of ${name}`} placeholder="Price $" inputMode="decimal" maxLength={14} aria-invalid={!!r.fresh.price.trim() && !number(r.fresh.price)} value={r.fresh.price} onChange={(e) => edit(i, { fresh: { ...r.fresh!, price: e.target.value } })} />
                  </div>
                ) : (
                  <div className="rebal-name">
                    <div className="t">
                      {p?.symbol && <span className="ticker" style={{ "--type": typeColor(p.type), background: `${typeColor(p.type)}1f` } as React.CSSProperties}>{p.symbol}</span>} {p?.name}
                    </div>
                    <div className="s num">{p && `${money(p.value)}, now ${shareOf(p.value, total)}`}</div>
                  </div>
                )}
                <label className="rebal-target">
                  <span className="s">Target</span>
                  <input className="input num" inputMode="decimal" maxLength={6} aria-label={`Target percent for ${name}`} aria-describedby={`rebal-trade-${i}`} onKeyDown={(e) => e.key === "Enter" && canSave && save()} autoFocus={!r.fresh && !r.percent} placeholder="0" aria-invalid={badPercent(r.percent)} value={r.percent} onChange={(e) => edit(i, { percent: e.target.value })} />
                  <span className="s">%</span>
                </label>
                <div className="rebal-trade" id={`rebal-trade-${i}`}>
                  <TradeText t={t} owned={p} />
                  {whole && !!t?.shares && <span className="s num">Ends at {shareOf(t.after, 1)}</span>}
                </div>
                <button type="button" className="icon-btn" aria-label={`Remove ${name}`} title="Remove" onClick={() => setDraft({ ...draft, rows: rows.filter((_, j) => j !== i) })}>
                  <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden="true"><path d="m3.5 3.5 7 7m0-7-7 7" /></svg>
                </button>
              </li>
            )
          })}
          {ok?.raise.map((t) => {
            const p = find(t.key)!
            return (
              <li key={`raise-${t.key}`} className="rebal-row">
                <div className="rebal-name">
                  <div className="t">
                    {p.symbol && <span className="ticker" style={{ "--type": typeColor(p.type), background: `${typeColor(p.type)}1f` } as React.CSSProperties}>{p.symbol}</span>} {p.name}
                  </div>
                  <div className="s">Sold to pay for the buys</div>
                </div>
                <span className="s num rebal-target">Ends at {shareOf(t.after, 1)}</span>
                <div className="rebal-trade">
                  <TradeText t={t} owned={p} />
                </div>
              </li>
            )
          })}
        </ul>
      )}
      <div className="rebal-controls">
        <select className="select" aria-label="Add a stock" value="" onChange={(e) => add(e.target.value)}>
          <option value="">Add a stock</option>
          {others.map((p) => (
            <option key={p.key} value={p.key}>{p.symbol ? `${p.symbol} ${p.name}` : p.name}</option>
          ))}
          <option value={NEW}>One you don't own yet</option>
        </select>
        {rows.length > 0 && (
          <>
            <div className="rebal-pay">
              <span className="s" id="rebal-pay">Pay with</span>
              <div className="seg" role="group" aria-labelledby="rebal-pay">
                {([["deposit", "New money"], ["cash", "Cash"], ["sell", "Selling"]] as const).map(([k, label]) => (
                  <button key={k} type="button" aria-pressed={pay === k} onClick={() => setDraft({ ...draft, pay: k })}>
                    {label}
                  </button>
                ))}
              </div>
            </div>
            {pay === "sell" && (
              <FilterMenu
                label="Stocks to sell"
                text={!from ? "Sell some of everything else" : from.length === 1 ? `Sell ${find(from[0])?.symbol || find(from[0])?.name || "1 stock"}` : `Sell from ${from.length} stocks`}
                clear={from ? () => setDraft({ ...draft, from: null }) : undefined}
              >
                {others.map((p) => (
                  <Check
                    key={p.key}
                    on={!from || from.includes(p.key)}
                    onChange={(on) => {
                      const now = from ?? others.map((x) => x.key)
                      const next = on ? [...now, p.key] : now.filter((k) => k !== p.key)
                      setDraft({ ...draft, from: others.every((x) => next.includes(x.key)) ? null : next })
                    }}
                  >
                    {p.symbol || p.name}
                  </Check>
                ))}
              </FilterMenu>
            )}
            <label className="check rebal-whole">
              <input type="checkbox" checked={whole} onChange={(e) => setDraft({ ...draft, whole: e.target.checked })} />
              Whole shares only
            </label>
          </>
        )}
      </div>
      {rows.length > 0 && (
        <div className="rebal-foot">
          {problem ? <span className="bad">{problem}</span> : outcome ? <strong className="num">{outcome}</strong> : <span className="muted">{bad ? "Type each target as a number from 0 to 100" : "Type a target to see what to buy or sell"}</span>}
          <span className="sr-only" role="status">{said}</span>
          <span className="muted">
            {oldest && `Prices from ${shortDate(oldest)}. `}
            {(d.selected?.length ?? d.accounts.length) > 1 && "Treats these accounts as one, though money can't always move between them."}
          </span>
        </div>
      )}
    </FoldCard>
  )
}
