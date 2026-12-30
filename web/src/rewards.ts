import type { CardRate, Category, RewardCard } from "./api"

/** "3%", "4.5%", "2.25%". */
export const back = (n: number) => `${Number(n.toFixed(2))}%`

/** Your points at your value for them: 3 points at 1.5¢ is 4.5%. */
export const worth = (card: Pick<RewardCard, "point_cents">, rate: number) => rate * card.point_cents

export const isOn = (r: CardRate, today: string) => (!r.from || r.from <= today) && (!r.until || r.until >= today)

export interface Back {
  card: RewardCard
  percent: number
  /** What gives it; undefined for the rate on everything. */
  rate?: CardRate
}

/** What each card gives back in a category, best first. A category's own rate comes before one it's under. No category: anything else. */
export function ranked(cards: RewardCard[], c: Category | null, today: string): Back[] {
  return cards
    .filter((card) => card.rates)
    .map((card) => {
      const lines = card.rates!.filter((r) => !r.at && isOn(r, today))
      const under = (ids: number[]) => lines.filter((r) => r.category_ids.some((id) => ids.includes(id))).sort((a, b) => b.rate - a.rate)[0]
      const rate = c ? (under([c.id]) ?? under(c.parent_ids ?? [])) : undefined
      return { card, rate, percent: worth(card, rate ? rate.rate : card.base) }
    })
    .sort((a, b) => b.percent - a.percent || Number(!!b.rate) - Number(!!a.rate))
}

/** The rates for one place only ("Amazon") that beat the best card there anyway, best first. */
export function onlyAt(cards: RewardCard[], c: Category, today: string, beat: number): (Back & { rate: CardRate })[] {
  return cards
    .flatMap((card) => (card.rates ?? []).map((rate) => ({ card, rate, percent: worth(card, rate.rate) })))
    .filter((b) => b.rate.at && isOn(b.rate, today) && b.percent > beat && b.rate.category_ids.some((id) => id === c.id || c.parent_ids?.includes(id)))
    .sort((a, b) => b.percent - a.percent)
}

export interface CardPick {
  /** Every card that gives this much back, best suited first. */
  best: Back[]
  /** null: everything not listed. */
  categories: Category[] | null
}

/** Which card to use for what, in as few lines as possible: categories with the same answer together, and only those that aren't the same as for everything else. */
export function picks(cards: RewardCard[], cats: Category[], today: string): CardPick[] {
  const top = (c: Category | null) => {
    const all = ranked(cards, c, today)
    return all.filter((b) => b.percent === all[0].percent)
  }
  const id = (best: Back[]) => `${best[0]?.percent} ${best.map((b) => b.card.id).sort().join()} ${best.length === 1 ? (best[0].rate?.limit ?? "") + (best[0].rate?.until ?? "") : ""}`
  const rest = top(null)
  if (!rest.length) return []
  const groups = new Map<string, CardPick & { categories: Category[] }>()
  for (const c of cats) {
    const best = top(c)
    const key = id(best)
    if (key === id(rest) || c.parent_ids?.some((p) => groups.get(key)?.categories.some((x) => x.id === p))) continue
    const g = groups.get(key)
    if (g) g.categories.push(c)
    else groups.set(key, { best, categories: [c] })
  }
  return [...[...groups.values()].sort((a, b) => b.best[0].percent - a.best[0].percent), { best: rest, categories: null }]
}

export interface PlacePick {
  place: string
  percent: number
  best: (Back & { rate: CardRate })[]
  /** What it's for there: categories, or just a part of one ("Rental cars"). */
  on: (Category | string)[]
}

/** The rates that need a certain place and beat any card used the usual way: for each place, the best card for each thing. */
export function placePicks(cards: RewardCard[], cats: Category[], today: string): PlacePick[] {
  const out: PlacePick[] = []
  const covered = new Map<string, number>()
  const all = cats
    .flatMap((c) => onlyAt(cards, c, today, ranked(cards, c, today)[0]?.percent ?? 0).filter((b) => b.rate.category_ids.includes(c.id)).map((b) => ({ ...b, c })))
    .sort((a, b) => b.percent - a.percent)
  for (const { c, ...b } of all) {
    // "Capital One Travel: Rental cars" is a part of a category at a place.
    const [place, part] = b.rate.at.split(": ")
    const on = part ?? c
    const key = `${place} ${c.id}`
    if ((covered.get(key) ?? 0) > b.percent) continue
    const line = out.find((p) => p.place === place && p.percent === b.percent)
    if (!line) out.push({ place, percent: b.percent, best: [b], on: [on] })
    else {
      if (!line.best.some((x) => x.card.id === b.card.id)) line.best.push(b)
      if (!line.on.includes(on)) line.on.push(on)
    }
    covered.set(key, b.percent)
  }
  return out
}
