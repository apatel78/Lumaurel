import type { Category } from "./api"
import { categoryLabel } from "./components/CategoryMark"

/** The categories it's under that you still use, in your order. */
export const parentsOf = (c: Category, cats: Category[]) => cats.filter((p) => !p.archived && c.parent_ids?.includes(p.id))

/** The categories under it. */
export const childrenOf = (id: number, cats: Category[]) => cats.filter((c) => c.parent_ids?.includes(id))

/** "🍽️ Dining (Food, Going out)": a category in a list to pick from, where each is listed once. */
export function optionLabel(c: Category, cats: Category[]) {
  const parents = parentsOf(c, cats)
  return parents.length ? `${categoryLabel(c)} (${parents.map((p) => p.name).join(", ")})` : categoryLabel(c)
}

/** What a category can be put under: its kind, top level, and in use (or already its parent). Chosen ones first, then those with some already. */
export function possibleParents<C extends Category>(c: { id?: number; kind: string; parent_ids?: number[] }, cats: C[]): C[] {
  const rank = (p: C) => (c.parent_ids?.includes(p.id) ? 0 : childrenOf(p.id, cats).length ? 1 : 2)
  return cats.filter((p) => p.kind === c.kind && p.id !== c.id && !p.parent_ids?.length && (!p.archived || !!c.parent_ids?.includes(p.id))).sort((a, b) => rank(a) - rank(b))
}

/** What can go under a category: its kind, with none of its own, and in use (or already there). The ones there first. */
export function possibleChildren<C extends Category>(c: { id: number; kind: string }, cats: C[]): C[] {
  const there = (x: C) => !!x.parent_ids?.includes(c.id)
  return cats.filter((x) => x.kind === c.kind && x.id !== c.id && !childrenOf(x.id, cats).length && (!x.archived || there(x))).sort((a, b) => Number(there(b)) - Number(there(a)))
}

/** Each category once, the ones under another right after the first they're under. */
export function pickerOrder<C extends Category>(cats: C[]): C[] {
  const ids = new Set(cats.map((c) => c.id))
  const top = cats.filter((c) => !c.parent_ids?.some((p) => ids.has(p)))
  return [...new Set(top.flatMap((c) => [c, ...cats.filter((x) => x.parent_ids?.includes(c.id))]))]
}

