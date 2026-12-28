import { Fragment, type ReactNode } from "react"
import type { Category, CategoryTotal } from "../api"
import { alsoIn, childrenOf, listed, sharedNote, type Nested } from "../categories"
import { money, signed } from "../format"
import { CategoryMark } from "./CategoryMark"
import { useCollapsed } from "./Fold"

const amount = (cents: number) => (cents < 0 ? signed(cents) : money(cents))

/** What a parent has besides the categories listed under it. */
export function OwnRow({ cents, count, one, href }: { cents: number; count: number; one: string; href: string }) {
  return (
    <li className="cat-row sub">
      <a className="cat-main" href={href}>
        <span className="grow">
          <span className="t">Not in a subcategory</span>
          <span className="s">
            {count} {one}{count === 1 ? "" : "s"}
          </span>
        </span>
        <span className="num amt">{amount(cents)}</span>
      </a>
    </li>
  )
}

/**
 * Categories, each followed by the ones under it, which can be folded away. `line` draws one: under `parent`, or a top-level
 * one with `more` (what's in it) to show.
 */
export function NestedRows<T extends { category_id: number | null; own_count?: number }>({ rows, cats, line, own }: { rows: Nested<T>[]; cats: Category[]; line: (r: T, parent?: number, more?: ReactNode) => ReactNode; own: (r: T) => ReactNode }) {
  const { isShut, toggle } = useCollapsed()
  const note = sharedNote(rows, cats)
  return (
    <>
      {note && <p className="hint shared-note">{note}</p>}
      <ul className="cat-list">
        {rows.map(({ row, under }) => {
          const id = row.category_id
          const names = id == null ? [] : childrenOf(id, cats).filter((c) => !c.archived || under.some((r) => r.category_id === c.id)).map((c) => c.name)
          const key = `cat-group-${id}`
          const shut = isShut(key)
          const includes = `Includes ${listed(names)}`
          const more = !names.length ? undefined : !under.length ? (
            <span className="group-btn">{includes}</span>
          ) : (
            <button type="button" className="group-btn" aria-expanded={!shut} onClick={() => toggle(key)}>
              <svg width="12" height="12" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M3 5.25 7 9l4-3.75" />
              </svg>
              {includes}
            </button>
          )
          return (
            <Fragment key={id ?? "none"}>
              {line(row, undefined, more)}
              {!shut && under.map((r) => line(r, id!))}
              {!shut && under.length > 0 && !!row.own_count && own(row)}
            </Fragment>
          )
        })}
      </ul>
    </>
  )
}

/** Categories with their totals. `parent`: they're all under this one. `alone`: where a parent's own transactions are. */
export function CategoryRows({ rows, cats, one, href, alone, parent: all }: { rows: Nested<CategoryTotal>[]; cats: Category[]; one: string; href: (id: number | null) => string; alone: (id: number) => string; parent?: number }) {
  return (
    <NestedRows
      rows={rows}
      cats={cats}
      own={(r) => <OwnRow cents={r.own_cents ?? 0} count={r.own_count ?? 0} one={one} href={alone(r.category_id!)} />}
      line={(r, under, more) => {
        const c = cats.find((x) => x.id === r.category_id)
        const parent = under ?? all
        return (
          <li key={`${under ?? ""}-${r.category_id ?? "none"}`} className={`cat-row${under != null ? " sub" : more ? " group" : ""}`}>
            <a className="cat-main" href={href(r.category_id)}>
              <CategoryMark c={c} />
              <span className="grow">
                <span className="t">{c?.name ?? "Uncategorized"}</span>
                <span className="s">
                  {r.count} {r.total_cents < 0 ? "refund" : one}{r.count === 1 ? "" : "s"}
                  {parent != null && alsoIn(c, parent, cats)}
                </span>
              </span>
              <span className="num amt">{amount(r.total_cents)}</span>
            </a>
            {more}
          </li>
        )
      }}
    />
  )
}
