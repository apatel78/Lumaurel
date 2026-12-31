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

[Demo](#demo) · [Features](#features) · [Quick start](#quick-start) · [Put it online](#put-it-online) · [Connect your banks](#connect-your-banks) · [Security](#security)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/overview-dark.png">
  <img src="docs/images/overview-light.png" alt="Lumaurel's Overview page: net worth over a year, this month's spending, investments and upcoming bills">
</picture>

</div>

## Demo

![A walkthrough of Lumaurel: hiding transfers, picking categories, spending, recurring bills, investments, accounts, connecting a bank, and the light theme](docs/images/demo.gif)

Every number and account in these images is made up. The [quick start](#quick-start) lets you click around the same sample data.

## Features

| | |
| --- | --- |
| 🔄 **Daily sync** | Pulls accounts from Plaid, with SimpleFIN for banks Plaid can't reach, and imports CSVs for anything else. Syncing again never duplicates or deletes transactions. |
| 🏷️ **Spending** | Categories with rules you can edit, splits, merchant renames, trips, and monthly limits. Filter by type, category, account, date or amount. |
| 💵 **Income** | Finds paychecks and other regular deposits. |
| 📅 **Recurring** | Tracks bills, subscriptions and interest, and shows what's due next. |
| 📈 **Investments and HSA** | Value, gain and return for each holding over any time range. Deposits don't count as growth. Pick the accounts to count, set a target % for any stock, and see how much to buy or sell. |
| 💳 **Card rewards** | Which credit card to use for each category. Knows the rates of about 140 US cards and keeps them current, or takes your own. |
| 🐖 **401(k), IRA and HSA contributions** | What went into all your 401(k)s, IRAs and HSAs each tax year against the IRS limit, which updates itself. Rollovers and matches are left out, and accounts you haven't linked can be typed in. |
| 🧮 **401(k) calculator** | What percent of each paycheck reaches the yearly limit, from your income, employer match, anything they add automatically and what's in already. Compare spreading it evenly with front-loading it, and see any match you'd lose. |
| 🏦 **Loans** | What you owe over time, with rate, minimum payment and due date. |
| 💾 **Backup** | Downloads everything in one file, and restores it. |
| 📱 **Home-screen app** | Installs on iPhone, Mac and Windows, in dark or light. |

<details>
<summary><b>More screenshots</b></summary>
<br>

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

You need [Git](https://git-scm.com/downloads) and [Docker](https://docs.docker.com/get-docker/), open and running.

```bash
git clone https://github.com/apatel78/Lumaurel.git
cd Lumaurel
docker compose up
```

When it's ready, it prints a link. Open it to create your passkey, which signs you in with Touch ID, Face ID or your
device's PIN. Then pick **Explore with sample data** or **Start with my own**.

Ctrl+C stops it, and `docker compose up` starts it again at <http://localhost:3000>. Your data stays on your computer and
syncs once a day while the app is running.

| | |
| --- | --- |
| **Update** | `git pull && docker compose pull && docker compose up` |
| **Port 3000 is taken** | `APP_PORT=3001 docker compose up` |
| **Delete everything** | `docker compose down -v` erases your data for good |

## Put it online

To use it on your phone and have it sync every day, run it on AWS. One person should fit in the free tier.
You need an [AWS account](https://aws.amazon.com/free/), a free [Neon](https://neon.com) database, the
[AWS CLI](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html) and
[jq](https://jqlang.org/download/). Then:

```bash
deploy/setup.sh
```

It asks for your database's connection string and time zone, does the rest, and prints your link.
[The deploy guide](docs/deploy.md) covers updates, undoing one, a spending cap and backups.

## Connect your banks

In the app, open **Settings → Connections**. It walks you through each step.

- **Plaid: start here.** Free for up to 10 bank connections on its Trial plan (US and Canada), with up to two years of history.
- **SimpleFIN: only for a bank Plaid can't reach.** $1.50 a month or $15 a year, plus tax. It usually brings about three months.
- **Neither has your bank?** Add the account by hand and import its CSV files.

An account that comes through both is counted once. [The bank guide](docs/banks.md) has the details and fixes for common problems.

## Security

- **Passkeys only.** There are no passwords, and registration closes after your first passkey.
- **Encrypted bank access.** Plaid and SimpleFIN credentials are encrypted with AES-256-GCM. Lumaurel never sees your bank password.
- **Read-only.** It can't move money.
- **Only you.** Every page with your data needs your session, and changes sent from other sites are rejected.
- **Your assistant, if you want.** A token you create, and can revoke, lets one read and organize transactions and nothing else.
  See [the agent guide](docs/agent-api.md).

## Development

Rust (Axum, sqlx), PostgreSQL, and React with TypeScript. [The development guide](docs/development.md) covers running it
from source, the tests and how it's built.

## License

[MIT](LICENSE)
