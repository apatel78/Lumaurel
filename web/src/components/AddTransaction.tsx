import { useRef, useState } from "react"
import { api, type Account, type Category, type Txn } from "../api"
import { toInput } from "../format"
import { Chips, useReturnFocus } from "./Bits"
import { FormCard } from "./Phone"
import { lineCents } from "./SplitEditor"
import { CategorySelect } from "./CategorySelect"

type Run = (p: Promise<{ message: string }>) => Promise<boolean>

/** The fields a transaction typed by hand has, for adding one or changing one. */
function Fields({ f, set, today, named, amount }: { named?: boolean; f: Entry; set: (patch: Partial<Entry>) => void; today: string; amount: ReturnType<typeof useAmount> }) {
  return (
    <>
      <div className="field-block wide">
        <span>Money in or out?</span>
        <Chips
          label="Money in or out"
          value={f.direction}
          options={[
            { key: "out", label: "Money out" },
            { key: "in", label: "Money in" },
          ]}
          onChange={(direction) => set({ direction })}
        />
      </div>
      {named && <label>
        {f.direction === "in" ? "From" : "Paid to"}
        <input className="input" autoFocus required maxLength={100} placeholder={f.direction === "in" ? "A friend" : "Farmers market"} value={f.name} onChange={(e) => set({ name: e.target.value })} />
      </label>}
      <label>
        Amount
        <input ref={amount.box} className="input" required inputMode="decimal" placeholder="12.50" aria-invalid={amount.bad} value={f.amount} onChange={(e) => (amount.fixed(), set({ amount: e.target.value }))} />
        {amount.bad && <span className="bad" role="alert">Type an amount like 12.50</span>}
      </label>
      <label>
        Date
        <input className="input" type="date" required max={today} value={f.date} onChange={(e) => set({ date: e.target.value })} />
      </label>
    </>
  )
}

/** Checks the amount before it's sent: a bad one is outlined and gets the keyboard. */
function useAmount() {
  const box = useRef<HTMLInputElement>(null)
  const [bad, setBad] = useState(false)
  const ok = (amount: string) => {
    const good = lineCents(amount) > 0
    setBad(!good)
    if (!good) box.current?.focus()
    return good
  }
  return { box, bad, ok, fixed: () => setBad(false) }
}

type Entry = { name: string; amount: string; direction: "in" | "out"; date: string }

/** Adds something no bank will send: cash, mostly. */
export function AddTransaction({ accounts, categories, today, run, onDone }: { accounts: Account[]; categories: Category[]; today: string; run: Run; onDone: () => void }) {
  useReturnFocus()
  const byHand = accounts.filter((a) => a.is_manual)
  const synced = accounts.filter((a) => !a.is_manual)
  const cash = byHand.find((a) => a.name.toLowerCase() === "cash")
  const [f, setF] = useState<Entry>({ name: "", amount: "", direction: "out", date: today })
  const [account, setAccount] = useState(cash?.id ?? "")
  const [category, setCategory] = useState<number | null>(null)
  const [note, setNote] = useState("")
  const amount = useAmount()
  const [balance, setBalance] = useState(true)
  const picked = accounts.find((a) => a.id === account)
  const keepsBalance = !!picked?.is_manual && picked.balance_cents != null && picked.group !== "investments" && picked.group !== "hsa"
  return (
    <FormCard title="Add a transaction" onClose={onDone}>
      <form
        className="form-grid"
        onKeyDown={(e) => e.key === "Escape" && onDone()}
        onSubmit={async (e) => {
          e.preventDefault()
          if (!amount.ok(f.amount)) return
          if (await run(api.addTransaction({ ...f, account_id: account, category_id: category, note: note || undefined, balance: keepsBalance && balance }))) onDone()
        }}
      >
        <Fields f={f} set={(p) => setF({ ...f, ...p })} today={today} amount={amount} named />
        <label>
          Account
          <select className="select" required value={account} onChange={(e) => setAccount(e.target.value)}>
            {!account && <option value="">Choose account</option>}
            {!cash && <option value="cash">Cash (a new account)</option>}
            {byHand.length > 0 && (
              <optgroup label="Kept by hand">
                {byHand.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </optgroup>
            )}
            {synced.length > 0 && (
              <optgroup label="Synced">
                {synced.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name}
                  </option>
                ))}
              </optgroup>
            )}
          </select>
        </label>
        <label>
          Category
          <CategorySelect cats={categories} value={category} label="Category" placeholder="Optional" none="No category" kinds={f.direction === "in" ? ["income", "expense", "transfer"] : undefined} onChange={setCategory} />
        </label>
        <label>
          Note
          <input className="input" maxLength={500} placeholder="Optional" value={note} onChange={(e) => setNote(e.target.value)} />
        </label>
        {keepsBalance && (
          <label className="check wide">
            <input type="checkbox" checked={balance} onChange={(e) => setBalance(e.target.checked)} />
            Change the balance of {picked!.name} too
          </label>
        )}
        {picked && !picked.is_manual && (
          <p className="hint wide">{picked.name} syncs by itself. If your bank sends this one too, it will count twice, so only add what the bank won't</p>
        )}
        <div className="btn-row wide">
          <button className="btn-accent">Add transaction</button>
          <button type="button" className="btn-ghost" onClick={onDone}>
            Cancel
          </button>
        </div>
      </form>
    </FormCard>
  )
}

/** Changing or deleting one you added, in its panel. */
export function EditByHand({ t, run, onDeleted }: { t: Txn; run: Run; onDeleted: () => void }) {
  const [f, setF] = useState<Entry | null>(null)
  const amount = useAmount()
  const today = new Date().toLocaleDateString("en-CA")
  return (
    <section className="panel-sec">
      <h3>Amount and date</h3>
      {f ? (
        <form
          className="form-grid"
          onSubmit={async (e) => {
            e.preventDefault()
            if (!amount.ok(f.amount)) return
            if (await run(api.editTransaction(t.id, f))) setF(null)
          }}
        >
          <Fields f={f} set={(p) => setF({ ...f, ...p })} today={today} amount={amount} />
          <div className="btn-row wide">
            <button className="btn-accent">Save</button>
            <button type="button" className="btn-ghost" onClick={() => setF(null)}>
              Cancel
            </button>
          </div>
        </form>
      ) : (
        <div className="btn-row">
          <button type="button" className="btn-outline" onClick={() => setF({ name: t.title, amount: toInput(Math.abs(t.amount_cents)), direction: t.amount_cents > 0 ? "in" : "out", date: t.date })}>
            Change
          </button>
          <DeleteButton onConfirm={async () => (await run(api.deleteTransaction(t.id))) && onDeleted()} />
        </div>
      )}
    </section>
  )
}

/** Asks in place: a second popup over the panel would be one too many. */
function DeleteButton({ onConfirm }: { onConfirm: () => void }) {
  const [sure, setSure] = useState(false)
  return (
    <button type="button" className="btn-ghost bad" onBlur={() => setSure(false)} onClick={() => (sure ? onConfirm() : setSure(true))}>
      {sure ? "Delete for good?" : "Delete"}
    </button>
  )
}
