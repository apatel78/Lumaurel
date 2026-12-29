import type { ReactNode } from "react"
import type { Category, Txn } from "../api"
import { txnDate } from "../format"
import { PendingTag } from "./Bits"
import { PhoneRows, usePhone } from "./Phone"
import { CategoryPill } from "./Transactions"

interface Props<T extends Txn> {
  rows: T[]
  cats: Category[]
  onOpen: (id: string) => void
  /** The small line under the name. */
  under: (t: T) => ReactNode
  /** The amount, and its color. */
  amount: (t: T) => { tone: string; text: ReactNode }
  /** On a phone, what follows the category. */
  where?: (t: T) => string | null | undefined
  /** The category the page is about. */
  about?: number
}

/** The short list of transactions on an account's or category's page. Click one to open it. */
export function TxnTable<T extends Txn>({ rows, cats, onOpen, under, amount, where, about }: Props<T>) {
  if (usePhone()) return <PhoneRows rows={rows} cats={cats} onOpen={onOpen} amount={amount} where={where} about={about} />
  return (
    <table className="tx tx-mini">
      <tbody>
        {rows.map((t) => {
          const { tone, text } = amount(t)
          return (
            <tr key={t.id} className={t.pending ? "is-pending" : undefined} onClick={() => onOpen(t.id)}>
              <td className="muted" style={{ width: 80 }}>
                {txnDate(t.date)}
              </td>
              <td>
                <div className="merchant">
                  <button className="link-btn">{t.title}</button>
                  <PendingTag pending={t.pending} />
                </div>
                {under(t)}
              </td>
              <td style={{ width: 200 }}>
                <CategoryPill t={t} cats={cats} />
              </td>
              <td className={`r num ${tone}`} style={{ width: 130 }}>
                {text}
              </td>
            </tr>
          )
        })}
      </tbody>
    </table>
  )
}
