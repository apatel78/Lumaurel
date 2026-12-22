import { useEffect, useMemo, useState } from "react"
import { money, parseDate, tickLabels } from "../format"

type Point = [string, number]

/** A day as a number, so points sit where their dates are however far apart they come. */
const dayOf = (iso: string) => Math.round(+parseDate(iso) / 864e5)

/** Small trend line for a KPI tile. */
export function Sparkline({ points, width = 84, height = 28 }: { points: Point[]; width?: number; height?: number }) {
  const d = useMemo(() => {
    if (points.length < 2) return ""
    const step = Math.max(1, Math.floor(points.length / 40))
    const pts = points.filter((_, i) => i % step === 0 || i === points.length - 1)
    const vals = pts.map((p) => p[1])
    const min = Math.min(...vals)
    const max = Math.max(...vals)
    const span = max - min || 1
    const from = dayOf(pts[0][0])
    const days = dayOf(pts[pts.length - 1][0]) - from || 1
    return pts.map((p, i) => `${i ? "L" : "M"}${(((dayOf(p[0]) - from) / days) * (width - 4) + 2).toFixed(1)},${(height - 3 - ((p[1] - min) / span) * (height - 6)).toFixed(1)}`).join("")
  }, [points, width, height])
  return (
    <svg width={width} height={height} viewBox={`0 0 ${width} ${height}`} aria-hidden="true">
      <path d={d} fill="none" style={{ stroke: "var(--chart-line)" }} strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  )
}

const H = 232
const PAD = { l: 52, r: 20, t: 24, b: 28 }

function niceTicks(min: number, max: number, count = 3) {
  const span = max - min || Math.abs(max) || 1
  const raw = span / count
  const mag = 10 ** Math.floor(Math.log10(raw))
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= raw) ?? raw
  const lo = Math.floor(min / step) * step
  const hi = Math.ceil(max / step) * step
  const out = []
  for (let v = lo; v <= hi + step / 2; v += step) out.push(v)
  return out
}

