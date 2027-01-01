# Let an assistant use your transactions

An agent token lets a personal assistant, or any script, read your transactions and organize them for you. It works on the
routes listed here and nothing else: not your accounts page, bank connections, sign-in settings, imports, exports or backups.

- [Create or revoke a token](#create-or-revoke-a-token)
- [Making requests](#making-requests)
- [New transactions](#new-transactions)
- [Other reads](#other-reads)
- [Edit transactions](#edit-transactions)
- [Categories and rules](#categories-and-rules)
- [Trips](#trips)
- [Review](#review)

## Create or revoke a token

1. Open **Settings → Security** and find **Agent tokens**.
2. Name the token and press **Create token**.
3. Copy it. It's shown once, and only a keyed hash is stored.

You can have five at a time. A token works until you press **Revoke**, which takes effect on the next request. The list shows
when each was last used. Treat a token like a password: whoever has it can read all your transactions.

## Making requests

The examples use a made-up address and token:

```bash
APP=https://your-app.example
AUTH="Authorization: Bearer lum_your-token-here"
```

- Changes are `POST` requests with form fields (`-d` or `--data-urlencode` in `curl`). A list repeats its field: `ids=…&ids=…`.
- Every answer is JSON. An error is `{"error": "what went wrong"}`.
- Amounts in answers are whole cents, negative for money out. Amounts you send are dollars, like `12.50`.
- Many changes answer with an `undo_id`. Keep it to undo that change.

| Status | Meaning |
| --- | --- |
| 401 | The token is missing, wrong or revoked |
| 403 | A token can't use this route |
| 404 | That transaction, rule or trip doesn't exist |
| 400, 415 or 422 | Something in the request is wrong. The message says what |
| 429 | Five wrong tokens from your address within 15 minutes. Wait an hour |

## New transactions

`GET /api/v1/agent/new`: what the app pulled in since a time, oldest first, 100 at a time.

| Parameter | |
| --- | --- |
| `since` | Required. A time like `2026-12-31T00:00:00Z` |
| `cursor` | The `next_cursor` of the page before |

```bash
curl -H "$AUTH" "$APP/api/v1/agent/new?since=2026-12-31T00:00:00Z"
```

```json
{
  "as_of": "2026-12-31T14:00:00.123456Z",
  "rows": [],
  "next_cursor": null,
  "last_sync_success": "2026-12-31T11:00:02.5Z",
  "needs_attention": [],
  "connections": [{ "name": "SimpleFIN", "service": "SimpleFIN", "last_success": "2026-12-31T11:00:02.5Z" }]
}
```

- "New" goes by when the app first saw a transaction (`first_seen_at`), not its date, because banks often post things days late.
- A pending charge counts as new once. When it posts it gets another `id`, but it isn't listed again.
- While `next_cursor` isn't null, ask again with the same `since` and that `cursor`.
- Next time, use the first page's `as_of` **minus a day** as `since`, and skip the ids you've already seen. A sync's transactions
  carry the time it started, and appear a little later.
- `last_sync_success` is when the last sync that brought anything started, even if one service failed in it. For how current each
  service is, use `last_success` in `connections`: one entry for SimpleFIN and one for each Plaid bank.
- `needs_attention` names the banks you have to sign in to again. Nothing new comes from them until you do.

## Other reads

| Route | Parameters |
| --- | --- |
| `GET /api/v1/transactions` | All optional: `q` (search), `from`, `to` (dates), `min`, `max` (dollars), `category` (ids with commas, `none` or `review`), `kind`, `hide` (kinds with commas), `status` (`pending` or `posted`), `account`, `id`, `page` |
| `GET /api/v1/transactions/{id}/splits` | |
| `GET /api/v1/categories` | |
| `GET /api/v1/rules` | |
| `GET /api/v1/trips` | |
| `GET /api/v1/trips/{id}` | |
| `GET /api/v1/review` | The same filters as transactions, and `ignored=1` for the ones you ignored |

Kinds are `expense`, `income`, `transfer`, `refund`, `investment`, `fee` and `interest`.

```bash
curl -H "$AUTH" "$APP/api/v1/transactions?q=coffee&from=2026-12-01"
curl -H "$AUTH" "$APP/api/v1/transactions/TRANSACTION_ID/splits"
curl -H "$AUTH" "$APP/api/v1/categories"
curl -H "$AUTH" "$APP/api/v1/rules"
curl -H "$AUTH" "$APP/api/v1/trips"
curl -H "$AUTH" "$APP/api/v1/trips/12"
curl -H "$AUTH" "$APP/api/v1/review"
```

## Edit transactions

| Route | Fields |
| --- | --- |
| `POST /transactions/{id}/category` | `category_id` (or `none`). `always=1` also files the merchant's other ones there, with a rule |
| `POST /transactions/{id}/also` | `ids`: every other category it's in. None takes them all off |
| `POST /transactions/{id}/splits` | `lines[0][category_id]`, `lines[0][amount]`, `lines[0][note]` (optional), then `lines[1]…`. Amounts are positive and add up to the transaction |
| `POST /transactions/{id}/splits/remove` | |
| `POST /transactions/{id}/note` | `note`. Empty removes it |
| `POST /transactions/bulk_category` | `ids` (up to 2,000), `category_id` (or `clear`), `also` (optional category ids with commas), `always=1` (new ones too) |
| `POST /transactions/bulk_undo` | `undo_id`. **Always send it**: without one, the latest change is undone, even one you made yourself |
| `POST /api/v1/transactions/{id}/rename` | `name` (empty goes back to the bank's), `scope`: `one` or `merchant` |

```bash
curl -H "$AUTH" "$APP/transactions/TRANSACTION_ID/category" -d category_id=3
curl -H "$AUTH" "$APP/transactions/TRANSACTION_ID/also" -d ids=4 -d ids=9
curl -H "$AUTH" "$APP/transactions/TRANSACTION_ID/splits" \
  -d 'lines[0][category_id]=3' -d 'lines[0][amount]=12.50' -d 'lines[1][category_id]=4' -d 'lines[1][amount]=7.50'
curl -H "$AUTH" -X POST "$APP/transactions/TRANSACTION_ID/splits/remove" -d ''
curl -H "$AUTH" "$APP/transactions/TRANSACTION_ID/note" --data-urlencode "note=Birthday dinner"
curl -H "$AUTH" "$APP/transactions/bulk_category" -d ids=TRANSACTION_ID -d ids=ANOTHER_ID -d category_id=3
curl -H "$AUTH" "$APP/transactions/bulk_undo" -d undo_id=UNDO_ID
curl -H "$AUTH" "$APP/api/v1/transactions/TRANSACTION_ID/rename" --data-urlencode "name=Corner Cafe" -d scope=merchant
```

## Categories and rules

A token can add a category, but not change, archive or delete one.

| Route | Fields |
| --- | --- |
| `POST /settings/categories` | `name`, `kind` (`expense` or `income`), `color` (like `#336699`), `icon` (optional emoji), `parents`, `children` (optional category ids with commas) |
| `POST /settings/rules` | See below |
| `POST /settings/rules/{id}` | The same fields. Send all of them: it replaces the rule |
| `POST /settings/rules/{id}/delete` | `preview=1` only says what would happen |
| `POST /api/v1/rules/{id}/toggle` | Turns it off, or on again |

| Rule field | |
| --- | --- |
| `field` | `payee`, `description` or `memo` |
| `match` | `contains`, `equals`, `starts_with` or `regex` |
| `pattern` | The text to match |
| `set_category_id` | Where it files them |
| `enabled` | `1` for on. Left out, the rule is off |
| `also` | Optional: other category ids, with commas |
| `account_id`, `amount_min`, `amount_max` | Optional: only this account, or these amounts |
| `priority` | Optional: 0 to 10000, lowest first. 100 if left out |
| `preview` | `1` changes nothing and says how many transactions would move |

```bash
curl -H "$AUTH" "$APP/settings/categories" -d name=Hobbies -d kind=expense --data-urlencode "color=#336699"
curl -H "$AUTH" "$APP/settings/rules" -d field=payee -d match=contains -d pattern=CAFE -d set_category_id=3 -d enabled=1 -d preview=1
curl -H "$AUTH" "$APP/settings/rules/7" -d field=payee -d match=contains -d pattern=CAFE -d set_category_id=4 -d enabled=1
curl -H "$AUTH" "$APP/settings/rules/7/delete" -d preview=1
curl -H "$AUTH" -X POST "$APP/api/v1/rules/7/toggle" -d ''
```

## Trips

A token can't delete a trip.

| Route | Fields |
| --- | --- |
| `POST /api/v1/trips` | `name`, and optionally `start_date`, `end_date`, `note`, `budget`, `currency`, `fx_rate` (how much of it a dollar buys), `ids` (transactions to add) |
| `POST /api/v1/trips/{id}` | The same without `ids`. What you leave out stays |
| `POST /api/v1/trips/{id}/add` | `ids`. Moves them from any other trip |
| `POST /api/v1/trips/remove` | `ids`. Takes them out of whatever trip they're in |

```bash
curl -H "$AUTH" "$APP/api/v1/trips" --data-urlencode "name=Beach week" -d start_date=2026-07-04 -d end_date=2026-07-11
curl -H "$AUTH" "$APP/api/v1/trips/12" -d budget=1500
curl -H "$AUTH" "$APP/api/v1/trips/12/add" -d ids=TRANSACTION_ID
curl -H "$AUTH" "$APP/api/v1/trips/remove" -d ids=TRANSACTION_ID
```

## Review

Transactions without a category, by merchant. Ignoring one leaves it without a category and stops asking.
`payee` is a group's `payee` from `GET /api/v1/review`.

| Route | Fields |
| --- | --- |
| `POST /api/v1/review/ignore` | `ids`. `always=1` ignores the merchants' new ones too |
| `POST /api/v1/review/undo` | `undo_id` from ignoring. Always send it, as above |
| `POST /api/v1/review/new_ones` | `payee`, `on`: `1` ignores its new ones, `0` stops |
| `POST /api/v1/review/restore` | `payee`. Puts everything ignored from it back |

```bash
curl -H "$AUTH" "$APP/api/v1/review/ignore" -d ids=TRANSACTION_ID
curl -H "$AUTH" "$APP/api/v1/review/undo" -d undo_id=UNDO_ID
curl -H "$AUTH" "$APP/api/v1/review/new_ones" --data-urlencode "payee=CORNER CAFE" -d on=1
curl -H "$AUTH" "$APP/api/v1/review/restore" --data-urlencode "payee=CORNER CAFE"
```