/** "Food", "Food and Fun", "Food, Fun and Pets" */
export const listed = (names: string[]) => (names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`)

/** `all` with the ones in `next` put in that order, in the places they had between them. */
export function reorder(all: number[], next: number[]) {
  const moved = new Set(next)
  const queue = [...next]
  return all.map((id) => (moved.has(id) ? queue.shift()! : id))
}

// ---- What the transactions filter has ticked: "3" is a category with the ones under it, "3x" only itself, "none" uncategorized.

const kidsOf = (id: number | string, cats: Category[]) => childrenOf(Number(id), cats).map((c) => String(c.id))
const fullParents = (id: string, picked: string[], cats: Category[]) => (cats.find((c) => String(c.id) === id)?.parent_ids ?? []).map(String).filter((p) => picked.includes(p))

/** Ticked, or under one that is. */
export const isPicked = (id: string, picked: string[], cats: Category[]) => picked.includes(id) || fullParents(id, picked, cats).length > 0

/** Some of what's in it is ticked, but not all. */
export const partlyPicked = (id: string, picked: string[], cats: Category[]) => !picked.includes(id) && (picked.includes(`${id}x`) || kidsOf(id, cats).some((k) => isPicked(k, picked, cats)))

export function pick(id: string, on: boolean, picked: string[], cats: Category[]): string[] {
  const kids = kidsOf(id, cats)
  if (!on) {
    // Taking one out of a ticked parent leaves the rest of that parent.
    const from = fullParents(id, picked, cats)
    const rest = picked.filter((p) => p !== id && p !== `${id}x` && !from.includes(p))
    return [...new Set([...rest, ...from.flatMap((p) => [`${p}x`, ...kidsOf(p, cats).filter((k) => k !== id && !isPicked(k, rest, cats))])])]
  }
  let next = [...picked.filter((p) => p !== `${id}x` && !kids.includes(p)), id]
  // The last missing piece of a parent makes it whole again.
  for (const p of next.filter((x) => x.endsWith("x")).map((x) => x.slice(0, -1))) {
    const all = kidsOf(p, cats)
    if (all.every((k) => isPicked(k, next, cats))) next = [...next.filter((x) => x !== `${p}x` && !all.includes(x)), p]
  }
  return next
}

/** "Food", "Food without Dining", "3 categories" */
export function pickedText(picked: string[], cats: Category[]) {
  const name = (id: string) => cats.find((c) => String(c.id) === id)?.name
  if (!picked.length) return "All categories"
  const alone = picked.filter((p) => p.endsWith("x"))
  if (alone.length === 1) {
    const id = alone[0].slice(0, -1)
    const kids = kidsOf(id, cats)
    const out = kids.filter((k) => !picked.includes(k))
    if (name(id) && picked.every((p) => p === alone[0] || kids.includes(p))) {
      if (out.length === kids.length) return `${name(id)} only`
      if (out.length < 3) return `${name(id)} without ${listed(out.map((k) => name(k)!))}`
    }
  }
  if (picked.length > 1) return `${picked.length} categories`
  return picked[0] === "none" ? "Uncategorized" : (name(picked[0]) ?? "1 category")
}

// ---- What the Spending page leaves out: ids and "none". Each stands for itself; a parent is out when all of it is.

const partsOf = (id: string, cats: Category[]) => [id, ...kidsOf(id, cats)]
export const isShown = (id: string, hidden: string[], cats: Category[]) => !partsOf(id, cats).some((p) => hidden.includes(p))
export const partlyShown = (id: string, hidden: string[], cats: Category[]) => !isShown(id, hidden, cats) && partsOf(id, cats).some((p) => !hidden.includes(p))
/** A parent takes the ones under it along. */
export function show(id: string, on: boolean, hidden: string[], cats: Category[]) {
  const parts = partsOf(id, cats)
  const rest = hidden.filter((h) => !parts.includes(h))
  return on ? rest : [...rest, ...parts]
}
/** "Housing", "Food and Travel", "3 categories"; a parent that's all out stands for the ones under it. */
export function hiddenText(hidden: string[], cats: Category[]) {
  const whole = hidden.filter((h) => kidsOf(h, cats).length && !partlyShown(h, hidden, cats))
  const said = hidden.filter((h) => whole.includes(h) || !whole.some((w) => kidsOf(w, cats).includes(h)))
  const names = said.map((h) => (h === "none" ? "Uncategorized" : (cats.find((c) => String(c.id) === h)?.name ?? "")))
  return names.length > 2 ? `${names.length} categories` : listed(names)
}

type Row = { category_id: number | null }
export type Nested<T> = { row: T; under: T[] }

/** Rows by category, each with the ones under it. One under two parents is in both; one whose parents aren't listed stands alone. */
export function nest<T extends Row>(rows: T[], cats: Category[]): Nested<T>[] {
  const listed = new Set(rows.map((r) => r.category_id))
  const parents = new Map(cats.map((c) => [c.id, (c.parent_ids ?? []).filter((p) => listed.has(p))]))
  const of = (r: T) => (r.category_id == null ? [] : (parents.get(r.category_id) ?? []))
  return rows.filter((r) => !of(r).length).map((row) => ({ row, under: row.category_id == null ? [] : rows.filter((r) => of(r).includes(row.category_id!)) }))
}

/** "Also in Going out", for one listed under `parent` that's under others too. */
export function alsoIn(c: Category | undefined, parent: number, cats: Category[]) {
  const others = c ? parentsOf(c, cats).filter((p) => p.id !== parent) : []
  return others.length ? ` · Also in ${others.map((p) => p.name).join(", ")}` : ""
}

/** Why the rows add up to more than the total: the ones listed under more than one. */
export function sharedNote<T extends Row>(rows: Nested<T>[], cats: Category[]) {
  const name = (id: number | null) => cats.find((c) => c.id === id)?.name ?? ""
  const twice = [...new Set(rows.flatMap((n) => n.under))].map((r) => ({ r, in: rows.filter((n) => n.under.includes(r)) })).filter((x) => x.in.length > 1)
  if (!twice.length) return null
  if (twice.length === 1) return `${name(twice[0].r.category_id)} is in ${listed(twice[0].in.map((n) => name(n.row.category_id)))}, so it counts in each. Your total counts it once.`
  return `${listed(twice.map((x) => name(x.r.category_id)))} are each in more than one category, so they count in each. Your total counts them once.`
}
