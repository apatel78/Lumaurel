# Lumaurel

A private, self-hosted personal finance app for one person. It pulls your bank,
card, loan and investment accounts into one place, categorizes spending, and
shows how your investments actually performed. You sign in with a passkey, and
it runs on AWS's free tier.

**Stack:** Rust (Axum, sqlx) · PostgreSQL · React + TypeScript (Vite) ·
WebAuthn passkeys · AWS Lambda, EventBridge Scheduler, SSM Parameter Store

## What it does

- **Sync:** pulls accounts daily from SimpleFIN Bridge, uses Plaid for
  institutions SimpleFIN can't reach, and imports CSVs for anything else.
  Re-syncs never duplicate or delete transactions.
- **Spending:** categorizes transactions with rules you can edit. Also handles
  splits, merchant renames, trips, recurring bills and monthly limits per
  category.
- **Income:** detects paychecks and recurring deposits.
- **Investments and HSA:** shows value, gain and return for each holding over
  any time range. Returns use Modified Dietz, so deposits don't count as growth.
- **Loans:** tracks how much you owe over time, plus rate, minimum payment and
  due date.
- **Connections:** lists your banks, whether each is up to date, and what it
  needs from you.
- **Backup:** downloads everything in one file, and restores it.
- Works as a home-screen app on iPhone, Mac and Windows.

## Set up your own copy

Fork the repo, then install Rust, Node 22+, Docker and OpenSSL
(`brew install openssl@3 pkg-config`).

**Run it locally.** First create your `.env` file from the example and fill it
in. Each setting has a one-line comment saying what to put. At minimum, set
`SECRET_KEY_BASE`, `ENCRYPTION_KEY` and `SETUP_TOKEN` by running the `openssl`
command shown next to each one and pasting its output after the `=`.

```bash
cp .env.example .env                       # then open .env and fill it in
docker compose up -d                       # Postgres on localhost:5432
(cd web && npm ci && npm run build)
cargo run -- demo-data                     # optional: a year of fake accounts
cargo run                                  # http://localhost:3000
```

Open `http://localhost:3000/setup?token=YOUR_SETUP_TOKEN` to create your
passkey.

**Deploy to AWS.** This needs the AWS CLI v2 (signed in), jq, and a Postgres
database such as Neon's free plan. Production uses its own settings file:
create `deploy/production.env` from its example and fill it in the same way.
It needs your database's connection string and new random values (don't reuse
your local ones). Leave `APP_URL` blank, since the first deploy fills it in.
Both `.env` and `deploy/production.env` are gitignored; never commit them.

```bash
cp deploy/production.env.example deploy/production.env   # then open it and fill it in
deploy/deploy.sh                                         # prints your app's URL
deploy/scheduler.sh                                      # turns on the daily sync
```

Then open `<your URL>/setup?token=YOUR_SETUP_TOKEN`, create a passkey, and link
your accounts under Connections. To link accounts you need a SimpleFIN Bridge
account, plus a Plaid account if any of your institutions need it. One user
stays well inside Lambda's free tier, but set an AWS budget alert anyway.

**History: SimpleFIN is poor for backfilling, Plaid is good.** SimpleFIN only passes
along what each bank gives it, which for most banks is about the last 3 months, so
asking it for a year (or more) brings back little. Plaid usually returns up to two
years. If you want a year or more of transactions, link those institutions through
Plaid; SimpleFIN is fine for the daily sync afterwards. Connections shows the oldest
transaction each link actually delivered, so you can see what you really got.

**Tests:**

```bash
DATABASE_URL=postgres://lumaurel:lumaurel@localhost:5432/lumaurel cargo test
cd web && npm test
```

## Why your data is secure

- **Sign-in:** passkeys only, with no passwords. Registration closes after your
  first passkey, and repeated failed sign-ins are rate-limited.
- **Bank access:** SimpleFIN and Plaid credentials are encrypted with
  AES-256-GCM before they're stored. Session tokens are stored only as HMACs.
- **Secrets:** production settings are stored as an encrypted Parameter Store
  entry, never in the repo or the build.
- **Only you can use it:** every page requires your session, and changes made
  from other sites are rejected. The scheduled sync is an IAM-authorized call
  that the public URL can't make.

## Architecture

```
 Browser / iPhone ──► Function URL ──► Lambda (Rust, arm64) ──► Postgres (Neon)
 EventBridge Scheduler (daily) ─────►   │         │
                                        │         └──► SimpleFIN, Plaid
           SSM Parameter Store ◄────────┘  (encrypted settings, read at startup)
```

- `src/` is the Rust server, organized by feature: `sync/`, `categorize/`,
  `ledger/`, `investments/`, `auth/`, `providers/`, and `web/` for the routes.
  The same binary runs locally (`main.rs`) and on Lambda (`lambda.rs`).
- `web/` is the React app, served at `/app/`. It reads JSON from `/api/v1/*`.
- `templates/` has the few pages the server renders itself: sign-in, setup,
  connections and CSV import.
- `migrations/` is the schema as plain SQL. It's applied when the app starts.
- `deploy/` has scripts that build, test and release to Lambda (with
  rollback), set up the daily sync, and take encrypted backups.
