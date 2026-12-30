// Adds each new year's IRA and HSA contribution limits to src/limits.json, read from irs.gov. Run by
// .github/workflows/limits.yml every week, or by hand:
//   node script/update-limits.mjs
// The IRS gives the IRA limits in a news release each November, and the HSA ones in Publication 969 around January.
import { readFileSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const OUT = join(dirname(fileURLToPath(import.meta.url)), "../src/limits.json")
const ORDER = ["ira", "ira_catch_up", "hsa_self", "hsa_family", "hsa_catch_up"]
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

// Next year's, before the table has it.
const links = lists.flatMap((html) => [...(html ?? "").matchAll(/href="(\/newsroom\/[^"]*ira-limit[^"]*)"/g)].map((m) => m[1]))
for (const link of new Set(links)) {
  const text = words((await page(link)) ?? "")
  const year = text.match(/limit (?:increases|remains|rises)[^.]{0,40}for (20\d\d)/)?.[1]
  const ira = text.match(/annual contributions to an (?:Individual Retirement Account|IRA)[^$.]{0,60}\$([\d,]+)/)?.[1]
  const up = text.match(/IRA catch-up contribution limit for individuals aged 50 and (?:over|older)[^$]{0,160}\$([\d,]+)/)?.[1]
  if (year && ira && up) add(Number(year), { ira: number(ira), ira_catch_up: number(up) })
  else console.log(`Couldn't read ${link}`)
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
