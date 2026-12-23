# Connect your banks

Everything here is in the app under **Settings → Connections**. Start with Plaid. Add SimpleFIN only for a bank Plaid can't connect.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/connections-dark.png">
  <img src="images/connections-light.png" alt="The Connections page: Plaid first, and SimpleFIN only if Plaid can't connect your bank">
</picture>

| | Plaid (use this first) | SimpleFIN (only if needed) |
| --- | --- | --- |
| **Cost** | Free on the [Trial plan](https://plaid.com/docs/account/billing/), for new US and Canada accounts | $1.50 a month or $15 a year, plus tax |
| **Limit** | 10 bank connections, ever. Removing one doesn't give it back | 25 banks |
| **History** | Usually up to 2 years | About 3 months at most banks |

Prices and limits were checked in December 2026.

## Plaid

1. [Create a Plaid account](https://dashboard.plaid.com/signup), verify your email, and apply for the
   [Trial plan](https://dashboard.plaid.com/trial-plan).
2. In Plaid, open **Developers → API → Allowed redirect URIs** and add the address the Connections page shows you. Many large
   banks need it. The page only shows one when the app is online, because Plaid doesn't accept `localhost` for real banks.
3. In Plaid, open **Developers → Keys**. Copy the client ID and the **Production** secret into the Connections page and press
   **Save keys**. They're stored encrypted.
4. Press **Connect with Plaid** and pick your bank.

You can set the keys in `deploy/production.env` (or `.env`) instead. Keys set there win over ones pasted in the app.

## SimpleFIN

1. Create an account at [SimpleFIN Bridge](https://beta-bridge.simplefin.org) and connect the bank there.
2. Open **My Account → Apps → New Connection** and create a setup token, a long code that works once.
3. Paste the token on the Connections page.

To add another bank later, add it on SimpleFIN's website and press **Sync now**. You don't need a new token.

## Banks neither one has

Add the account by hand on the Accounts page, then import its CSV files under **Settings → Import Data**.

## If something doesn't work

| | |
| --- | --- |
| **A bank won't open its sign-in page** | Check the redirect address in step 2. Some large banks also need Plaid's approval first: see [OAuth institutions](https://dashboard.plaid.com/activity/status/oauth-institutions) |
| **Plaid says the keys are wrong** | Copy the Production secret, not the Sandbox one |
| **The setup token isn't accepted** | It was already used, or cut off when copying. Create a new one |
| **A bank needs you to sign in again** | Press **Sign in again** on its row |
| **There's less history than you expected** | Connections shows the oldest transaction received. The bank decides how much it shares; older ones can come from a CSV |
| **An account is there twice** | On the Accounts page, press **Combine two accounts** |
