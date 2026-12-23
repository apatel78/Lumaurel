<div align="center">

<img src="static/icon.svg" alt="Lumaurel logo" width="96">

# Lumaurel

**All your money in one private place that you host yourself.**

Bank, card, loan and investment accounts, spending and real investment returns,
for one person, on AWS's free tier.

[![CI](https://github.com/apatel78/Lumaurel/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/apatel78/Lumaurel/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-2024-b7410e?logo=rust&logoColor=white)
![React](https://img.shields.io/badge/React-19-087ea4?logo=react&logoColor=white)
![PostgreSQL](https://img.shields.io/badge/PostgreSQL-17-4169e1?logo=postgresql&logoColor=white)

[Demo](#demo) · [Features](#features) · [Quick start](#quick-start) · [Deploy](#deploy-to-aws) · [Banks](#connect-your-banks) · [Security](#security) · [Architecture](#architecture)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview-light.png" alt="Lumaurel's Overview page: net worth over a year, this month's spending, investments and upcoming bills">
</picture>

</div>

## Demo

![A walkthrough of Lumaurel: hiding transfers, picking categories, spending, recurring bills, investments, accounts, connecting a bank, and the light theme](docs/images/demo.gif)

Every number and account in these images is made up. To click around yourself, follow the
[quick start](#quick-start): it loads a year of sample accounts. The app also has a **Demo mode**
switch that swaps your real data for sample data, so you can show it to someone.

## Features

| | |
| --- | --- |
| 🔄 **Daily sync** | Pulls accounts from Plaid, with SimpleFIN for banks Plaid can't reach, and imports CSVs for anything else. Syncing again never duplicates or deletes transactions. |
| 🏷️ **Spending** | Categories with rules you can edit, splits, merchant renames, trips, and monthly limits. Filter by type, category, account, date or amount. |
| 💵 **Income** | Finds paychecks and other regular deposits. |
| 📅 **Recurring** | Tracks bills, subscriptions and interest, and shows what's due next. |
| 📈 **Investments and HSA** | Value, gain and return for each holding over any time range. Deposits don't count as growth. |
| 🏦 **Loans** | What you owe over time, with rate, minimum payment and due date. |
| 💾 **Backup** | Downloads everything in one file, and restores it. |
| 📱 **Home-screen app** | Installs on iPhone, Mac and Windows, in dark or light. |

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/transactions-dark.png">
        <img src="docs/images/transactions-light.png" alt="Transactions with filters and categories">
      </picture>
      <p align="center"><b>Transactions</b></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/spending-dark.png">
        <img src="docs/images/spending-light.png" alt="Spending by month and by category">
      </picture>
      <p align="center"><b>Spending</b></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/investments-dark.png">
        <img src="docs/images/investments-light.png" alt="Investment value over a year, with holdings">
      </picture>
      <p align="center"><b>Investments</b></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/recurring-dark.png">
        <img src="docs/images/recurring-light.png" alt="Recurring bills and income">
      </picture>
      <p align="center"><b>Recurring</b></p>
    </td>
  </tr>
</table>

<details>
<summary><b>On a phone</b></summary>
<br>
<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/phone-overview-dark.png">
    <img src="docs/images/phone-overview-light.png" alt="Overview on a phone" width="30%">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/phone-spending-dark.png">
    <img src="docs/images/phone-spending-light.png" alt="Spending on a phone" width="30%">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/phone-investments-dark.png">
    <img src="docs/images/phone-investments-light.png" alt="Investments on a phone" width="30%">
  </picture>
</p>
</details>

## Quick start

Try it on your own computer first, with sample data. No bank, Plaid or AWS account needed.

**You need** [Git](https://git-scm.com/downloads), [Rust](https://rustup.rs), [Node 22+](https://nodejs.org)
(`node -v` shows yours), [Docker](https://docs.docker.com/get-docker/) (open and running), and OpenSSL:

| | |
| --- | --- |
| **Mac** | `brew install openssl@3 pkg-config` (needs [Homebrew](https://brew.sh)) |
| **Ubuntu or Debian** | `sudo apt install build-essential libssl-dev pkg-config` |
| **Windows** | Use [WSL](https://learn.microsoft.com/windows/wsl/install) and follow the Ubuntu steps |

**1. Get the code and create your settings.** Paste these into a terminal. The last
command makes a file called `.env` with new random keys (its name starts with a dot, so Finder hides it).

```bash
git clone https://github.com/apatel78/Lumaurel.git
cd Lumaurel
sed -e "s|^SECRET_KEY_BASE=.*|SECRET_KEY_BASE=$(openssl rand -hex 64)|" \
    -e "s|^ENCRYPTION_KEY=.*|ENCRYPTION_KEY=$(openssl rand -base64 32)|" \
    -e "s|^SETUP_TOKEN=.*|SETUP_TOKEN=$(openssl rand -hex 16)|" \
    .env.example > .env
```

**2. Start it with sample data.** The first build takes a few minutes. Loading the
sample data prints a lot of text, some of it about syncing. It's all made up; it worked if you see `Accounts: 10` near the end.

```bash
docker compose up -d --wait          # Postgres on localhost:5432
(cd web && npm ci && npm run build)
cargo run -- demo-data               # a year of made-up accounts
cargo run                            # leave this running
```

**3. Create your passkey.** A passkey signs you in with Touch ID, Face ID or your device's PIN instead of a
password. Leave the app running, open a second terminal window, `cd` to the same `Lumaurel` folder, then
print your setup link and open it in your browser:

```bash
echo "http://localhost:3000/setup?token=$(grep '^SETUP_TOKEN=' .env | cut -d= -f2)"
```

Save the recovery codes it shows you: they're shown only once, and get you back in if you lose your passkey.

**Next time,** open Docker, run `docker compose up -d --wait` and `cargo run` in the `Lumaurel` folder, then go to
<http://localhost:3000> and sign in with your passkey. Ctrl+C in the terminal stops the app.

> [!TIP]
> **Port 5432 already in use?** Run `DB_PORT=5433 docker compose up -d --wait` instead, each time, and change `5432` to
> `5433` on the `DATABASE_URL` line of `.env` (`open -e .env` on a Mac, `nano .env` elsewhere).

### Start with your own data

The app says so on every page while it holds the sample data. To start empty, stop the app with Ctrl+C, then
`docker compose down -v` deletes the local database, sample data and passkey included. Then repeat step 2
without the `demo-data` line, and step 3.

## Deploy to AWS

This puts the app online with a daily sync. Do the [quick start](#quick-start) first: the deploy runs
the tests on your computer, which need the local Postgres running.

**1. Create a database.** Sign up at [Neon](https://neon.com) (the free plan is enough) and create a
project. Press **Connect**, turn **Connection pooling** off, and copy the connection string: it's your
database's address and password in one line. Near its end is a `?`. Replace that and everything after it with `?sslmode=verify-full`,
so the connection is always encrypted and checked.

**2. Sign in to AWS.** Create an [AWS account](https://aws.amazon.com/free/), install the
[AWS CLI v2](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html) and
[jq](https://jqlang.org/download/), then:

```bash
aws login
aws configure set region us-east-1   # or the region closest to your database
```

**3. Create your production settings,** with their own random keys:

```bash
sed -e "s|^SECRET_KEY_BASE=.*|SECRET_KEY_BASE=$(openssl rand -hex 64)|" \
    -e "s|^ENCRYPTION_KEY=.*|ENCRYPTION_KEY=$(openssl rand -base64 32)|" \
    -e "s|^SETUP_TOKEN=.*|SETUP_TOKEN=$(openssl rand -hex 16)|" \
    deploy/production.env.example > deploy/production.env
```

Open `deploy/production.env`, replace the example after `DATABASE_URL=` with your Neon
connection string, and set `APP_TIMEZONE` (like `America/Chicago`). Leave `APP_URL` blank: the first deploy fills it in.

**4. Deploy.**

```bash
deploy/deploy.sh                     # prints your app's URL
deploy/scheduler.sh                  # turns on the daily sync
```

**5. Create your passkey.** Print your setup link, open it, and save the recovery codes. Then
[connect your banks](#connect-your-banks).

```bash
echo "$(deploy/deploy.sh --print-url)/setup?token=$(grep '^SETUP_TOKEN=' deploy/production.env | cut -d= -f2)"
```

> [!IMPORTANT]
> Keep a copy of `deploy/production.env` in your password manager. If you lose `ENCRYPTION_KEY`, you
> have to link your banks again. `.env` and `deploy/production.env` are gitignored; never commit them.

| Later on | |
| --- | --- |
| **Change a setting** | Edit `deploy/production.env`, then `deploy/deploy.sh --env-only` |
| **Update the app** | `git pull`, then `deploy/deploy.sh` |
| **Undo an update** | `deploy/deploy.sh --rollback VERSION` (each deploy prints the exact command) |
| **Cap your AWS bill** | `deploy/killswitch.sh` turns the app off if the month's bill passes $1, or a limit you choose |

One user should stay inside Lambda's free tier. The bill cap is optional, but a good idea in case something goes wrong.

## Connect your banks

**Start with Plaid.** It's free for personal use, brings the most history, and gives better details
for investments. **Add SimpleFIN only if you need it**, for a bank Plaid can't connect: it's a paid
service.

| | Plaid (use this first) | SimpleFIN (only if needed) |
| --- | --- | --- |
| **Cost** | Free on the [Trial plan](https://plaid.com/docs/account/billing/), for new US and Canada accounts | $1.50 a month or $15 a year, plus tax |
| **Limit** | 10 bank connections, ever. Removing one doesn't give it back | 25 banks |
| **History** | Good: usually up to 2 years | Poor for backfilling: about 3 months at most banks |

Prices and limits were checked in December 2026.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/connections-dark.png">
  <img src="docs/images/connections-light.png" alt="The Connections page: Plaid first, and SimpleFIN only if Plaid can't connect your bank">
</picture>

### Plaid

1. [Create a Plaid account](https://dashboard.plaid.com/signup), verify your email, and apply for the
   [Trial plan](https://dashboard.plaid.com/trial-plan).
2. Once it's approved, open **Developers → Keys** in the Plaid dashboard and copy your client ID and **Production** secret.
3. Under **Developers → API → Allowed redirect URIs**, add `<your URL>/plaid-oauth`, using the URL
   your deploy printed. Banks that sign you in on their own site need this.
4. Add all four settings to `deploy/production.env`:

   ```ini
   PLAID_CLIENT_ID=your client ID
   PLAID_SECRET=your Production secret
   PLAID_ENV=production
   PLAID_REDIRECT_URI=<your URL>/plaid-oauth
   ```

5. Run `deploy/deploy.sh --env-only`. In the app, open **Accounts → Connections** and press
   **Connect with Plaid**.

Some large banks need Plaid's approval first. If yours won't connect, check its status on Plaid's
[OAuth institutions page](https://dashboard.plaid.com/activity/status/oauth-institutions).

### SimpleFIN, if Plaid can't reach a bank

1. Create an account at [SimpleFIN Bridge](https://beta-bridge.simplefin.org) and connect the bank there.
2. Open **My Account → Apps → New Connection** and create a setup token, a long code
   that works once.
3. In Lumaurel, open **Accounts → Connections** and paste the token. There are no settings to change.

You can use both. An account that comes through both is counted once.

If neither has your bank, add the account by hand and import its CSV files. Connections shows the
oldest transaction each link actually delivered, so you can see how much history you got.

## Security

- **Passkeys only.** There are no passwords. Registration closes after your first passkey, and
  repeated failed sign-ins are rate-limited.
- **Encrypted bank access.** SimpleFIN and Plaid credentials are encrypted with AES-256-GCM before
  they're stored. Session tokens are stored only as HMACs.
- **Secrets stay out of the code.** Production settings are an encrypted Parameter Store entry,
  never in the repo or the build.
- **Only you can use it.** Every page with your data requires your session, and changes made from
  other sites are rejected. The daily sync is an IAM-authorized call that the public URL can't make.

## Architecture

```mermaid
flowchart LR
    B[Browser or phone] --> U[Function URL]
    U --> L[Lambda<br/>Rust, arm64]
    E[EventBridge Scheduler<br/>daily] --> L
    L --> P[(Postgres<br/>Neon)]
    L --> S[SimpleFIN and Plaid]
    M[SSM Parameter Store<br/>encrypted settings] --> L
```

**Built with** Rust (Axum, sqlx), PostgreSQL, React and TypeScript (Vite), and WebAuthn passkeys.

| Folder | What's in it |
| --- | --- |
| `src/` | The Rust server, organized by feature. The same binary runs locally and on Lambda. |
| `web/` | The React app, served at `/app/`. It reads JSON from `/api/v1/*`. |
| `templates/` | The few pages the server renders itself: sign-in, setup, connections and CSV import. |
| `migrations/` | The database schema as plain SQL, applied when the app starts. |
| `deploy/` | Scripts for releases (with rollback), the daily sync and encrypted backups. |

## Tests

With the local Postgres running and `.env` filled in:

```bash
cargo test
(cd web && npm test)
```

Each integration test creates its own temporary database, so your local data isn't touched.

## License

[MIT](LICENSE)
