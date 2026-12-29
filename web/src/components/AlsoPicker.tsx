import type { Category } from "../api"
import { listed, parentsOf } from "../categories"
import { CategoryMark } from "./CategoryMark"
import { CategorySelect } from "./CategorySelect"

/** The most categories besides the main one (the server's limit too). */
const MAX_ALSO = 10

/** The ones that can stay when `main` becomes the main category: the others are always of its kind. */
export const fitting = (also: number[], main: number, cats: Category[]) => {
  const kind = cats.find((c) => c.id === main)?.kind
  return also.filter((id) => id !== main && cats.find((c) => c.id === id)?.kind === kind)
}

/** The categories something is filed under besides its main one: of the same kind, each with a ✕, and a way to add more. */
export function AlsoPicker({ main, also, categories, onChange }: { main: Category; also: number[]; categories: Category[]; onChange: (ids: number[]) => void }) {
  // It counts in the ones its main category is under already, so they aren't offered.
  const more = also.length < MAX_ALSO
  return (
    <div className="also-in">
      {also.map((id) => {
        const c = categories.find((x) => x.id === id)
        return (
          c && (
            <span className="pill" key={id}>
              <CategoryMark c={c} />
              <span className="pill-name">{c.name}</span>
              <button type="button" aria-label={`Remove ${c.name}`} onClick={() => onChange(also.filter((x) => x !== id))}>
                ✕
              </button>
            </span>
          )
        )
      })}
      {more && (
        <CategorySelect
          className="also-add"
          cats={categories}
          kinds={[main.kind]}
          without={[main.id, ...also, ...(main.parent_ids ?? [])]}
          value={null}
          label="Add another category"
          placeholder="+ Also list in…"
          onChange={(c) => c != null && onChange([...also, c])}
        />
      )}
    </div>
  )
}

/** Where the money counts, when that's more than the main category or it's listed elsewhere too. */
export function AlsoNote({ main, also, categories }: { main: Category; also: number[]; categories: Category[] }) {
  const parents = parentsOf(main, categories)
  if (!also.length && !parents.length) return null
  return (
    <div className="hint">
      The money counts in {listed([main, ...parents].map((c) => c.name))}{also.length > 0 && ". The others only list it"}
    </div>
  )
}
