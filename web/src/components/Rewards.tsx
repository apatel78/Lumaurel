// Credit card rewards, where they're of use: the best card for each category (Spending and a category's page), and a card's own
// rates (its account page).
import { useState } from "react"
import { api, type CardPreset, type CardRate, type Category, type RewardCard, type SavedRewards } from "../api"
import type { PageProps } from "../pages/types"
import { txnDate } from "../format"
import { back, isOn, onlyAt, picks, placePicks, ranked, worth } from "../rewards"
import { useReturnFocus } from "./Bits"
import { CategoryMark } from "./CategoryMark"
import { CategorySelect } from "./CategorySelect"
import { FoldCard } from "./Fold"
import { useLoad } from "./load"

type Props = Pick<PageProps, "o" | "version">
const names = (cards: { card: RewardCard }[]) => (cards.length > 3 ? `${cards[0].card.name} or ${cards.length - 1} others` : cards.map((b) => b.card.name).join(" or "))

/** Which card to use for what, on Spending. Nothing without a card whose rates are known. */
export function BestCards({ o, version }: Props) {
  const { d } = useLoad(api.cards, [version])
  if (!d?.cards.some((c) => c.rates)) return null
  const cats = o.categories.filter((c) => c.kind === "expense" && !c.archived)
  // Parents first, so what's under one with the same answer isn't listed again.
  const inOrder = [...cats.filter((c) => !c.parent_ids?.length), ...cats.filter((c) => c.parent_ids?.length)]
  const links = (list: (Category | string)[]) =>
    list.map((c, i) => (
      <span key={i}>
        {i > 0 && ", "}
        {typeof c === "string" ? c : <a href={`#/spending/${c.id}`}>{c.name}</a>}
      </span>
    ))
  const places = placePicks(d.cards, cats, d.today)
  return (
    <FoldCard id="sp-cards" title="Best card to use">
      <div className="best-cols">
      <div>
      <h3>Anywhere</h3>
      <ul className="rates best">
        {picks(d.cards, inOrder, d.today).map((p, i) => (
          <li key={i}>
            <b className="num good">{back(p.best[0].percent)}</b>
            <span>
              <span className="t">{names(p.best)}</span>
              <span className="for">{p.categories ? links(p.categories) : "Everything else"}</span>
              {p.best.length === 1 && <Terms r={p.best[0].rate} />}
            </span>
          </li>
        ))}
      </ul>
      </div>
      {places.length > 0 && (
        <div>
          <h3>Only in certain places</h3>
          <ul className="rates best">
            {places.map((p, i) => (
              <li key={i}>
                <b className="num good">{back(p.percent)}</b>
                <span>
                  <span className="t">{names(p.best)}</span>
                  <span className="for">
                    {p.place} ({links(p.on)})
                  </span>
                  {p.best.length === 1 && <Terms r={{ ...p.best[0].rate, at: "" }} />}
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      </div>
    </FoldCard>
  )
}

/** Every card for one category, best first. */
export function CategoryCards({ category, version }: { category: Category; version: number }) {
  const { d } = useLoad(api.cards, [version])
  const all = d ? ranked(d.cards, category, d.today) : []
  if (!d || !all.length) return null
  return (
    <FoldCard id="cat-cards" title="Best card to use">
      <ul className="rates best">
        {[...onlyAt(d.cards, category, d.today, all[0].percent), ...all].map((b, i) => (
          <li key={i}>
            <b className={b.percent === all[0].percent ? "num good" : "num"}>{back(b.percent)}</b>
            <span>
              <a className="t" href={`#/accounts/${b.card.id}`}>{b.card.name}</a>
              <Terms r={b.rate} />
            </span>
          </li>
        ))}
      </ul>
    </FoldCard>
  )
}

/** What this card gives back, on its account page. */
export function CardRewards({ id, o, version, run }: Props & { id: string; run: PageProps["run"] }) {
  const { d } = useLoad(api.cards, [version])
  const [editing, setEditing] = useState(false)
  const card = d?.cards.find((c) => c.id === id)
  if (!d || !card) return null
  const preset = d.presets.find((p) => p.key === card.preset)
  return (
    <FoldCard
      id="ac-rewards"
      title="Rewards"
      head={
        !editing && (
          <button type="button" className="btn-ghost" onClick={() => setEditing(true)}>
            {card.rates ? "Edit" : "Add rates"}
          </button>
        )
      }
    >
      {editing ? (
        <Editor card={card} presets={d.presets} cats={o.categories} onClose={() => setEditing(false)} onSave={(r) => run(api.saveCard(id, r))} />
      ) : card.rates ? (
        <>
          <Rates card={card} rates={card.rates} base={card.base} cats={o.categories} today={d.today} />
          {preset && <p className="hint">Published rates for {preset.name}</p>}
        </>
      ) : (
        <div className="empty">Add what it gives back to see when to use it</div>
      )}
    </FoldCard>
  )
}

/** Where, until when and up to how much a rate counts. */
function Terms({ r, today }: { r?: CardRate; today?: string }) {
  if (!r) return null
  const parts = [r.at, today && r.from && r.from > today ? `From ${txnDate(r.from)}` : r.until ? `Until ${txnDate(r.until)}` : "", r.limit && `Up to ${r.limit}`]
    .filter(Boolean)
    .map((s, i) => (i ? s.replace(/^(From|Until|Up) /, (w) => w.toLowerCase()) : s))
  return parts.length ? <span className="s">{parts.join(", ")}</span> : null
}

function Rates({ card, rates, base, cats, today }: { card: Pick<RewardCard, "point_cents">; rates: CardRate[]; base: number; cats: Category[]; today: string }) {
  const lines = rates.filter((r) => !r.until || r.until >= today).sort((a, b) => Number(isOn(b, today)) - Number(isOn(a, today)) || b.rate - a.rate)
  return (
    <ul className="rates">
      {lines.map((r, i) => {
        const on = r.category_ids.map((id) => cats.find((c) => c.id === id)?.name).filter(Boolean)
        return (
          <li key={i} className={isOn(r, today) ? undefined : "later"}>
            <b className="num">{back(worth(card, r.rate))}</b>
            <span>
              {on.join(", ") || r.at}
              <Terms r={on.length ? r : { ...r, at: "" }} today={today} />
            </span>
          </li>
        )
      })}
      <li>
        <b className="num">{back(worth(card, base))}</b>
        <span>{lines.length ? "Everything else" : "Everything"}</span>
      </li>
    </ul>
  )
}

type Draft = Omit<CardRate, "rate"> & { rate: string; key: number }
let keys = 0
const draft = (r: CardRate): Draft => ({ ...r, rate: String(r.rate), key: ++keys })
const number = (s: string) => (/^(\d+\.?\d*|\.\d+)$/.test(s.replace(/[%¢\s]/g, "")) ? Number(s.replace(/[%¢\s]/g, "")) : NaN)

function Editor({ card, presets, cats, onClose, onSave }: { card: RewardCard; presets: CardPreset[]; cats: Category[]; onClose: () => void; onSave: (r: SavedRewards) => Promise<boolean> }) {
  useReturnFocus()
  const [preset, setPreset] = useState(card.preset)
  const [base, setBase] = useState(card.rates ? String(card.base) : "1")
  const [rates, setRates] = useState<Draft[]>(() => (card.rates ?? []).map(draft))
  const [point, setPoint] = useState(String(card.point_cents))
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const known = presets.find((p) => p.key === preset)
  const set = (key: number, r: Partial<Draft>) => setRates((all) => all.map((x) => (x.key === key ? { ...x, ...r } : x)))
  /** Your own rates, starting from the card's. */
  const own = () => {
    if (known) {
      setBase(String(known.base))
      setRates(known.rates.map(draft))
    }
    setPreset(null)
  }
  const save = async () => {
    const point_cents = number(point)
    if (!(point_cents > 0 && point_cents <= 100)) return setError("Enter what a point is worth in cents, like 1 or 1.5")
    let out: SavedRewards
    if (known) out = { preset: known.key, point_cents }
    else {
      const lines = rates.map(({ key: _, ...r }) => ({ ...r, rate: number(r.rate) }))
      if (![number(base), ...lines.map((r) => r.rate)].every((n) => n >= 0 && n <= 100)) return setError("Enter each rate as a number from 0 to 100, like 3 or 1.5")
      if (lines.some((r) => !r.category_ids.length && !r.at.trim())) return setError("Pick a category for each rate")
      out = { preset: null, point_cents, base: number(base), rates: lines }
    }
    setBusy(true)
    const ok = await onSave(out)
    setBusy(false)
    if (ok) onClose()
  }
  return (
    <form
      className="card-edit"
      aria-label={`Rates for ${card.name}`}
      onSubmit={(e) => {
        e.preventDefault()
        save()
      }}
    >
      <div className="form-grid">
        <label>
          Card
          <select className="select" autoFocus value={preset ?? ""} onChange={(e) => (e.target.value ? setPreset(e.target.value) : own())}>
            <option value="">My own rates</option>
            {[...new Set(presets.map((p) => p.issuer))].map((issuer) => (
              <optgroup key={issuer} label={issuer}>
                {presets
                  .filter((p) => p.issuer === issuer)
                  .map((p) => (
                    <option key={p.key} value={p.key}>
                      {p.name}
                    </option>
                  ))}
              </optgroup>
            ))}
          </select>
        </label>
        {(!known || known.points) && (
          <label>
            A point is worth (¢)
            <input className="input" inputMode="decimal" value={point} onChange={(e) => setPoint(e.target.value)} />
          </label>
        )}
        {!known && (
          <label>
            Everything else (%)
            <input className="input" inputMode="decimal" value={base} onChange={(e) => setBase(e.target.value)} />
          </label>
        )}
      </div>
      {!known && (
        <>
          {rates.map((r, i) => (
            <fieldset key={r.key} className="rate-edit">
              <legend className="sr-only">Rate {i + 1}</legend>
              <div className="rate-cats">
                <input className="input" inputMode="decimal" aria-label="Percent back" placeholder="3" value={r.rate} onChange={(e) => set(r.key, { rate: e.target.value })} />
                <span className="muted">% on</span>
                {r.category_ids.map((id) => {
                  const c = cats.find((x) => x.id === id)
                  return (
                    c && (
                      <span className="pill" key={id}>
                        <CategoryMark c={c} />
                        <span className="pill-name">{c.name}</span>
                        <button type="button" aria-label={`Remove ${c.name}`} onClick={() => set(r.key, { category_ids: r.category_ids.filter((x) => x !== id) })}>
                          ✕
                        </button>
                      </span>
                    )
                  )
                })}
                <CategorySelect className="also-add" cats={cats} kinds={["expense"]} without={r.category_ids} value={null} label="Add a category" placeholder="+ Category" onChange={(c) => c != null && set(r.key, { category_ids: [...r.category_ids, c] })} />
              </div>
              <div className="form-grid">
                <label>
                  Only at (optional)
                  <input className="input" maxLength={60} placeholder="Amazon" value={r.at} onChange={(e) => set(r.key, { at: e.target.value })} />
                </label>
                <label>
                  Up to (optional)
                  <input className="input" maxLength={60} placeholder="$1,500 a quarter" value={r.limit} onChange={(e) => set(r.key, { limit: e.target.value })} />
                </label>
                <label>
                  Starts (optional)
                  <input className="input" type="date" value={r.from ?? ""} onChange={(e) => set(r.key, { from: e.target.value || null })} />
                </label>
                <label>
                  Ends (optional)
                  <input className="input" type="date" value={r.until ?? ""} onChange={(e) => set(r.key, { until: e.target.value || null })} />
                </label>
              </div>
              <button type="button" className="link-btn small" onClick={() => setRates(rates.filter((x) => x.key !== r.key))}>
                Remove this rate
              </button>
            </fieldset>
          ))}
          <button type="button" className="btn-outline" onClick={() => setRates([...rates, draft({ rate: 0, category_ids: [], at: "", limit: "", from: null, until: null })].map((r, i, all) => (i === all.length - 1 ? { ...r, rate: "" } : r)))}>
            Add a rate
          </button>
        </>
      )}
      {error && <p className="bad" role="alert">{error}</p>}
      <div className="btn-row">
        <button className="btn-accent" disabled={busy}>
          Save
        </button>
        <button type="button" className="btn-ghost" onClick={onClose}>
          Cancel
        </button>
        {known && (
          <button type="button" className="btn-ghost" onClick={own}>
            Change the rates
          </button>
        )}
      </div>
    </form>
  )
}
