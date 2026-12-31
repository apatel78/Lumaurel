// Adds each new year's 401(k), IRA and HSA contribution limits to src/limits.json, read from irs.gov. Run by
// .github/workflows/limits.yml every week, or by hand:
//   node script/update-limits.mjs
// The IRS gives the 401(k) and IRA limits in a news release each November, and the HSA ones in Publication 969 around January.
import { readFileSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const OUT = join(dirname(fileURLToPath(import.meta.url)), "../src/limits.json")
const ORDER = ["ira", "ira_catch_up", "hsa_self", "hsa_family", "hsa_catch_up", "k401", "k401_catch_up", "k401_catch_up_60", "k401_pay", "k401_roth_over"]
// Not on any page as a table: k401_roth_over, and next year's k401_pay, are in the November notice's PDF and typed in by hand.
// Until then the app uses the last ones.
const IRS = "https://www.irs.gov"

async function page(path) {
  const r = await fetch(IRS + path, { headers: { "User-Agent": "Mozilla/5.0" }, signal: AbortSignal.timeout(30_000) })
  if (r.status === 404) return null
  if (!r.ok) throw new Error(`${path} answered ${r.status}`)
  return r.text()
}
const words = (html) =>
  html
    .replace(/<(script|style)[\s\S]*?<\/\1>/g, " ")
    .replace(/<[^>]+>/g, " ")
    .replace(/&nbsp;|&#160;/g, " ")
    .replace(/[\u2010-\u2015]/g, "-")
    .replace(/[’‘]/g, "'")
    .replace(/\s+/g, " ")
const number = (s) => Number(s.replace(/[$,]/g, ""))

const now = new Date()
const releases = [now.getUTCFullYear(), now.getUTCFullYear() - 1]
const [table, p969, ...lists] = await Promise.all([
  page("/retirement-plans/cola-increases-for-dollar-limitations-on-benefits-and-contributions"),
  page("/publications/p969"),
  ...releases.map((y) => page(`/newsroom/news-releases-for-november-${y}`)),
])

/** year → what was found */
const found = {}
const add = (year, more) => (found[year] = { ...found[year], ...more })

// "IRAs 2026 2025 IRA contribution limit $7,500 $7,000 IRA catch-up contributions 1,100 1,000"
const t = words(table ?? "").match(/IRAs ((?:20\d\d )+)IRA contribution limit ((?:\$?[\d,]+ )+)IRA catch-up contributions ((?:\$?[\d,]+ )+)/)
if (!t) throw new Error("The IRA limits table has changed: update this script")
const [years, base, more] = t.slice(1).map((s) => s.trim().split(" ").map(number))
years.forEach((y, i) => add(y, { ira: base[i], ira_catch_up: more[i] }))

// "401(k), 403(b), profit-sharing plans, etc. 2026 2025 Annual compensation 360,000 350,000 Elective deferrals $24,500 $23,500
// Catch-up contributions 8,000** 7,500**", and under it "For 2026, this higher catch-up contribution limit is $11,250"
const plans = words(table).match(/profit-sharing plans, etc\. ((?:20\d\d )+)Annual compensation ((?:\$?[\d,]+ )+)Elective deferrals ((?:\$?[\d,]+ )+)Catch-up contributions ((?:\$?[\d,]+\** )+)(.*)/)
if (!plans) throw new Error("The 401(k) limits table has changed: update this script")
const [when, pay, own, up50] = plans.slice(1, 5).map((s) => s.replace(/\*/g, "").trim().split(" ").map(number))
when.forEach((y, i) => add(y, { k401: own[i], k401_catch_up: up50[i], k401_pay: pay[i] }))
const higher = (text) => text.match(/For (20\d\d), this higher catch-up contribution limit (?:is|remains) \$([\d,]+)/)
const up60 = higher(plans[5])
if (up60) add(Number(up60[1]), { k401_catch_up_60: number(up60[2]) })

// Next year's, before the table has it.
const links = lists.flatMap((html) => [...(html ?? "").matchAll(/href="(\/newsroom\/[^"]*ira-limit[^"]*)"/g)].map((m) => m[1]))
for (const link of new Set(links)) {
  const text = words((await page(link)) ?? "")
  const year = text.match(/limit (?:increases|remains|rises)[^.]{0,40}for (20\d\d)/)?.[1]
  const ira = text.match(/annual contributions to an (?:Individual Retirement Account|IRA)[^$.]{0,60}\$([\d,]+)/)?.[1]
  const up = text.match(/IRA catch-up contribution limit for individuals aged 50 and (?:over|older)[^$]{0,160}\$([\d,]+)/)?.[1]
  if (year && ira && up) add(Number(year), { ira: number(ira), ira_catch_up: number(up) })
  else console.log(`Couldn't read ${link}`)
  const k401 = text.match(/401\(k\) plans in (20\d\d) (?:has increased to|remains|is) \$([\d,]+)/)
  const more = text.match(/catch-up contribution limit that generally applies for employees aged 50[^$]{0,200}\$([\d,]+)/)?.[1]
  const most = higher(text)
  if (k401 && more && most?.[1] === k401[1]) add(Number(k401[1]), { k401: number(k401[2]), k401_catch_up: number(more), k401_catch_up_60: number(most[2]) })
  else console.log(`Couldn't read the 401(k) limits in ${link}`)
}

const hsa = [...words(p969 ?? "").matchAll(/For (20\d\d), if you have self-only HDHP coverage, you can contribute up to \$([\d,]+)\. If you have family HDHP coverage, you can contribute up to \$([\d,]+)/g)]
if (!hsa.length) throw new Error("Publication 969 has changed: update this script")
// The extra $1,000 from 55 is set by law, not adjusted each year.
for (const [, y, self, family] of hsa) add(Number(y), { hsa_self: number(self), hsa_family: number(family), hsa_catch_up: 1000 })

const file = JSON.parse(readFileSync(OUT, "utf8"))
const before = JSON.stringify(file.years)
for (const [year, limits] of Object.entries(found)) {
  if (Number(year) < 2025) continue
  for (const [k, v] of Object.entries(limits)) {
    const last = file.years[year]?.[k] ?? file.years[year - 1]?.[k]
    if (!(v > 0) || (last && (v < last * 0.8 || v > last * 1.3))) throw new Error(`${year} ${k} reads ${v}, after ${last}: check it by hand`)
  }
  const all = { ...file.years[year], ...limits }
  file.years[year] = Object.fromEntries(ORDER.filter((k) => k in all).map((k) => [k, all[k]]))
}
if (JSON.stringify(file.years) === before) console.log("Nothing new")
else {
  const lines = Object.entries(file.years).map(([y, l]) => `    "${y}": ${JSON.stringify(l).replace(/([:,{])/g, "$1 ").replace("}", " }")}`)
  writeFileSync(OUT, `{\n  "as_of": "${now.toISOString().slice(0, 10)}",\n  "source": "${file.source}",\n  "years": {\n${lines.join(",\n")}\n  }\n}\n`)
  console.log(`Updated: ${Object.keys(file.years).join(", ")}`)
}
