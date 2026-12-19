// Stroke icons from the approved design (24px grid, drawn at 16px).
type P = { size?: number }
const base = (size = 16) => ({
  width: size,
  height: size,
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.8,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  "aria-hidden": true,
})

// The Lumaurel mark: same drawing as script/make-icons.js.
export const Logo = () => (
  <svg width="26" height="26" viewBox="0 0 64 64" aria-hidden="true">
    <rect width="64" height="64" rx="14" fill="#0e1a2c" />
    <defs>
    <radialGradient id="lm-logo-top" cx=".35" cy=".25" r=".9"><stop offset="0" stopColor="#fff2c4"/><stop offset=".45" stopColor="#e6b54a"/><stop offset="1" stopColor="#8a6418"/></radialGradient>
    <radialGradient id="lm-logo-bot" cx=".35" cy="0" r="1"><stop offset="0" stopColor="#c7e8ae"/><stop offset=".5" stopColor="#85bb65"/><stop offset="1" stopColor="#2b5521"/></radialGradient>
    </defs>
    <ellipse cx="32" cy="49" rx="23" ry="5" fill="none" stroke="#4d6d96" strokeWidth="1.5" opacity={0.7}/>
    <ellipse cx="32" cy="49" rx="14" ry="3" fill="none" stroke="#4d6d96" strokeWidth="1.5"/>
    <path d="M32 4 V16" stroke="#e8eaee" strokeWidth="2.4" strokeLinecap="round"/>
    <path d="M17 31 A15 15 0 0 1 47 31 Z" fill="url(#lm-logo-top)"/>
    <path d="M17 31 A15 15 0 0 0 47 31 Z" fill="url(#lm-logo-bot)"/>
    <rect x="16.5" y="29.5" width="31" height="3" fill="#f4f4f4"/>
    <path d="M34.00 20.75 C33.50 19.50 29.75 19.50 29.75 21.50 C29.75 23.25 34.00 23.00 34.00 25.25 C34.00 27.50 30.25 27.50 29.50 26.25" fill="none" stroke="#6e4f12" strokeWidth="2" strokeLinecap="round"/><path d="M32.00 18.50 V28.50" stroke="#6e4f12" strokeWidth="2" strokeLinecap="round"/>
    <ellipse cx="24.5" cy="21.5" rx="4" ry="2.2" fill="#fff" opacity={0.6} transform="rotate(-35 24.5 21.5)"/>
  </svg>
)
export const IOverview = ({ size }: P) => (
  <svg {...base(size)}>
    <rect x="3" y="3" width="7" height="7" rx="1.5" />
    <rect x="14" y="3" width="7" height="7" rx="1.5" />
    <rect x="3" y="14" width="7" height="7" rx="1.5" />
    <rect x="14" y="14" width="7" height="7" rx="1.5" />
  </svg>
)
export const IList = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01" />
  </svg>
)
export const IPie = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M21 12A9 9 0 1 1 12 3v9z" />
    <path d="M15 3.5A9 9 0 0 1 20.5 9H15z" />
  </svg>
)
export const IIncome = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M12 3v12M7 10l5 5 5-5M4 20h16" />
  </svg>
)
export const ITrend = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M3 17l6-6 4 4 8-8M15 7h6v6" />
  </svg>
)
export const IBank = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M3 10l9-6 9 6M5 10v8M19 10v8M9.5 10v8M14.5 10v8M3 21h18" />
  </svg>
)
export const ISettings = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1" />
    <circle cx="15" cy="6" r="2" />
    <circle cx="9" cy="12" r="2" />
    <circle cx="17" cy="18" r="2" />
  </svg>
)
export const ISync = ({ size = 14 }: P) => (
  <svg {...base(size)} strokeWidth={2}>
    <path d="M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7" />
  </svg>
)
export const ISearch = ({ size }: P) => (
  <svg {...base(size)} strokeWidth={2}>
    <circle cx="11" cy="11" r="7" />
    <path d="M20 20l-3.5-3.5" />
  </svg>
)
export const IPrev = ({ size }: P) => (
  <svg {...base(size)} strokeWidth={2}>
    <path d="M15 6l-6 6 6 6" />
  </svg>
)
export const INext = ({ size }: P) => (
  <svg {...base(size)} strokeWidth={2}>
    <path d="M9 6l6 6-6 6" />
  </svg>
)

export const IPlane = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M10.5 13.5 3 11l1.5-1.5 8 .5 4-4a2.1 2.1 0 0 1 3 3l-4 4 .5 8L14.5 22 12 14.5" />
    <path d="m6 17-2.5-.5L5 15l2.5.5" />
  </svg>
)
export const IRepeat = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M17 2l3 3-3 3" />
    <path d="M4 11V9a4 4 0 0 1 4-4h12" />
    <path d="M7 22l-3-3 3-3" />
    <path d="M20 13v2a4 4 0 0 1-4 4H4" />
  </svg>
)
export const IRule = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M4 6h10M4 12h7M4 18h10" />
    <path d="m15 11 2.5 2.5L22 9" />
  </svg>
)
export const IEye = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z" />
    <circle cx="12" cy="12" r="3" />
  </svg>
)
export const ISun = ({ size }: P) => (
  <svg {...base(size)}>
    <circle cx="12" cy="12" r="4" />
    <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
  </svg>
)
export const IMoon = ({ size }: P) => (
  <svg {...base(size)}>
    <path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z" />
  </svg>
)
