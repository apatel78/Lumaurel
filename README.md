# Lumaurel

A private, self-hosted personal finance app. It pulls bank, card, loan and
investment accounts into one place, categorizes spending, and works out how
investments actually performed. One owner, passkey sign-in, and it runs on
AWS's free tier.

**Stack:** Rust (Axum, sqlx) · PostgreSQL · React + TypeScript (Vite) ·
WebAuthn passkeys · AWS Lambda, EventBridge Scheduler and SSM Parameter
Store · Docker · GitHub Actions

## Engineering notes

- **Syncing never duplicates or loses a transaction.** Pending charges are
  matched to their posted versions, re-syncs are idempotent, and rows a bank
  drops are archived instead of deleted.
- **Returns use Modified Dietz**, so a deposit doesn't show up as growth. Balances
  and transactions are stored as whole cents.
- **A deploy has to prove itself first.** Each new Lambda version gets test
  requests before any traffic moves to it, and rolling back restores the code
  and the settings it ran with.
- **Tested against a real database.** The Rust suite drives the full router
  against Postgres and a fake bank, including attempts to dodge rate limits
  with forged IP headers.

## Architecture

```
 Browser / iPhone ──► Function URL ──► Lambda (Rust, arm64) ──► Neon Postgres
 EventBridge Scheduler (daily, IAM) ──►   │        │
                                          │        └──► SimpleFIN, Plaid
             SSM Parameter Store ◄────────┘  (encrypted settings, read at start)
```

## What it does

