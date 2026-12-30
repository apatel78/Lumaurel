// Rewrites src/cards.json, the credit card rates Lumaurel knows, from CardFacts: https://github.com/WeiqiZhou2002/cardfacts
// (public domain, each rate read from the issuer's own page). Run by .github/workflows/cards.yml every week, or by hand:
//   node script/update-cards.mjs
import { execFileSync } from "node:child_process"
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const OUT = join(dirname(fileURLToPath(import.meta.url)), "../src/cards.json")
const PORTALS = { Chase: "Chase Travel", "American Express": "Amex Travel", "Capital One": "Capital One Travel", Citi: "Citi Travel", "U.S. Bank": "U.S. Bank Travel Center" }

const line = (rate, kinds, more = {}) => ({ rate, kinds, at: "", limit: "", from: null, until: null, ...more })
const QUARTER = "$1,500 a quarter, once activated"
/**
 * What CardFacts doesn't have yet. `usual`: the card meant when a bank's name for it says nothing more than the bank.
 * `names`: other names banks give it. A line is only added while CardFacts has none for the same dates, place and kind.
 */
const EXTRA = {
  "us-chase-prime-visa": { names: ["Amazon Prime"], lines: [line(5, ["groceries"], { at: "Whole Foods and Amazon Fresh" }), line(5, ["travel"], { at: "Chase Travel" })] },
  "us-chase-sapphire-preferred": { lines: [line(2, ["transit"])] },
  "us-robinhood-gold-card": { usual: true },
  "us-apple-card": { usual: true, base: 1, lines: [line(2, [], { at: "Apple Pay" })] },
  "us-citi-strata": { base: 1 },
  "us-discover-it-cash-back": {
    usual: true,
    names: ["Discover it"],
    lines: [
      line(5, ["dining", "entertainment", "utilities"], { limit: QUARTER, from: "2026-10-01", until: "2026-12-31" }),
      line(5, ["groceries", "home_improvement"], { limit: QUARTER, from: "2027-01-01", until: "2027-03-31" }),
      line(5, ["online_retail"], { at: "Department stores", limit: QUARTER, from: "2027-01-01", until: "2027-03-31" }),
    ],
  },
}

const dollars = (n) => `$${Number(n).toLocaleString("en-US")}`
const PERIODS = { annual: "a year", quarterly: "a quarter", monthly: "a month" }

/** Where or when only it counts; "" for anywhere. */
function place(v, issuer) {
  const c = v.conditions ?? {}
  if (c.selection?.type === "top_spend") return "Only its top categories each month"
  if (c.time_window) return "Only at certain times"
  if (c.merchants?.length) return c.merchants.slice(0, 3).join(", ")
  if (c.minimum_transaction_amount) return `Purchases of ${dollars(c.minimum_transaction_amount)} or more`
  const channels = c.channels ?? ["any"]
  if (channels.includes("any")) return c.online_only ? "Online orders" : ""
  const portal = PORTALS[issuer] ?? `${issuer} travel site`
  return channels.includes("issuer_portal") ? (channels.includes("direct") ? `Booked directly or on ${portal}` : portal) : "Booked directly"
}

function card(c, today) {
  const extra = EXTRA[c.id] ?? {}
  let base = extra.base ?? null
  const lines = []
  for (const e of c.earn_rates) {
    for (const v of e.versions) {
      if (v.rate == null || (v.effective_to && v.effective_to < today)) continue
      const rate = Number(v.rate)
      const at = place(v, c.issuer)
      const chosen = v.conditions?.selection?.type === "rotating" ? v.conditions.selection.categories : null
      if (e.category === "everything_else" && !at && !v.cap) {
        if (!v.effective_from || v.effective_from <= today) base = rate
        continue
      }
      const cap = v.cap ? `${dollars(v.cap.amount)} ${PERIODS[v.cap.period] ?? ""}`.trim() : ""
      const on = v.conditions?.requires_activation ? "once activated" : ""
      const kinds = e.category === "everything_else" ? [] : (chosen ?? [e.category])
      // A capped rate on everything is the card's rate until then.
      if (!kinds.length && !at) base = rate
      else lines.push(line(rate, kinds, { at, limit: [cap, on].filter(Boolean).join(", "), from: v.effective_from, until: v.effective_to }))
    }
  }
  for (const x of extra.lines ?? []) {
    if (x.until && x.until < today) continue
    if (!lines.some((l) => l.from === x.from && l.at === x.at && (x.from || l.kinds.some((k) => x.kinds.includes(k))))) lines.push(x)
  }
  // Without its rate on everything else, nothing can be compared.
  if (base == null) return null
  const merged = new Map()
  for (const l of lines) {
    if (l.kinds.length && !l.at && l.rate <= base) continue
    const key = JSON.stringify([l.rate, l.at, l.limit, l.from, l.until, !l.kinds.length])
    const same = merged.get(key)
    if (same) same.kinds.push(...l.kinds.filter((k) => !same.kinds.includes(k)))
    else merged.set(key, { ...l, kinds: [...l.kinds] })
  }
  return { key: c.id, name: c.name, issuer: c.issuer, names: [...(c.aliases ?? []), ...(extra.names ?? [])], usual: !!extra.usual, points: c.rewards?.unit !== "cash", base, rates: [...merged.values()].sort((a, b) => b.rate - a.rate) }
}

const dir = mkdtempSync(join(tmpdir(), "cardfacts-"))
try {
  const res = await fetch("https://codeload.github.com/WeiqiZhou2002/cardfacts/tar.gz/refs/heads/main")
  if (!res.ok) throw new Error(`CardFacts answered ${res.status}`)
  writeFileSync(join(dir, "data.tgz"), Buffer.from(await res.arrayBuffer()))
  execFileSync("tar", ["-xzf", join(dir, "data.tgz"), "-C", dir, "--strip-components=1"])
  const today = new Date().toISOString().slice(0, 10)
  const files = readdirSync(join(dir, "data"), { recursive: true }).filter((f) => f.endsWith(".json")).sort()
  const cards = files.map((f) => card(JSON.parse(readFileSync(join(dir, "data", f), "utf8")), today)).filter(Boolean)
  const before = JSON.parse((() => { try { return readFileSync(OUT, "utf8") } catch { return '{"cards":[]}' } })())
  if (cards.length < 50 || cards.length < before.cards.length * 0.8) throw new Error(`Only ${cards.length} cards, down from ${before.cards.length}: not replacing them`)
  if (JSON.stringify(cards) === JSON.stringify(before.cards)) console.log("Nothing changed")
  else {
    // One card a line, so a change reads well in a pull request.
    writeFileSync(OUT, `{"as_of": "${today}", "source": "https://github.com/WeiqiZhou2002/cardfacts", "cards": [\n${cards.map((c) => JSON.stringify(c)).join(",\n")}\n]}\n`)
    console.log(`${cards.length} cards`)
  }
} finally {
  rmSync(dir, { recursive: true, force: true })
}