/** Net worth over time with axis, month labels and a hover readout. */
export function AreaChart({ points, label }: { points: Point[]; label: string }) {
  const [hover, setHover] = useState<number | null>(null)
  // Drawn at the width it's shown, so the labels stay the same size on a phone.
  const [svg, setSvg] = useState<SVGSVGElement | null>(null)
  const [W, setW] = useState(670)
  useEffect(() => {
    if (!svg || typeof ResizeObserver === "undefined") return
    const ro = new ResizeObserver(([e]) => e.contentRect.width > 0 && setW(Math.round(e.contentRect.width)))
    ro.observe(svg)
    return () => ro.disconnect()
  }, [svg])
  const g = useMemo(() => {
    if (points.length < 2) return null
    const vals = points.map((p) => p[1])
    const ticks = niceTicks(Math.min(...vals), Math.max(...vals))
    const lo = ticks[0]
    const hi = ticks[ticks.length - 1]
    const from = dayOf(points[0][0])
    const days = dayOf(points[points.length - 1][0]) - from || 1
    const at = (day: number) => PAD.l + ((day - from) / days) * (W - PAD.l - PAD.r)
    const x = (i: number) => at(dayOf(points[i][0]))
    const y = (v: number) => PAD.t + (1 - (v - lo) / (hi - lo || 1)) * (H - PAD.t - PAD.b)
    const line = points.map((p, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(p[1]).toFixed(1)}`).join("")
    const area = `${line}L${x(points.length - 1).toFixed(1)},${H - PAD.b}L${PAD.l},${H - PAD.b}Z`
    // Month (or week, for short ranges) labels where the period starts.
    const marks: { day: number; year: number; text: string }[] = []
    const d = parseDate(points[0][0])
    for (let day = from; day <= from + days; day++, d.setDate(d.getDate() + 1)) {
      if (days > 70 ? d.getDate() === 1 : d.getDay() === 1) {
        marks.push({ day, year: d.getFullYear(), text: days > 70 ? d.toLocaleDateString("en-US", { month: "short" }) : d.toLocaleDateString("en-US", { month: "short", day: "numeric" }) })
      }
    }
    const every = Math.ceil(marks.length / Math.max(3, Math.min(12, Math.floor(W / 55))))
    const shown = marks.filter((_, k) => k % every === 0)
    // Over a year, the same months come round again: the first of each year says which one ("Feb ’25").
    const named = shown.map((m, k) => (days > 370 && m.year !== shown[k - 1]?.year ? { ...m, text: `${m.text} ’${String(m.year).slice(2)}` } : m))
    return { ticks, labels: tickLabels(ticks), at, x, y, line, area, marks: named }
  }, [points, W])

  if (!g) return <div className="empty">Not enough history yet</div>
  const last = points[points.length - 1]
  const h = hover ?? points.length - 1
  const hp = points[h]

  const onMove = (e: React.PointerEvent<SVGSVGElement>) => {
    const r = e.currentTarget.getBoundingClientRect()
    const px = ((e.clientX - r.left) / r.width) * W
    let near = 0
    for (let i = 1; i < points.length; i++) if (Math.abs(g.x(i) - px) < Math.abs(g.x(near) - px)) near = i
    setHover(near)
  }

  return (
    <svg
      ref={setSvg}
      tabIndex={0}
      onKeyDown={(e) => {
        const by = e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : 0
        if (!by) return
        e.preventDefault()
        setHover(Math.max(0, Math.min(points.length - 1, h + by)))
      }}
      onBlur={() => setHover(null)}
      viewBox={`0 0 ${W} ${H}`}
      role="img"
      aria-label={label}
      style={{ width: "100%", height: "auto", display: "block", touchAction: "pan-y" }}
      onPointerMove={onMove}
      onPointerLeave={() => setHover(null)}
    >
      <defs>
        <linearGradient id="nwfill" x1="0" x2="0" y1="0" y2="1">
          <stop offset="0" style={{ stopColor: "var(--chart-line)" }} stopOpacity="0.22" />
          <stop offset="1" style={{ stopColor: "var(--chart-line)" }} stopOpacity="0" />
        </linearGradient>
      </defs>
      <g style={{ stroke: "var(--grid)" }} strokeWidth="1">
        {g.ticks.map((t) => (
          <line key={t} x1={PAD.l} x2={W - PAD.r} y1={g.y(t)} y2={g.y(t)} />
        ))}
      </g>
      <g fontSize="12" style={{ fill: "var(--muted)" }} textAnchor="end">
        {g.ticks.map((t, i) => (
          <text key={t} x={PAD.l - 8} y={g.y(t) + 4}>
            {g.labels[i]}
          </text>
        ))}
      </g>
      <path d={g.area} fill="url(#nwfill)" />
      <path d={g.line} fill="none" style={{ stroke: "var(--chart-line)" }} strokeWidth="2" strokeLinejoin="round" strokeLinecap="round" />
      <g fontSize="12" style={{ fill: "var(--muted)" }} textAnchor="middle">
        {g.marks.map((m) => (
          <text key={m.day} x={g.at(m.day)} y={H - 8}>
            {m.text}
          </text>
        ))}
      </g>
      <line x1={g.x(h)} x2={g.x(h)} y1={PAD.t} y2={H - PAD.b} style={{ stroke: "var(--chart-cursor)" }} strokeDasharray="3 3" opacity={hover == null ? 0 : 1} />
      <circle cx={g.x(h)} cy={g.y(hp[1])} r="4" style={{ fill: "var(--chart-line)", stroke: "var(--chart-dot-ring)" }} strokeWidth="2" />
      <text x={W - PAD.r} y={14} textAnchor="end" fontSize="12" fontWeight="600" style={{ fill: "var(--text)" }}>
        {hover == null ? money(last[1]) : `${parseDate(hp[0]).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" })} · ${money(hp[1])}`}
      </text>
    </svg>
  )
}