- **Sync:** SimpleFIN Bridge daily via EventBridge Scheduler (Plaid for what
  SimpleFIN can't reach, CSV import for anything else), full history backfill, pending-to-posted
  matching, never duplicates, never deletes (vanished pending rows are
  archived).
- **Coverage:** one page that shows, per institution, which accounts came
  through, the last sync, and whether balances, transactions and holdings are
  present, so you can verify everything right after linking.
- **Spending:** auto-categorized with rules you edit, merchant memory,
  recategorize one or many, split transactions, rename merchants, group
  spending into trips, recurring bills, soft monthly limits per category (no
  alerts). A demo switch (⌘⇧H) hides every amount when showing it to someone.
- **Income:** detects paychecks and recurring deposits; you confirm them once.
- **Investments and HSA:** per-holding value, gain since purchase, and return
  for 1D to All or a custom range (Modified Dietz, so deposits aren't counted
  as growth).
- **Loans:** amount owed over time, payments per month, and (via Plaid
  Liabilities) rate, minimum payment and due date.
- **CSV import and export** for accounts that can't connect.

## Home screen app

Add it to your iPhone home screen from Safari (or your Mac's Dock, or as a
Chrome/Edge app on Windows) and it runs like an app: its own window and icon
(`static/splash/`, made by `script/make-icons.js`).

## Run it locally

Needs Rust, Node 22+, Docker and OpenSSL (`brew install openssl@3 pkg-config`).

```bash
docker compose up -d                                  # Postgres on localhost:5432
cp .env.example .env                                  # then fill in the keys; each line says how
(cd web && npm ci && npm run build)                   # the React app
cargo run -- demo-data                                # a year of made-up accounts
cargo run                                             # http://localhost:3000
```

Open `http://localhost:3000/setup?token=YOUR_SETUP_TOKEN` to create a passkey,
or set `DEV_AUTH_BYPASS=1` in `.env` to skip sign-in (refused in production).

## Deploy to AWS

Needs the AWS CLI v2 (signed in), Docker, jq and a Postgres database such as
Neon's free plan.

```bash
cp deploy/production.env.example deploy/production.env   # fill it in; leave APP_URL blank
deploy/deploy.sh                                         # prints the address when it's done
deploy/scheduler.sh                                      # daily sync
```

A single user stays well inside Lambda's always-free tier. Set an AWS budget
alert anyway.

## How the code is organized

Every main screen (Overview, Transactions, Trips, Recurring, Rules, Spending,
Income, Investments, HSA, Loans, Accounts, Settings, Categories) is a React
app (TypeScript + Vite) in `web/`, served at `/app/`. It reads JSON from
`/api/v1/*` and posts to the same form endpoints the server has always had,
asking for JSON back. It uses the server's sign-in, so it needs no separate
auth. Old addresses (`/spending`, `/accounts/…`) redirect into it.

A few pages are still drawn on the server from askama templates: sign-in,
setup and recovery, Connections (SimpleFIN and Plaid Link), Coverage,
Security, CSV import and export. `static/app.js` (plain JavaScript) handles
passkeys, Plaid Link and toasts on those pages.

- Develop: run `cargo run` (port 3000), then `cd web && npm install && npm run dev`
  and open http://localhost:5173/app/. Vite reloads on save and forwards
  everything else to the Rust server.
- Build: `cd web && npm run build` writes `static/app/`, which the Rust server
  serves. The Dockerfile does this for deploys.

| Folder | What's in it |
|---|---|
| `web/` | the React app: `src/App.tsx` (router), `src/pages/`, `src/components/`, `src/api.ts` (types and calls), `src/test/` (unit tests), `e2e/smoke.mjs` (browser tests) |
| `src/main.rs` | starts the server; `migrate` and `demo-data` commands |
| `src/lambda.rs` | AWS Lambda entry point: web requests and the scheduled sync |
| `src/web/` | `mod.rs` lists every route; `api_v1.rs`, `api_pages.rs` and `organize.rs` are the JSON the React app reads (and trips, renames, recurring); `transactions.rs`, `spending.rs`, `accounts.rs`, `settings.rs` take its changes; `coverage.rs`, `auth.rs` draw server pages; `core.rs` has sign-in checks, cross-site protection and security headers; `api.rs` has machine endpoints (health, sync, import) |
| `templates/` | the HTML for the server-drawn pages, compiled into the program |
| `src/auth/` | passkeys, sessions, recovery codes, one-time device enrollment links, rate limiting, HMAC-hashed tokens |
| `src/providers/` | SimpleFIN and Plaid clients, AES-GCM `secret_box`, a swappable `Http` trait |
| `src/sync/` | `runner` (one sync run), ingest of transactions and holdings, `policy` (request budget, windows, backfill) |
| `src/categorize/` | `engine` (pure rules logic), `classifier` (applies it to the database), payee cleanup |
| `src/ledger/` | search, category changes, undo snapshots, splits, notes |
| `src/spending.rs`, `src/income/`, `src/investments/` | the numbers behind each page |
| `src/imports/` | CSV parsing, column guessing, import |
| `src/recurring.rs` | finding and projecting recurring bills and paychecks |
| `src/ui.rs` | money formatting and icons for the server pages |
| `migrations/` | the schema as plain SQL, applied on startup |
| `deploy/` | `deploy.sh` (build, test and release to Lambda, with rollback), `scheduler.sh` (daily sync), `backup.sh` (encrypted dump), `smoke/` (requests sent to each new version) |

## Tests

Unit tests sit next to the code (money math, CSV parsing, payee cleanup, pay
cadence, investment returns, sync windows, session rules). `tests/app.rs` runs
end-to-end tests through the real router against Postgres: sign-in rules, a
full SimpleFIN sync from a fake bridge (`src/fake_simplefin.rs`), one-tap
categorize and undo, bulk edits, splits, rules, limits, trips, renames,
recurring bills, every JSON page, CSV import by API and by upload, CSV export,
Lambda events, and every server page rendering. Each test makes and drops its
own database:

```bash
DATABASE_URL=postgres://lumaurel:lumaurel@localhost:5432/lumaurel cargo test
```

The React app has unit tests (`cd web && npm test`) and a browser test that
clicks through every screen against a running server with demo data
(`cargo run -- demo-data && cargo run`, then `cd web && npm run e2e`). CI runs
the Rust tests and `npm test` on every push, and builds the Lambda package.

## How login is protected

- Passkeys only (WebAuthn with user verification required). No passwords, no
  username.
- Sessions: random 32-byte cookie (`__Host-` prefix, HttpOnly, Secure,
  SameSite=Strict). The database stores only an HMAC of it. 30 days maximum,
  7 days idle; with "Keep me signed in on this device", 90 days maximum and
  30 days idle. Revocable from **Settings → Security**. Recovery-code sessions
  are never kept.
- Offline copies: `static/sw.js` keeps recently opened pages on the device
  (never sign-in, security or export pages) and deletes them on sign-out or
  when the session ends. Changes are never queued offline.
- First passkey: only with the one-time `SETUP_TOKEN`; after that,
  registration is closed and passkeys can only be added while signed in.
- Adding a phone: a signed-in device shows a one-time QR link (10 minutes,
  single use) whose session can only register a passkey.
- Recovery codes: 10 single-use codes, stored as keyed hashes. A code signs
  you in once, and that session can only register a new passkey.
- Rate limiting: 5 failed sign-in, recovery or setup attempts from one IP in
  15 minutes blocks it for an hour. The IP comes from AWS, not from a header a
  visitor can write.
- Every page except sign-in requires your session. Every change is a POST,
  and the server rejects any POST whose `Origin` isn't the app itself (on top
  of the SameSite=Strict cookie). The scheduled sync is an IAM-authorized
  call that the public address can't make.
- Headers: strict Content-Security-Policy (scripts only from this site and
  Plaid), `X-Frame-Options: DENY`, HSTS, `noindex`.
- Bank access is encrypted with AES-256-GCM before it's stored.

The repo contains no secrets or data. Secrets live in `.env` (local) and
`deploy/production.env` (production, stored as an encrypted Parameter Store
entry by `deploy/deploy.sh`), both kept out of git and out of the build.
