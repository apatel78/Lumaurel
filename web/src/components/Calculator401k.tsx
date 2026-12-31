import { useEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { api, type CalcPlan } from "../api"
import { money, toInput } from "../format"
import { automatic, byMonth, checkPay, CHECKS, checksLeft, front, frontKept, growth, madeUp, monthOf, MOST, plan, runs, type Job, type Paid, type Tier, type Way } from "../k401"

const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"]
const PAID: Record<Paid, string> = { weekly: "Every week", biweekly: "Every 2 weeks", semimonthly: "Twice a month", monthly: "Monthly" }
/** Whole dollars: these are plans, not records. */
const usd = (cents: number) => money(Math.round(cents / 100) * 100)
/** "$85,000", "85000" or "85k"; 0 for anything else. */
const number = (s: string) => {
  const m = /^(\d+\.?\d*|\.\d+)(k?)$/i.exec(s.replace(/[$,%\s]/g, ""))
  return m ? Number(m[1]) * (m[2] ? 1000 : 1) : 0
}
const unread = (s: string) => s.trim() !== "" && !number(s) && !/^\$?0*\.?0*$/.test(s.trim())
const shown = (cents: number | null | undefined) => (cents ? `$${Number(toInput(cents).replace(/,/g, "")).toLocaleString("en-US")}` : "")

/** What to put in from each paycheck to reach the year's 401(k) limit, evenly or sooner. */
export function Calculator({ today, aim, soFar, older, onBorn, start, put: first, onPut, onType }: { today: string; aim: { year: number; limit_cents: number; pay_cap_cents: number | null; catch_up_cents: number; roth_over_cents: number | null; guess: boolean }; soFar: { cents: number; sure: boolean } | null; /** They said when they were born, so a higher limit from 50 is already in. */ older: boolean; onBorn: (year: string) => void; start: CalcPlan | null; /** What you typed as contributed so far, before. */ put?: string; onPut: (s: string) => void; onType: (p: CalcPlan) => void }) {
  const [income, setIncome] = useState(shown(start?.pay_cents))
  const [paid, setPaid] = useState<Paid>(start?.paid ?? "biweekly")
  const [own, setOwn] = useState(() => [0, 1].flatMap((i) => (start?.tiers?.[i] ?? ["", ""]).map(String)))
  const [auto, setAuto] = useState(start?.auto ? String(start.auto) : "")
  const [put, setPut] = useState(first ?? shown(soFar?.cents))
  const [born, setBorn] = useState("")
  const [trueUp, setTrueUp] = useState(start?.true_up ?? false)
  const [at, setAt] = useState(start?.front ? String(start.front) : "")
  const [mine, setMine] = useState(start?.mine ? String(start.mine) : "")
  const [next, setNext] = useState(start?.next_payday ?? "")
  /** What you picked; until then, what suits your pay. */
  const [picked, setHow] = useState<"even" | "front" | "mine" | null>(null)
  const [keep, setKeep] = useState(false)

  const tooMuch = number(own[1]) + number(own[3]) > 100 || number(own[0]) > 1000 || number(own[2]) > 1000
  // Left empty: not known.
  const tiers = useMemo<Tier[] | null>(() => {
    const filled = ([[number(own[0]), number(own[1])], [number(own[2]), number(own[3])]] as Tier[]).filter(([a, b]) => a && b)
    return tooMuch || !filled.length ? null : filled
  }, [own, tooMuch])
  // Kept for next time, a moment after the last change, or on leaving.
  const now: CalcPlan = { pay_cents: number(income) ? Math.round(number(income) * 100) : null, paid, tiers, auto: number(auto) && number(auto) <= 100 ? number(auto) : null, true_up: trueUp, front: number(at) ? Math.min(MOST, number(at)) : null, mine: number(mine) ? Math.min(MOST, number(mine)) : null, next_payday: next || null }
  const text = JSON.stringify(now)
  const saved = useRef(text)
  const save = useRef(() => {})
  save.current = () => {
    if (saved.current === text) return
    saved.current = text
    api.saveContributionPlan(now).catch(() => {})
  }
  useEffect(() => {
    onType(JSON.parse(text))
    const t = setTimeout(() => save.current(), 800)
    return () => clearTimeout(t)
  }, [text])
  useEffect(() => () => save.current(), [])

  const checks = checksLeft(paid, today, aim.year, next)
  const job: Job = { pay_cents: now.pay_cents ?? 0, paid, checks, so_far_cents: Math.round(number(put) * 100), limit_cents: aim.limit_cents, pay_cap_cents: aim.pay_cap_cents, tiers }
  const p = plan(job)
  const given = now.auto ? automatic(job, now.auto) : 0
  // Sooner than evenly, whatever the income.
  const rate = now.front ?? [50, 75].find((r) => r > p.exact + 4) ?? MOST
  const limit = usd(aim.limit_cents)
  const over = job.so_far_cents - aim.limit_cents
  const from = Math.max(0, CHECKS[paid] - checks)
  const firstMonth = checks ? monthOf(job, 0) : 11

  // Past 40% of pay, reaching the limit isn't where most people start: the full match is.
  const least = p.need && p.need <= MOST ? Math.ceil(p.need) : null
  const how = !p.even ? "mine" : (picked ?? (p.exact > 40 ? "mine" : "even"))
  const own1 = now.mine ?? least ?? 10

  // The one answer, and the way of paying in that it stands for.
  let big = ""
  let side = ""
  let also = ""
  let bad = false
  let way: Way | null = null
  const kept = frontKept(job, rate)
  const keeping = keep && !!kept && !trueUp
  const planning = over <= 0 && p.left_cents > 0 && checks > 0 && !!now.pay_cents
  if (over > 0) [big, side, also, bad] = [usd(over), "over the limit", older ? `Ask your plan to take it out by April 15, ${aim.year + 1}` : "50 or older? Add your birth year. If not, ask your plan to take it out by April 15", true]
  else if (p.left_cents === 0) [big, also] = ["Maxed out", `All ${limit} is in for ${aim.year}${given ? `. Your employer still adds ${usd(given)}` : ""}`]
  else if (!checks) [big, side, also] = [usd(p.left_cents), "left", `No paychecks left in ${aim.year}`]
  else if (!now.pay_cents) [big, side, also] = [usd(p.per_month_cents), "a month", `Maxes out ${aim.year}. Add your pay for a percent`]
  else {
    way = how === "mine" ? front(job, own1) : how === "even" ? p.even! : keeping ? kept! : front(job, rate)
    // Counted in paychecks: a month can have one on each side of a change.
    const parts = runs(way.rates)
    const last = parts[parts.length - 1]
    const ending = `, then ${last[0]}% for the last ${last[1] === 1 ? "one" : last[1]}`
    const early = parts.length === 1 && way.full_at != null && monthOf(job, way.full_at - 1) < 11
    big = `${parts[0][0]}%`
    side = keeping && how === "front" ? `of your next ${parts[0][1] === 1 ? "paycheck" : `${parts[0][1]} paychecks`}, then ${parts[1][0]}%${parts.length > 2 ? ending : ""}` : `of each paycheck${parts.length > 1 ? ending : early ? ` until ${MONTHS[monthOf(job, way.full_at! - 1)]}` : ""}`
    if (way.full_at != null) also = `${usd(Math.min(p.left_cents, (way.puts[0] * CHECKS[paid]) / 12))} a month, or ${usd(way.puts[0])} a paycheck`
    else {
      const match = p.match_cents - way.match_cents < 50 && p.match_cents ? " with the full match" : ""
      also = `${usd(job.so_far_cents + way.put_cents)} in ${aim.year}${match}. ${p.even ? `${p.even.rates[0]}% reaches` : "Your pay can't reach"} ${limit}`
    }
  }
  const missed = way && p.match_cents ? Math.max(0, p.match_cents - way.match_cents) : 0
  // One percent all year can miss a little; the plan already weighed that.
  const lost = how === "even" && missed < 10_000 ? 0 : missed
  const made = way && lost >= 50 ? madeUp(job, way) : 0
  const gone = lost - (trueUp ? made : 0)
  const loses = how === "front" && !!p.match_cents && p.match_cents - front(job, rate).match_cents >= 50
  const gains = way && p.even && how === "front" ? growth(job, way, 0.07) - growth(job, p.even, 0.07) : 0

  // Said once you stop typing.
  const answer = [big, side].filter(Boolean).join(" ") + `. ${also}${gone >= 50 ? `. ${usd(gone)} match lost` : ""}`
  const [said, setSaid] = useState("")
  useEffect(() => {
    const t = setTimeout(() => setSaid(answer), 900)
    return () => clearTimeout(t)
  }, [answer])

  const tidy = (set: (s: string) => void) => (e: React.FocusEvent<HTMLInputElement>) => unread(e.target.value) || set(shown(Math.round(number(e.target.value) * 100)))
  const box = (i: number, label: string) => <input className="input" inputMode="decimal" aria-label={label} placeholder="0" value={own[i]} onChange={(e) => setOwn(own.map((v, k) => (k === i ? e.target.value : v)))} />

  let picture: ReactNode = null
  if (over <= 0 && p.left_cents > 0 && checks) {
    const a = byMonth(job, way?.puts ?? Array<number>(checks).fill(p.per_check_cents))
    const months = way && p.even && how !== "mine" ? [p.even, front(job, rate)].flatMap((w) => byMonth(job, w.puts)) : a
    const start = Math.min(11, Math.floor((from * 12) / CHECKS[paid] + 1e-6))
    const before = start && job.so_far_cents ? job.so_far_cents / start : 0
    // Both ways are on one scale, so the same money is the same area.
    const top = Math.max(before, ...a, ...months, how === "mine" ? a[Math.min(11, start + 1)] * 1.4 : 0, 1)
    const high = (c: number) => (c > 50 ? Math.max(2, (c / top) * 84) : 0)
    const left = (i: number) => `calc((100% + var(--gap)) / 12 * ${i})`
    const typical = way ? Math.min(p.left_cents, (way.puts[0] * CHECKS[paid]) / 12) : p.per_month_cents
    const got = way && p.match_cents ? byMonth(job, way.matches) : null
    const could = got && byMonth(job, Array<number>(checks).fill(p.match_cents / checks))
    picture = (
      <div className="k401-year">
        <div role="img" aria-label={`${usd(typical)} a month from ${MONTHS[firstMonth]}${before ? `, after ${usd(job.so_far_cents)} already in` : ""}${way?.full_at != null ? `, reaching ${limit} in ${MONTHS[monthOf(job, way.full_at - 1)]}` : ""}`}>
          <div className="k401-cols">
            {before > 0 && (
              <>
                <div className="k401-col in" style={{ gridColumn: `1 / span ${start}`, height: `${high(before)}%` }} />
                <span className="k401-tag num" style={{ left: 0, bottom: `calc(${high(before)}% + 5px)` }}>
                  {usd(job.so_far_cents)} in
                </span>
              </>
            )}
            {a.map((c, i) => i >= start && <div key={i} className="k401-col" title={`${MONTHS[i]}: ${usd(c)}`} style={{ gridColumn: i + 1, height: `${high(c)}%` }} />)}
            <span className="k401-tag num" style={{ ...(start > 6 ? { right: 0 } : { left: left(start) }), bottom: `calc(${Math.max(...a.slice(start, start > 7 ? 12 : start + 4).map(high), start > 7 ? high(before) + 12 : 0)}% + 5px)` }}>
              {usd(typical)} a month
            </span>
          </div>
          <div className="k401-months">
            {MONTHS.map((m) => (
              <span key={m}>
                {m[0]}
                <span>{m.slice(1, 3)}</span>
              </span>
            ))}
          </div>
        </div>
        {got && could && (
          <>
            <div className="k401-lane" aria-hidden="true">
              {got.map((c, i) => (
                <i key={i} className={i < start ? "none" : trueUp && made >= 50 ? "later" : undefined}>
                  <span style={{ width: lost < 50 ? "100%" : could[i] ? `${Math.min(100, (c / could[i]) * 100)}%` : 0 }} />
                </i>
              ))}
            </div>
            <div className="k401-match num" style={start > 7 && lost < 50 ? { justifyContent: "flex-end" } : { marginLeft: left(Math.min(start, 6)) }}>
              <span>Match {usd((p.match_cents / checks / 12) * CHECKS[paid])} a month</span>
              {trueUp && made >= 50 && <span>{usd(made)} paid after {aim.year}</span>}
              {gone >= 50 && <span className="bad"><b>{usd(gone)}</b> match lost</span>}
            </div>
          </>
        )}
      </div>
    )
  }
  const adds = way ? way.match_cents + (trueUp ? made : 0) : 0
  // What they've added already isn't known here.
  const later = from > 0 && job.so_far_cents > 0
  const total = job.so_far_cents + (way?.put_cents ?? 0)
  const row = (label: string, cents: number) => (
    <div>
      <dt>{label}</dt>
      <dd className="num">{usd(cents)}</dd>
    </div>
  )
  return (
    <div className={`k401-calc${picture ? "" : " done"}`}>
      <div className="k401-hero">
        <p className="k401-set">
          <b className={`num${bad ? " bad" : ""}`}>{big}</b>
          {side && <span>{side}</span>}
        </p>
        <p className="k401-also num">{also}</p>
        {aim.guess && <p className="hint">The {aim.year} limit isn't out yet, so this uses the last one</p>}
      </div>
      <form className="k401-in form-grid" aria-label="Your pay" onSubmit={(e) => e.preventDefault()}>
        <label>
          Yearly pay
          <input className="input" inputMode="decimal" autoComplete="off" placeholder="Without bonuses" aria-invalid={unread(income) || undefined} value={income} onChange={(e) => setIncome(e.target.value)} onBlur={tidy(setIncome)} />
          {unread(income) && <span className="hint bad">Type an amount, like 85,000</span>}
        </label>
        <label>
          Paid
          <select className="select" value={paid} onChange={(e) => setPaid(e.target.value as Paid)}>
            {Object.entries(PAID).map(([k, v]) => (
              <option key={k} value={k}>
                {v}
              </option>
            ))}
          </select>
        </label>
        {!older && (
          <label>
            Year you were born
            <input
              className="input"
              inputMode="numeric"
              maxLength={4}
              placeholder="1990"
              value={born}
              onChange={(e) => setBorn(e.target.value)}
              onBlur={() => /^(19|20)\d\d$/.test(born) && onBorn(born)}
            />
          </label>
        )}
        <label className={older ? "wide" : undefined}>
          Next payday
          <input className="input" type="date" min={today} max={`${aim.year}-12-31`} value={next} onChange={(e) => setNext(e.target.value)} />
        </label>
        <div className="wide k401-match-in" role="group" aria-labelledby="k401-match">
          <span id="k401-match">Employer match (optional)</span>
          <div className="k401-own">
            {box(0, "Percent they add")}% of the first {box(1, "Percent of your pay")}%
            {(tiers || tooMuch || own[2] || own[3]) && (
              <>
                {box(2, "Percent they add after that")}% of the next {box(3, "Percent of your pay after that")}%
              </>
            )}
            {tooMuch && <span className="hint bad">That's more than all of your pay</span>}
          </div>
        </div>
        <div className="wide k401-match-in" role="group" aria-labelledby="k401-auto">
          <span id="k401-auto">Employer adds automatically (optional)</span>
          <div className="k401-own">
            <input className="input" inputMode="decimal" aria-label="Percent of your pay they add whatever you put in" placeholder="0" value={auto} onChange={(e) => setAuto(e.target.value)} />
            <span className="k401-rest">% of your pay, whatever you put in</span>
            {number(auto) > 100 && <span className="hint bad">That's more than all of your pay</span>}
          </div>
        </div>
        <label className="wide">
          Contributed so far in {aim.year}
          <input className="input" inputMode="decimal" autoComplete="off" placeholder="$0" aria-invalid={unread(put) || undefined} value={put} onChange={(e) => (setPut(e.target.value), onPut(e.target.value))} onBlur={tidy(setPut)} />
          {unread(put) && <span className="hint bad">Type an amount, like 3,000</span>}
          {soFar && !soFar.sure && soFar.cents > 0 && job.so_far_cents === soFar.cents && <span className="hint">Check this against your pay stub</span>}
          {soFar && job.so_far_cents > 0 && p.left_cents > 0 && checks > 0 && <span className="hint">Changed jobs? Stop at {usd(p.left_cents)} in the new plan</span>}
        </label>
      </form>
      {picture && (
        <div className="k401-pic">
          {planning && (
            <div className="k401-how">
              {p.even && (
                <div className="seg" role="group" aria-label="How to spread it">
                  {([["even", "Even"], ["front", "Front-loaded"], ["mine", "My percent"]] as const).map(([k, label]) => (
                    <button key={k} type="button" aria-pressed={how === k} onClick={() => setHow(k)}>
                      {label}
                    </button>
                  ))}
                </div>
              )}
              {how === "front" && (
                <label className="k401-at">
                  at
                  <input className="input" inputMode="numeric" aria-label="Percent of pay while front-loading" placeholder={String(rate)} value={at} onChange={(e) => setAt(e.target.value)} onBlur={() => number(at) || setAt("")} />%
                </label>
              )}
              {how === "mine" && (
                <label className="k401-at">
                  {p.even ? "at" : "My percent"}
                  <input className="input" inputMode="numeric" aria-label="Percent of pay to try" placeholder={String(own1)} value={mine} onChange={(e) => setMine(e.target.value)} onBlur={() => number(mine) || setMine("")} />%
                </label>
              )}
            </div>
          )}
          {picture}
          {how === "front" && !tiers && !tooMuch && way?.full_at != null && way.full_at < checks && <p className="hint">Add your match: stopping early can lose some of it</p>}
          {((how === "front" && number(at) > MOST) || (how === "mine" && number(mine) > MOST)) && <p className="hint">{MOST}% is the most, after payroll taxes</p>}
          {way && runs(way.rates).length > 1 && <p className="hint">A new percent can take a paycheck or two to start</p>}
          {older && way && aim.catch_up_cents > 0 && aim.roth_over_cents != null && (now.pay_cents ?? 0) > aim.roth_over_cents && total > aim.limit_cents - aim.catch_up_cents && <p className="hint">The last {usd(aim.catch_up_cents)} may have to be Roth</p>}
          {(made >= 50 || loses) && (
            <div className="k401-ways">
              {how === "front" && kept && !trueUp && (
                <label className="check">
                  <input type="checkbox" checked={keep} onChange={(e) => setKeep(e.target.checked)} />
                  Save enough room to keep the full match
                </label>
              )}
              {!(how === "front" && keeping) && made >= 50 && (
                <label className="check">
                  <input type="checkbox" checked={trueUp} onChange={(e) => setTrueUp(e.target.checked)} />
                  My plan pays missed match later (true-up)
                </label>
              )}
            </div>
          )}
        </div>
      )}
      {way && (
        <dl className="k401-sums">
          {row("Left of a paycheck, before taxes", checkPay(job) - way.puts[0])}
          {row("You put in", total)}
          {p.match_cents > 0 && row(later ? "Employer match from now on" : "Employer match", adds)}
          {given > 0 && row(later ? "Automatic from now on" : "Automatic from your employer", given)}
          {given > 0 && !later && row("Together", total + adds + given)}
          {gains >= 5_000 && row("Extra growth by December, at 7%", gains)}
        </dl>
      )}
      <div className="sr-only" role="status">
        {said}
      </div>
    </div>
  )
}
