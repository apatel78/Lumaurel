//! The same real account through two sources (SimpleFIN and Plaid): the copy that counts shows the
//! most either source knows, nothing is counted twice, and unlinking leaves nothing behind.
//! Each test gets its own fresh database (sqlx::test) on the local Docker Postgres.

use chrono::{Duration, NaiveDate, Utc};
use lumaurel::investments::report;
use lumaurel::providers::Holding;
use lumaurel::sync::{dedupe, holdings_ingest};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

fn day(n: i64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 21).unwrap() + Duration::days(n)
}

async fn connection(db: &PgPool, provider: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ($1, $1, 'x') RETURNING id")
        .bind(provider)
        .fetch_one(db)
        .await
        .unwrap()
}

/// A synced account, seen by its source just now.
async fn account(db: &PgPool, conn: Uuid, name: &str, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (connection_id, source_account_id, institution, source_name, account_type, last_seen_at)
         VALUES ($1, $2, 'Fidelity', $3, $4, now()) RETURNING id",
    )
    .bind(conn)
    .bind(Uuid::new_v4().to_string())
    .bind(name)
    .bind(kind)
    .fetch_one(db)
    .await
    .unwrap()
}

/// Fidelity through SimpleFIN (counted) and through Plaid (hidden as its duplicate).
async fn linked_pair(db: &PgPool, kind: &str) -> (Uuid, Uuid) {
    let (sf, pl) = (connection(db, "simplefin").await, connection(db, "plaid").await);
    let kept = account(db, sf, "Fidelity Individual", kind).await;
    let dup = account(db, pl, "Individual", kind).await;
    sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true WHERE id = $1").bind(dup).bind(kept).execute(db).await.unwrap();
    (kept, dup)
}

async fn txn(db: &PgPool, account: Uuid, source: &str, date: NaiveDate, amount: i64, desc: &str, pending: bool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, pending, kind, source)
         VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $4 > 0 THEN 'income' ELSE 'expense' END, $7) RETURNING id",
    )
    .bind(account)
    .bind(Uuid::new_v4().to_string())
    .bind(date)
    .bind(amount)
    .bind(desc)
    .bind(pending)
    .bind(source)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn balance(db: &PgPool, account: Uuid, source: &str, date: NaiveDate, cents: i64) {
    // The way a sync writes it (runner.rs): the same day is overwritten, source and all.
    sqlx::query(
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, $3, $4)
         ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents, source = excluded.source, recorded_at = now()",
    )
    .bind(account)
    .bind(date)
    .bind(cents)
    .bind(source)
    .execute(db)
    .await
    .unwrap();
}

async fn merge(db: &PgPool) {
    let mut conn = db.acquire().await.unwrap();
    dedupe::merge(&mut conn).await.unwrap();
}

/// Every transaction in the accounts that count (not hidden): what spending and income add up.
async fn counted(db: &PgPool) -> Vec<(NaiveDate, i64, String)> {
    sqlx::query_as(
        "SELECT t.posted_date, t.amount_cents, t.description_raw FROM transactions t JOIN accounts a ON a.id = t.account_id
         WHERE NOT a.hidden ORDER BY t.posted_date, t.amount_cents",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

async fn latest_balance(db: &PgPool, account: Uuid) -> i64 {
    sqlx::query_scalar("SELECT balance_cents FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date DESC LIMIT 1")
        .bind(account)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn pooled_rows(db: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM transactions WHERE merged_from IS NOT NULL) + (SELECT count(*) FROM balance_snapshots WHERE merged_from IS NOT NULL)
              + (SELECT count(*) FROM holding_snapshots WHERE cost_basis_from IS NOT NULL)",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn a_charge_both_sources_date_differently_counts_once(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "checking").await;
    // The same three charges: Plaid a day earlier, one still pending at Plaid, and a deposit worded differently.
    txn(&db, kept, "simplefin", day(-10), -4_250, "SQ *BLUE BOTTLE", false).await;
    txn(&db, kept, "simplefin", day(-6), -1_999, "NETFLIX.COM", false).await;
    txn(&db, kept, "simplefin", day(-3), 250_000, "ACME PAYROLL", false).await;
    txn(&db, dup, "plaid", day(-11), -4_250, "Blue Bottle Coffee", false).await;
    txn(&db, dup, "plaid", day(-9), -1_999, "Netflix", true).await;
    txn(&db, dup, "plaid", day(-3), 250_000, "Acme Corp Direct Dep", false).await;
    // History only Plaid has (SimpleFIN gives about 90 days).
    txn(&db, dup, "plaid", day(-200), -12_000, "Old rent share", false).await;
    merge(&db).await;
    merge(&db).await; // safe to repeat
    let rows = counted(&db).await;
    assert_eq!(rows.len(), 4, "three shared charges once each, plus Plaid's older one: {rows:?}");
    assert_eq!(rows.iter().map(|r| r.1).sum::<i64>(), -4_250 - 1_999 + 250_000 - 12_000);
    assert!(rows.iter().any(|r| r.2 == "Old rent share" && r.0 == day(-200)));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_copy_gives_way_to_the_counted_source_and_keeps_what_you_set(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "checking").await;
    txn(&db, dup, "plaid", day(-2), -3_300, "Trader Joe's", false).await;
    merge(&db).await;
    let copy: Uuid = sqlx::query_scalar("SELECT id FROM transactions WHERE account_id = $1 AND merged_from = $2").bind(kept).bind(dup).fetch_one(&db).await.unwrap();
    let groceries: i64 = sqlx::query_scalar("SELECT id FROM categories ORDER BY id LIMIT 1").fetch_one(&db).await.unwrap();
    sqlx::query("UPDATE transactions SET note = 'party snacks', category_id = $2, category_locked = true, display_name = 'TJ', also_category_ids = ARRAY[$3] WHERE id = $1")
        .bind(copy)
        .bind(groceries)
        .bind(groceries + 1)
        .execute(&db)
        .await
        .unwrap();
    // SimpleFIN delivers the same charge a day later, worded its own way.
    let own = txn(&db, kept, "simplefin", day(-1), -3_300, "TRADER JOE S #552", false).await;
    merge(&db).await;
    let rows = counted(&db).await;
    assert_eq!(rows.len(), 1, "counted once: {rows:?}");
    let (note, cat, locked, name): (Option<String>, Option<i64>, bool, Option<String>) =
        sqlx::query_as("SELECT note, category_id, category_locked, display_name FROM transactions WHERE id = $1").bind(own).fetch_one(&db).await.unwrap();
    assert_eq!((note.as_deref(), cat, locked, name.as_deref()), (Some("party snacks"), Some(groceries), true, Some("TJ")), "your changes moved to the row that counts");
    let also: Vec<i64> = sqlx::query_scalar("SELECT also_category_ids FROM transactions WHERE id = $1").bind(own).fetch_one(&db).await.unwrap();
    assert_eq!(also, [groceries + 1]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_pending_copy_follows_its_charge_when_it_posts(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "credit_card").await;
    let pending = txn(&db, dup, "plaid", day(-4), -8_800, "UBER PENDING", true).await;
    merge(&db).await;
    sqlx::query("UPDATE transactions SET note = 'airport' WHERE account_id = $1 AND merged_from = $2").bind(kept).bind(dup).execute(&db).await.unwrap();
    // Plaid's pending charge posts as a new row two days later (txn_ingest drops the pending one).
    sqlx::query("DELETE FROM transactions WHERE id = $1").bind(pending).execute(&db).await.unwrap();
    txn(&db, dup, "plaid", day(-2), -8_800, "UBER TRIP", false).await;
    merge(&db).await;
    let rows: Vec<(String, bool, Option<String>)> =
        sqlx::query_as("SELECT description_raw, pending, note FROM transactions WHERE account_id = $1").bind(kept).fetch_all(&db).await.unwrap();
    assert_eq!(rows, vec![("UBER TRIP".to_string(), false, Some("airport".to_string()))], "one copy, the posted one, with your note");
}

#[sqlx::test(migrations = "./migrations")]
async fn balances_today_from_the_counted_copy_history_from_both(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "brokerage").await;
    for n in [-300, -200, -100, -1, 0] {
        balance(&db, dup, "plaid", day(n), 1_000_000 + n).await;
    }
    for n in [-60, -1] {
        balance(&db, kept, "simplefin", day(n), 2_000_000 + n).await;
    }
    merge(&db).await;
    let days: Vec<(NaiveDate, i64)> =
        sqlx::query_as("SELECT as_of_date, balance_cents FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date").bind(kept).fetch_all(&db).await.unwrap();
    assert_eq!(
        days,
        vec![(day(-300), 999_700), (day(-200), 999_800), (day(-100), 999_900), (day(-60), 1_999_940), (day(-1), 1_999_999)],
        "Plaid's older days fill in; its own days win and nothing past its latest day comes across"
    );
    // SimpleFIN later sends a balance for a day that was a copy (as the sync writes it): that day is its own now.
    balance(&db, kept, "simplefin", day(-100), 2_000_100).await;
    merge(&db).await;
    let mut conn = db.acquire().await.unwrap();
    dedupe::separate(&mut conn, dup).await.unwrap();
    let left: Vec<NaiveDate> = sqlx::query_scalar("SELECT as_of_date FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date").bind(kept).fetch_all(&db).await.unwrap();
    assert_eq!(left, vec![day(-100), day(-60), day(-1)], "unlinking takes back only the copies, not the day its own source wrote");
    assert_eq!(pooled_rows(&db).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn when_the_counted_copy_stops_syncing_the_other_carries_it_on(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "brokerage").await;
    balance(&db, kept, "simplefin", day(-30), 500_000).await;
    balance(&db, dup, "plaid", day(-30), 500_100).await;
    balance(&db, dup, "plaid", day(0), 650_000).await;
    merge(&db).await;
    assert_eq!(latest_balance(&db, kept).await, 500_000, "still syncing: today's figure is its own");
    // The SimpleFIN connection is removed (accounts are kept, connection_id cleared).
    sqlx::query("UPDATE accounts SET connection_id = NULL WHERE id = $1").bind(kept).execute(&db).await.unwrap();
    merge(&db).await;
    assert_eq!(latest_balance(&db, kept).await, 650_000, "the copy still syncing keeps the balance current");
    // Or the account just stopped coming from its source for weeks while Plaid still sends it.
    let other = linked_pair(&db, "brokerage").await;
    sqlx::query("UPDATE accounts SET last_seen_at = now() - interval '20 days' WHERE id = $1").bind(other.0).execute(&db).await.unwrap();
    balance(&db, other.0, "simplefin", day(-20), 100_000).await;
    balance(&db, other.1, "plaid", day(0), 120_000).await;
    merge(&db).await;
    assert_eq!(latest_balance(&db, other.0).await, 120_000);
    // When it comes back, its own figure counts again and the copied days past it go.
    sqlx::query("UPDATE accounts SET last_seen_at = now() WHERE id = $1").bind(other.0).execute(&db).await.unwrap();
    balance(&db, other.0, "simplefin", day(-1), 119_000).await;
    merge(&db).await;
    assert_eq!(latest_balance(&db, other.0).await, 119_000);
}

fn holding(symbol: Option<&str>, name: &str, qty: i64, value: i64, cost: Option<i64>) -> Holding {
    Holding {
        source_holding_id: name.into(),
        symbol: symbol.map(String::from),
        name: name.into(),
        quantity: Decimal::from(qty),
        price_cents: None,
        market_value_cents: value,
        cost_basis_cents: cost,
        currency: "USD".into(),
    }
}

async fn ingest_holdings(db: &PgPool, account: Uuid, date: NaiveDate, hs: &[Holding], source: &str) {
    let mut conn = db.acquire().await.unwrap();
    holdings_ingest::ingest(&mut conn, account, date, hs, source, Utc::now()).await.unwrap();
}

async fn cost_of(db: &PgPool, account: Uuid, symbol: &str) -> Option<i64> {
    sqlx::query_scalar(
        "SELECT h.cost_basis_cents FROM holding_snapshots h JOIN securities s ON s.id = h.security_id
         WHERE h.account_id = $1 AND s.symbol = $2 ORDER BY h.as_of_date DESC LIMIT 1",
    )
    .bind(account)
    .bind(symbol)
    .fetch_one(db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn cost_basis_is_borrowed_rechecked_and_given_back(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "brokerage").await;
    // SimpleFIN (counted) sends no cost; Plaid does, on an older day.
    ingest_holdings(&db, kept, day(0), &[holding(Some("FXAIX"), "Fidelity 500", 10, 200_000, None), holding(Some("ZZBND"), "Bond", 4, 40_000, None)], "simplefin").await;
    ingest_holdings(&db, dup, day(-3), &[holding(Some("FXAIX"), "Fidelity 500", 10, 195_000, Some(150_000)), holding(None, "Some bond fund", 4, 40_100, Some(39_000))], "plaid").await;
    merge(&db).await;
    assert_eq!(cost_of(&db, kept, "FXAIX").await, Some(150_000), "same fund and shares, different days");
    assert_eq!(cost_of(&db, kept, "ZZBND").await, Some(39_000), "a security Plaid only names, matched on its exact shares and value");
    // The same-day re-sync from SimpleFIN rewrites the row; the borrowed cost is checked again, not kept blindly.
    ingest_holdings(&db, kept, day(0), &[holding(Some("FXAIX"), "Fidelity 500", 12, 240_000, None), holding(Some("ZZBND"), "Bond", 4, 40_000, None)], "simplefin").await;
    merge(&db).await;
    assert_eq!(cost_of(&db, kept, "FXAIX").await, None, "12 shares now: Plaid's cost for 10 doesn't fit");
    assert_eq!(cost_of(&db, kept, "ZZBND").await, Some(39_000));
    // Not a duplicate after all: nothing borrowed stays.
    let mut conn = db.acquire().await.unwrap();
    dedupe::separate(&mut conn, dup).await.unwrap();
    assert_eq!(cost_of(&db, kept, "ZZBND").await, None);
    assert_eq!(pooled_rows(&db).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn holdings_come_from_the_other_copy_when_the_counted_one_has_none(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "brokerage").await;
    ingest_holdings(&db, dup, day(0), &[holding(Some("VOO"), "Vanguard S&P 500", 3, 150_000, Some(120_000))], "plaid").await;
    let mut conn = db.acquire().await.unwrap();
    let hs = report::holdings(&mut conn, &[kept], day(-30)).await.unwrap();
    assert_eq!(hs.len(), 1);
    assert_eq!((hs[0].symbol.as_deref(), hs[0].value_cents, hs[0].cost_basis_cents), (Some("VOO"), 150_000, Some(120_000)));
    assert_eq!(hs[0].accounts, vec!["Fidelity Individual".to_string()], "shown under the counted account");
    // Once the counted copy has current holdings of its own, they're the ones shown (with the cost still borrowed).
    ingest_holdings(&db, kept, day(0), &[holding(Some("VOO"), "Vanguard S&P 500", 3, 151_000, None)], "simplefin").await;
    let hs = report::holdings(&mut conn, &[kept], day(-30)).await.unwrap();
    assert_eq!((hs.len(), hs[0].value_cents, hs[0].cost_basis_cents), (1, 151_000, Some(120_000)));
}

#[sqlx::test(migrations = "./migrations")]
async fn swapping_and_separating_leave_nothing_behind_and_never_double_count(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "checking").await;
    txn(&db, kept, "simplefin", day(-5), -1_000, "A", false).await;
    let only_kept = txn(&db, kept, "simplefin", day(-50), -2_000, "Only SimpleFIN", false).await;
    txn(&db, dup, "plaid", day(-5), -1_000, "A", false).await;
    txn(&db, dup, "plaid", day(-150), -3_000, "Only Plaid", false).await;
    balance(&db, kept, "simplefin", day(0), 10_000).await;
    balance(&db, dup, "plaid", day(-150), 7_000).await;
    merge(&db).await;
    let total = |rows: Vec<(NaiveDate, i64, String)>| (rows.len(), rows.iter().map(|r| r.1).sum::<i64>());
    assert_eq!(total(counted(&db).await), (3, -6_000));
    // You note the counted copy's own row; then choose to count the Plaid copy instead.
    sqlx::query("UPDATE transactions SET note = 'mine' WHERE id = $1").bind(only_kept).execute(&db).await.unwrap();
    let mut conn = db.acquire().await.unwrap();
    assert!(dedupe::swap(&mut conn, dup).await.unwrap());
    assert_eq!(total(counted(&db).await), (3, -6_000), "the same three transactions, from the other side");
    let note: Option<String> = sqlx::query_scalar("SELECT note FROM transactions WHERE account_id = $1 AND description_raw = 'Only SimpleFIN'")
        .bind(dup)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(note.as_deref(), Some("mine"), "the copy in the account now counted carries your note");
    let copies_in_old: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1 AND merged_from IS NOT NULL").bind(kept).fetch_one(&db).await.unwrap();
    assert_eq!(copies_in_old, 0, "the old counted copy no longer holds copies");
    // Swap back, then separate: each account keeps only its own rows.
    assert!(dedupe::swap(&mut conn, kept).await.unwrap());
    assert!(dedupe::separate(&mut conn, dup).await.unwrap());
    assert_eq!(pooled_rows(&db).await, 0);
    let own: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions").fetch_one(&db).await.unwrap();
    assert_eq!(own, 4, "two accounts, two rows each, no copies");
    let note: Option<String> = sqlx::query_scalar("SELECT note FROM transactions WHERE id = $1").bind(only_kept).fetch_one(&db).await.unwrap();
    assert_eq!(note.as_deref(), Some("mine"));
}

#[sqlx::test(migrations = "./migrations")]
async fn copies_from_an_account_no_longer_linked_are_swept(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "checking").await;
    let theirs = txn(&db, dup, "plaid", day(-150), -3_000, "Only Plaid", false).await;
    balance(&db, kept, "simplefin", day(0), 10_000).await;
    balance(&db, dup, "plaid", day(-150), 7_000).await;
    merge(&db).await;
    assert_eq!(pooled_rows(&db).await, 2);
    sqlx::query("UPDATE transactions SET note = 'keep me' WHERE account_id = $1 AND merged_from = $2").bind(kept).bind(dup).execute(&db).await.unwrap();
    // Unlinked some other way (an account deleted, the link cleared): the next pass takes the copies back.
    sqlx::query("UPDATE accounts SET duplicate_of = NULL, hidden = false WHERE id = $1").bind(dup).execute(&db).await.unwrap();
    merge(&db).await;
    assert_eq!(pooled_rows(&db).await, 0);
    let note: Option<String> = sqlx::query_scalar("SELECT note FROM transactions WHERE id = $1").bind(theirs).fetch_one(&db).await.unwrap();
    assert_eq!(note.as_deref(), Some("keep me"), "your note went back to the row it was copied from");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_account_from_one_source_is_untouched(db: PgPool) {
    let only = account(&db, connection(&db, "simplefin").await, "Fidelity Individual", "brokerage").await;
    txn(&db, only, "simplefin", day(-5), -1_000, "A", false).await;
    balance(&db, only, "simplefin", day(0), 10_000).await;
    ingest_holdings(&db, only, day(0), &[holding(Some("FXAIX"), "Fidelity 500", 10, 200_000, None)], "simplefin").await;
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(dedupe::link(&mut conn).await.unwrap(), 0);
    assert_eq!(counted(&db).await.len(), 1);
    assert_eq!(latest_balance(&db, only).await, 10_000);
    assert_eq!(cost_of(&db, only, "FXAIX").await, None);
    assert_eq!(pooled_rows(&db).await, 0);
}

/// Workplace plan: neither source sends a cost, Plaid calls each contribution a buy (money out), SimpleFIN calls it money in.
#[sqlx::test(migrations = "./migrations")]
async fn a_plans_cost_comes_from_its_contributions_which_count_once(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "retirement").await;
    ingest_holdings(&db, kept, day(0), &[holding(Some("ON6O"), "SS S&P 500 INDEX I", 3, 33_000, None)], "simplefin").await;
    ingest_holdings(&db, dup, day(0), &[holding(Some("857444202"), "Ss S&P 500 Index I", 3, 33_000, None)], "plaid").await;
    for back in [35, 20, 5] {
        txn(&db, kept, "simplefin", day(-back), 10_000, "contribution", false).await;
        let t = txn(&db, dup, "plaid", day(-back), -10_000, "SS S&P 500 INDEX I - contribution", false).await;
        sqlx::query("UPDATE transactions SET raw = $2, payee_raw = '857444202' WHERE id = $1")
            .bind(t)
            .bind(serde_json::json!({ "investment_transaction_id": back.to_string(), "type": "buy", "subtype": "contribution", "name": "SS S&P 500 INDEX I - contribution", "quantity": 1.0, "amount": 100.0 }))
            .execute(&db)
            .await
            .unwrap();
    }
    merge(&db).await;
    assert_eq!(counted(&db).await.len(), 6, "how it was: opposite signs, so both were kept");
    // What the migration does to rows stored before contributions had the right sign.
    sqlx::raw_sql(include_str!("../migrations/0023_plan_contributions.sql")).execute(&db).await.unwrap();
    merge(&db).await;
    assert_eq!(counted(&db).await.iter().map(|t| t.1).collect::<Vec<_>>(), vec![10_000; 3]);

    let mut conn = db.acquire().await.unwrap();
    let h = report::holdings(&mut conn, &[kept], day(-30)).await.unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!((h[0].cost_basis_cents, h[0].cost_from), (Some(30_000), Some("purchases")));
    // Shares the contributions don't account for: no guess.
    ingest_holdings(&db, kept, day(0), &[holding(Some("ON6O"), "SS S&P 500 INDEX I", 4, 44_000, None)], "simplefin").await;
    let h = report::holdings(&mut conn, &[kept], day(-30)).await.unwrap();
    assert_eq!((h[0].cost_basis_cents, h[0].cost_from), (None, None));
    // A cost a source did send always wins.
    ingest_holdings(&db, kept, day(0), &[holding(Some("ON6O"), "SS S&P 500 INDEX I", 3, 33_000, Some(25_000))], "simplefin").await;
    let h = report::holdings(&mut conn, &[kept], day(-30)).await.unwrap();
    assert_eq!((h[0].cost_basis_cents, h[0].cost_from), (Some(25_000), None));
}

#[sqlx::test(migrations = "./migrations")]
async fn an_empty_leftover_goes_but_its_balances_and_anything_with_data_stay(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "brokerage").await;
    let (kept2, full) = linked_pair_again(&db).await;
    for (back, account) in [(3, dup), (0, kept)] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 50000, 'plaid')").bind(account).bind(day(-back)).execute(&db).await.unwrap();
    }
    txn(&db, full, "plaid", day(-2), -1_000, "COFFEE", false).await;
    merge(&db).await;
    let accounts = || async { sqlx::query_scalar::<_, Uuid>("SELECT id FROM accounts").fetch_all(&db).await.unwrap() };
    lumaurel::sync::connections::clear_leftovers(&db).await.unwrap();
    assert_eq!(accounts().await.len(), 4, "still connected: nothing goes");
    sqlx::query("DELETE FROM connections WHERE provider = 'plaid'").execute(&db).await.unwrap();
    lumaurel::sync::connections::clear_leftovers(&db).await.unwrap();
    let left = accounts().await;
    assert!(!left.contains(&dup) && left.contains(&kept) && left.contains(&kept2) && left.contains(&full), "only the empty one");
    merge(&db).await;
    let days: i64 = sqlx::query_scalar("SELECT count(*) FROM balance_snapshots WHERE account_id = $1").bind(kept).fetch_one(&db).await.unwrap();
    assert_eq!(days, 2, "the day only the leftover knew is kept");
}

/// A second pair on the same two connections.
async fn linked_pair_again(db: &PgPool) -> (Uuid, Uuid) {
    let of = |p: &'static str| async move { sqlx::query_scalar::<_, Uuid>("SELECT id FROM connections WHERE provider = $1").bind(p).fetch_one(db).await.unwrap() };
    let kept = account(db, of("simplefin").await, "Fidelity Roth", "retirement").await;
    let dup = account(db, of("plaid").await, "Roth", "retirement").await;
    sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true WHERE id = $1").bind(dup).bind(kept).execute(db).await.unwrap();
    (kept, dup)
}

#[sqlx::test(migrations = "./migrations")]
async fn stored_trade_names_and_plan_funds_are_put_right(db: PgPool) {
    let (kept, _) = linked_pair(&db, "brokerage").await;
    let rows = [
        ("Deposit of 0.025000 ETH totaling $41.25. - DEPOSIT", "DEPOSIT OF 0. ETH TOTALING $41.25. - DEPOSIT", "ETH DEPOSIT"),
        ("buy 0.02000000 BTC for $50000.00 each", "BUY FOR EACH", "BTC"),
        ("buy 0.350000 shares of Vanguard S&P 500 ETF for $650.72 each", "BUY SHARES OF VANGUARD S&P ETF FOR EACH", "VANGUARD S&P 500 ETF"),
        ("buy 1.150000 shares of Invesco QQQ for $610.43 each", "INVESCO", "INVESCO"),
        ("COFFEE FOR EACH OF US", "COFFEE FOR EACH OF US", "COFFEE FOR EACH OF US"),
    ];
    for (d, before, _) in rows {
        let t = txn(&db, kept, "plaid", day(-1), 100, d, false).await;
        sqlx::query("UPDATE transactions SET payee_normalized = $2 WHERE id = $1").bind(t).bind(before).execute(&db).await.unwrap();
    }
    sqlx::query("INSERT INTO securities (source_key, name, security_type) VALUES ('a', 'FID GR CO POOL CL S', 'other'), ('b', 'Mystery', 'other')").execute(&db).await.unwrap();
    // The table already exists here; only the updates run again.
    let sql = include_str!("../migrations/0024_own_costs_names_types.sql");
    sqlx::raw_sql(&sql[sql.find("-- Workplace").unwrap()..]).execute(&db).await.unwrap();
    for (d, _, after) in rows {
        let got: String = sqlx::query_scalar("SELECT payee_normalized FROM transactions WHERE description_raw = $1").bind(d).fetch_one(&db).await.unwrap();
        assert_eq!(got, after, "{d}");
        // A sync that sends the row again names it the same.
        if after != before_of(&rows, d) {
            assert_eq!(lumaurel::categorize::payees::for_txn(None, d), after);
        }
    }
    let types: Vec<String> = sqlx::query_scalar("SELECT security_type FROM securities ORDER BY source_key").fetch_all(&db).await.unwrap();
    assert_eq!(types, ["mutual_fund", "other"]);
}

fn before_of<'a>(rows: &[(&str, &'a str, &str)], d: &str) -> &'a str {
    rows.iter().find(|r| r.0 == d).unwrap().1
}

#[sqlx::test(migrations = "./migrations")]
async fn a_share_count_never_becomes_a_security_name(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "brokerage").await;
    let name = || async { sqlx::query_scalar::<_, String>("SELECT name FROM securities WHERE symbol = 'FIG'").fetch_one(&db).await.unwrap() };
    ingest_holdings(&db, kept, day(0), &[holding(Some("FIG"), "1.000 shares of FIG", 1, 2_000, None)], "simplefin").await;
    assert_eq!(name().await, "FIG", "nothing better known yet");
    ingest_holdings(&db, dup, day(0), &[holding(Some("FIG"), "Figma Inc", 1, 2_000, None)], "plaid").await;
    ingest_holdings(&db, kept, day(0), &[holding(Some("FIG"), "1.000 shares of FIG", 1, 2_000, None)], "simplefin").await;
    assert_eq!(name().await, "Figma Inc");

    // One stored before this is repaired from its own trade.
    sqlx::query("UPDATE securities SET name = '1.000 shares of FIG' WHERE symbol = 'FIG'").execute(&db).await.unwrap();
    let sql = include_str!("../migrations/0027_security_names.sql");
    sqlx::raw_sql(sql).execute(&db).await.unwrap();
    assert_eq!(name().await, "FIG", "no trade to read it from");
}

/// Your card through SimpleFIN, named and placed, then the same card through a newly linked Plaid with more history.
async fn card_then_plaid(db: &PgPool) -> (Uuid, Uuid) {
    let (sf, pl) = (connection(db, "simplefin").await, connection(db, "plaid").await);
    let first = account(db, sf, "Sapphire (1234)", "credit_card").await;
    let new = account(db, pl, "Ultimate Rewards (1234)", "credit_card").await;
    sqlx::query("UPDATE accounts SET display_name = 'My Sapphire', display_order = 7, created_at = now() - interval '4 days' WHERE id = $1").bind(first).execute(db).await.unwrap();
    sqlx::query("UPDATE accounts SET display_order = 42 WHERE id = $1").bind(new).execute(db).await.unwrap();
    txn(db, first, "simplefin", day(-5), -4_100, "SUSHI", false).await;
    txn(db, first, "simplefin", day(-20), 60_000, "Payment", false).await;
    for (d, amt, desc) in [(-5, -4_100, "Sushi"), (-20, 60_000, "Payment Thank You"), (-1, -900, "New"), (-200, -5_000, "Old")] {
        txn(db, new, "plaid", day(d), amt, desc, false).await;
    }
    balance(db, first, "simplefin", day(-4), -44_000).await;
    balance(db, new, "plaid", day(0), -55_000).await;
    (first, new)
}

async fn check_card(db: &PgPool, first: Uuid) {
    let shown: Vec<(Uuid, Option<String>, i32)> = sqlx::query_as("SELECT id, display_name, display_order FROM accounts WHERE NOT hidden").fetch_all(db).await.unwrap();
    assert_eq!(shown, vec![(first, Some("My Sapphire".into()), 7)], "the account you had, as you had it");
    let rows = counted(db).await;
    assert_eq!((rows.len(), rows.iter().map(|r| r.1).sum::<i64>()), (4, 60_000 - 10_000), "both sources' charges, once each");
    assert_eq!(latest_balance(db, first).await, -55_000, "SimpleFIN is stuck four days back, so Plaid's balance is used");
}

#[sqlx::test(migrations = "./migrations")]
async fn linking_a_second_source_adds_to_the_account_you_had(db: PgPool) {
    let (first, _) = card_then_plaid(&db).await;
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(dedupe::link(&mut conn).await.unwrap(), 1);
    check_card(&db, first).await;
    // Once SimpleFIN catches up, today's figure is its own again.
    balance(&db, first, "simplefin", day(0), -53_000).await;
    merge(&db).await;
    assert_eq!(latest_balance(&db, first).await, -53_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_card_its_newer_copy_replaced_is_put_back(db: PgPool) {
    let (first, new) = card_then_plaid(&db).await;
    sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true WHERE id = $1").bind(first).bind(new).execute(&db).await.unwrap();
    // While Plaid's copy counted, its payment was paired as a transfer.
    sqlx::query("UPDATE transactions SET kind = 'transfer', transfer_group_id = gen_random_uuid(), category_id = (SELECT id FROM categories WHERE kind = 'transfer' LIMIT 1) WHERE account_id = $1 AND amount_cents = 60000")
        .bind(new)
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../migrations/0028_first_copy_counts.sql")).execute(&db).await.unwrap();
    let mut conn = db.acquire().await.unwrap();
    dedupe::link(&mut conn).await.unwrap();
    dedupe::link(&mut conn).await.unwrap(); // only once
    check_card(&db, first).await;
    let (kind, paired): (String, bool) =
        sqlx::query_as("SELECT kind, transfer_group_id IS NOT NULL FROM transactions WHERE account_id = $1 AND amount_cents = 60000").bind(first).fetch_one(&db).await.unwrap();
    assert_eq!((kind.as_str(), paired), ("transfer", true), "a card payment isn't income");
}

#[sqlx::test(migrations = "./migrations")]
async fn stored_card_payments_and_refunds_stop_being_income(db: PgPool) {
    let c = connection(&db, "plaid").await;
    let (card, cash) = (account(&db, c, "Card", "credit_card").await, account(&db, c, "Checking", "checking").await);
    txn(&db, card, "plaid", day(-200), 50_000, "AUTOMATIC PAYMENT - THANK", false).await;
    txn(&db, card, "plaid", day(-100), 20_000, "AMAZON MKTPLACE PMTS", false).await;
    let yours = txn(&db, card, "plaid", day(-50), 5_000, "Bonus", false).await;
    sqlx::query("UPDATE transactions SET kind_locked = true WHERE id = $1").bind(yours).execute(&db).await.unwrap();
    txn(&db, cash, "plaid", day(-10), 300_000, "PAYMENT FROM ACME", false).await;
    sqlx::raw_sql(include_str!("../migrations/0029_card_credits_not_income.sql")).execute(&db).await.unwrap();
    let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM transactions ORDER BY posted_date").fetch_all(&db).await.unwrap();
    assert_eq!(kinds, ["transfer", "refund", "income", "income"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn your_latest_edits_and_each_accounts_own_name_survive_switching_copies(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "checking").await;
    let mine = txn(&db, kept, "simplefin", day(-5), -1_000, "A", false).await;
    let theirs = txn(&db, dup, "plaid", day(-5), -1_000, "A", false).await;
    sqlx::query("UPDATE accounts SET display_name = 'Second name', interest_rate_bps = 385 WHERE id = $1").bind(dup).execute(&db).await.unwrap();
    merge(&db).await;
    let mut conn = db.acquire().await.unwrap();
    let write = async |id: Uuid, text: &str| {
        sqlx::query("UPDATE transactions SET note = $2 WHERE id = $1").bind(id).bind(text).execute(&db).await.unwrap();
    };
    let note = async |id: Uuid| -> Option<String> { sqlx::query_scalar("SELECT note FROM transactions WHERE id = $1").bind(id).fetch_one(&db).await.unwrap() };
    write(mine, "first").await;
    assert!(dedupe::swap(&mut conn, dup).await.unwrap());
    assert_eq!(note(theirs).await.as_deref(), Some("first"));
    assert!(dedupe::swap(&mut conn, kept).await.unwrap());
    write(mine, "second").await;
    assert!(dedupe::swap(&mut conn, dup).await.unwrap());
    assert_eq!(note(theirs).await.as_deref(), Some("second"), "not the note it had before");
    assert!(dedupe::separate(&mut conn, kept).await.unwrap());
    let names: Vec<(Uuid, Option<String>, Option<i32>)> = sqlx::query_as("SELECT id, display_name, interest_rate_bps FROM accounts WHERE id IN ($1, $2)").bind(kept).bind(dup).fetch_all(&db).await.unwrap();
    let of = |id: Uuid| names.iter().find(|n| n.0 == id).map(|n| (n.1.clone(), n.2)).unwrap();
    assert_eq!(of(dup), (Some("Second name".into()), Some(385)));
    assert_eq!(of(kept), (None, None), "it never had one of its own");
}

// ---- Edits on pending charges ---------------------------------------------------

fn bank_txn(id: &str, date: NaiveDate, cents: i64, what: &str, pending: bool) -> lumaurel::providers::Txn {
    lumaurel::providers::Txn {
        source_txn_id: id.into(),
        posted_date: Some(date),
        transacted_date: None,
        amount_cents: cents,
        description: what.into(),
        payee: None,
        memo: None,
        pending,
        raw: None,
    }
}

async fn ingest(db: &PgPool, account: Uuid, txns: &[lumaurel::providers::Txn], with_pending: bool) {
    let mut conn = db.acquire().await.unwrap();
    lumaurel::sync::txn_ingest::ingest(&mut conn, account, "simplefin", txns, day(-10), day(0), with_pending, day(0), Utc::now()).await.unwrap();
}

/// Name, note, whether it's in a trip, amount, and how many splits.
async fn edits(db: &PgPool, account: Uuid) -> Vec<(Option<String>, Option<String>, bool, i64, i64)> {
    sqlx::query_as(
        "SELECT display_name, note, trip_id IS NOT NULL, amount_cents, (SELECT count(*) FROM transaction_splits s WHERE s.transaction_id = t.id)
         FROM transactions t WHERE account_id = $1 ORDER BY amount_cents",
    )
    .bind(account)
    .fetch_all(db)
    .await
    .unwrap()
}

async fn edit_all(db: &PgPool) {
    sqlx::query("WITH t AS (INSERT INTO trips (name, start_date, end_date) VALUES ('Away', '2026-12-01', '2026-12-31') RETURNING id) UPDATE transactions SET display_name = 'Dinner', note = 'with friends', trip_id = (SELECT id FROM t)")
        .execute(db)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn what_you_set_on_a_pending_charge_stays_when_it_posts_even_with_a_tip(db: PgPool) {
    let card = account(&db, connection(&db, "simplefin").await, "Card", "credit_card").await;
    ingest(&db, card, &[bank_txn("p1", day(-2), -4_200, "OSTERIA ROMA", true), bank_txn("p2", day(-2), -1_000, "CORNER SHOP", true)], true).await;
    edit_all(&db).await;
    sqlx::query("INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, position) SELECT id, -500, (SELECT min(id) FROM categories), n FROM transactions, generate_series(0, 1) n WHERE amount_cents = -1000").execute(&db).await.unwrap();
    ingest(&db, card, &[bank_txn("a", day(-1), -5_040, "OSTERIA ROMA", false), bank_txn("b", day(-1), -1_000, "CORNER SHOP", false), bank_txn("c", day(-1), -5_100, "ANOTHER PLACE", false)], true).await;
    let (name, note) = (Some("Dinner".to_string()), Some("with friends".to_string()));
    assert_eq!(edits(&db, card).await, vec![(None, None, false, -5_100, 0), (name.clone(), note.clone(), true, -5_040, 0), (name, note, true, -1_000, 2)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_history_download_leaves_pending_charges_alone(db: PgPool) {
    let card = account(&db, connection(&db, "plaid").await, "Card", "credit_card").await;
    ingest(&db, card, &[bank_txn("p1", day(-2), -4_200, "OSTERIA ROMA", true)], true).await;
    edit_all(&db).await;
    ingest(&db, card, &[bank_txn("old", day(-9), -900, "CORNER SHOP", false)], false).await;
    assert_eq!(edits(&db, card).await.len(), 2);
    assert_eq!(edits(&db, card).await[0].1.as_deref(), Some("with friends"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_pending_charge_only_the_other_source_has_outlives_a_sync(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "credit_card").await;
    txn(&db, dup, "plaid", day(-1), -4_200, "OSTERIA ROMA", true).await;
    merge(&db).await;
    edit_all(&db).await;
    ingest(&db, kept, &[], true).await;
    merge(&db).await;
    assert_eq!(edits(&db, kept).await[0].1.as_deref(), Some("with friends"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_charge_pending_on_one_side_and_posted_with_a_tip_on_the_other_counts_once(db: PgPool) {
    let (kept, dup) = linked_pair(&db, "credit_card").await;
    for (account, cents, pending) in [(kept, -5_040, false), (dup, -4_200, true)] {
        let t = txn(&db, account, "x", day(-1), cents, "OSTERIA ROMA", pending).await;
        sqlx::query("UPDATE transactions SET payee_normalized = 'OSTERIA ROMA' WHERE id = $1").bind(t).execute(&db).await.unwrap();
    }
    merge(&db).await;
    assert_eq!(counted(&db).await.iter().map(|t| t.1).collect::<Vec<_>>(), [-5_040]);
}

// ---- Which accounts are one -----------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn an_account_kept_by_hand_follows_the_banks_balance_once_combined(db: PgPool) {
    let bank = account(&db, connection(&db, "simplefin").await, "Checking", "checking").await;
    let mine: Uuid = sqlx::query_scalar("INSERT INTO accounts (source_account_id, institution, source_name, account_type, is_manual) VALUES ('m', 'Fidelity', 'My checking', 'checking', true) RETURNING id").fetch_one(&db).await.unwrap();
    balance(&db, mine, "manual", day(-7), 100_000).await;
    balance(&db, bank, "simplefin", day(0), 90_000).await;
    let mut conn = db.acquire().await.unwrap();
    dedupe::mark(&mut conn, mine, bank).await.unwrap().unwrap();
    assert_eq!(latest_balance(&db, mine).await, 90_000);
    balance(&db, bank, "simplefin", day(1), 80_000).await;
    merge(&db).await;
    assert_eq!(latest_balance(&db, mine).await, 80_000);
    // One you type for a later day is yours.
    balance(&db, mine, "manual", day(2), 70_000).await;
    merge(&db).await;
    assert_eq!(latest_balance(&db, mine).await, 70_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn accounts_that_only_share_a_balance_are_asked_about_not_combined(db: PgPool) {
    let a = account(&db, connection(&db, "simplefin").await, "Total Checking", "checking").await;
    let b = account(&db, connection(&db, "plaid").await, "College Checking", "checking").await;
    balance(&db, a, "simplefin", day(0), 500_000).await;
    balance(&db, b, "plaid", day(0), 504_000).await;
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(dedupe::link(&mut conn).await.unwrap(), 0);
    assert_eq!(dedupe::suggestions(&mut conn).await.unwrap().len(), 1);
    dedupe::not_same(&mut conn, b, a).await.unwrap();
    dedupe::not_same(&mut conn, a, b).await.unwrap();
    assert!(dedupe::suggestions(&mut conn).await.unwrap().is_empty(), "asked once");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_same_transactions_under_another_bank_name_are_suggested(db: PgPool) {
    let a = account(&db, connection(&db, "simplefin").await, "Checking", "checking").await;
    let b = account(&db, connection(&db, "plaid").await, "Everyday", "checking").await;
    sqlx::query("UPDATE accounts SET institution = 'Riverbend' WHERE id = $1").bind(a).execute(&db).await.unwrap();
    let today = Utc::now().date_naive();
    for n in 1..=8 {
        for x in [a, b] {
            txn(&db, x, "x", today - Duration::days(n * 3), -1_000 - n * 37, "SHOP", false).await;
        }
    }
    let mut conn = db.acquire().await.unwrap();
    assert_eq!(dedupe::link(&mut conn).await.unwrap(), 0);
    let s = dedupe::suggestions(&mut conn).await.unwrap();
    assert_eq!((s.len(), s[0].2), (1, "Nearly all their recent transactions are the same"));
}

// ---- The same account under a new id (a bank linked again at SimpleFIN) -----------

async fn payees(db: &PgPool) {
    sqlx::query("UPDATE transactions SET payee_normalized = upper(description_raw) WHERE payee_normalized = ''").execute(db).await.unwrap();
}

async fn link(db: &PgPool) -> u64 {
    let mut conn = db.acquire().await.unwrap();
    dedupe::link(&mut conn).await.unwrap()
}

/// A card through SimpleFIN with Plaid's hidden copy, then SimpleFIN sends it under a new id: (the one you had, Plaid's, the new one).
async fn relinked_card(db: &PgPool) -> (Uuid, Uuid, Uuid) {
    let (sf, pl) = (connection(db, "simplefin").await, connection(db, "plaid").await);
    let old = account(db, sf, "Sapphire (6101)", "credit_card").await;
    let plaid = account(db, pl, "Ultimate Rewards (6101)", "credit_card").await;
    let new = account(db, sf, "Sapphire (6101)", "credit_card").await;
    sqlx::query("UPDATE accounts SET display_name = 'My Sapphire', created_at = now() - interval '9 days', last_seen_at = now() - interval '6 days' WHERE id = $1").bind(old).execute(db).await.unwrap();
    sqlx::query("UPDATE accounts SET duplicate_of = $2, hidden = true, created_at = now() - interval '7 days' WHERE id = $1").bind(plaid).bind(old).execute(db).await.unwrap();
    sqlx::query("UPDATE accounts SET created_at = now() - interval '4 days', source_account_id = 'ACT-new' WHERE id = $1").bind(new).execute(db).await.unwrap();
    // Before the change; and one pending then that posted since, and one the bank dropped.
    txn(db, old, "simplefin", day(-9), -4_196, "SUPRA SUSHI", false).await;
    txn(db, old, "simplefin", day(-7), -3_000, "OSTERIA ROMA", true).await;
    txn(db, old, "simplefin", day(-7), -8_800, "GONE HOTEL", true).await;
    // Under the new id: both of those, then a posted and a pending charge since.
    txn(db, new, "simplefin", day(-9), -4_196, "SUPRA SUSHI", false).await;
    txn(db, new, "simplefin", day(-6), -3_600, "OSTERIA ROMA", false).await;
    txn(db, new, "simplefin", day(-3), -2_882, "SPEEDWAY 1", false).await;
    txn(db, new, "simplefin", day(-1), -1_560, "POUR BROS", true).await;
    // Plaid has them all, and older history.
    for (d, amt, desc, pending) in
        [(-9, -4_196, "SUPRA SUSHI", false), (-6, -3_600, "OSTERIA ROMA", false), (-3, -2_882, "Speedway", false), (-1, -1_560, "POUR BROS", true), (-90, -500, "OLD CAFE", false)]
    {
        txn(db, plaid, "plaid", day(d), amt, desc, pending).await;
    }
    payees(db).await;
    balance(db, old, "simplefin", day(-6), -44_000).await;
    balance(db, new, "simplefin", day(0), -80_000).await;
    (old, plaid, new)
}

#[sqlx::test(migrations = "./migrations")]
async fn a_card_sent_under_a_new_id_carries_on_and_counts_once(db: PgPool) {
    let (old, plaid, new) = relinked_card(&db).await;
    merge(&db).await;
    assert_eq!(counted(&db).await.iter().filter(|t| t.1 == -1_560).count(), 2, "the pending charge shows twice before");
    // What you set, on the first card's rows, on Plaid's copy of the pending charge and on the new card.
    sqlx::query("UPDATE transactions SET note = 'mine' WHERE account_id = $1 AND amount_cents IN (-4196, -3000)").bind(old).execute(&db).await.unwrap();
    sqlx::query("UPDATE transactions SET note = 'fuel' WHERE account_id = $1 AND amount_cents = -2882").bind(new).execute(&db).await.unwrap();
    sqlx::query("UPDATE transactions SET note = 'beers' WHERE account_id = $1 AND amount_cents = -1560").bind(old).execute(&db).await.unwrap();
    sqlx::query("INSERT INTO category_rules (pattern, set_category_id, account_id) VALUES ('X', (SELECT min(id) FROM categories), $1)").bind(new).execute(&db).await.unwrap();

    link(&db).await;
    link(&db).await; // safe to repeat
    let shown: Vec<(Uuid, Option<String>, String, bool)> =
        sqlx::query_as("SELECT id, display_name, source_account_id, last_seen_at > now() - interval '1 day' FROM accounts WHERE NOT hidden").fetch_all(&db).await.unwrap();
    assert_eq!(shown, vec![(old, Some("My Sapphire".into()), "ACT-new".into(), true)], "one card: the one you had");
    assert_eq!(counted(&db).await.iter().map(|t| t.1).collect::<Vec<_>>(), [-500, -4_196, -3_600, -2_882, -1_560], "each charge once");
    let notes: Vec<(i64, String)> = sqlx::query_as("SELECT amount_cents, note FROM transactions WHERE account_id = $1 AND note IS NOT NULL ORDER BY 1").bind(old).fetch_all(&db).await.unwrap();
    assert_eq!(notes, [(-4_196, "mine".into()), (-3_600, "mine".into()), (-2_882, "fuel".into()), (-1_560, "beers".into())]);
    assert_eq!(latest_balance(&db, old).await, -80_000);
    let dup: Option<Uuid> = sqlx::query_scalar("SELECT duplicate_of FROM accounts WHERE id = $1").bind(plaid).fetch_one(&db).await.unwrap();
    assert_eq!(dup, Some(old), "Plaid's copy stays linked");
    let rule: Option<Uuid> = sqlx::query_scalar("SELECT account_id FROM category_rules WHERE pattern = 'X'").fetch_one(&db).await.unwrap();
    assert_eq!(rule, Some(old));
    let archived: i64 = sqlx::query_scalar("SELECT count(*) FROM archived_transactions WHERE reason = 'voided_by_provider' AND row_data->>'description_raw' = 'GONE HOTEL'").fetch_one(&db).await.unwrap();
    assert_eq!(archived, 1, "the dropped pending charge is kept in the archive");

    // The next sync, with the pending charge posted: still one of each.
    let posted: Vec<(String, NaiveDate, i64, String, bool)> =
        sqlx::query_as("SELECT source_txn_id, posted_date, amount_cents, description_raw, pending FROM transactions WHERE account_id = $1 AND merged_from IS NULL").bind(old).fetch_all(&db).await.unwrap();
    let mut next: Vec<_> = posted.iter().filter(|t| !t.4).map(|t| bank_txn(&t.0, t.1, t.2, &t.3, false)).collect();
    next.push(bank_txn("posted", day(0), -1_560, "POUR BROS", false));
    ingest(&db, old, &next, true).await;
    link(&db).await;
    let rows = counted(&db).await;
    assert_eq!(rows.iter().map(|t| t.1).collect::<Vec<_>>(), [-500, -4_196, -3_600, -2_882, -1_560], "{rows:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_brokerage_under_a_new_id_keeps_its_history_and_holdings_current(db: PgPool) {
    let sf = connection(&db, "simplefin").await;
    let (old, new) = (account(&db, sf, "Individual (6102)", "brokerage").await, account(&db, sf, "Individual (6102)", "brokerage").await);
    sqlx::query("UPDATE accounts SET created_at = now() - interval '9 days', last_seen_at = now() - interval '6 days' WHERE id = $1").bind(old).execute(&db).await.unwrap();
    for (a, d, shares) in [(old, -6, 1), (new, 0, 2)] {
        ingest_holdings(&db, a, day(d), &[holding(Some("AAA"), "Fund A", shares, shares * 10_000, None)], "simplefin").await;
        balance(&db, a, "simplefin", day(d), shares * 10_000).await;
    }
    sqlx::query("INSERT INTO app_settings (key, value) VALUES ('rebalance:' || $1, '{\"targets\": []}')").bind(new.to_string()).execute(&db).await.unwrap();
    link(&db).await;
    let held: Vec<(Uuid, NaiveDate)> = sqlx::query_as("SELECT account_id, as_of_date FROM holding_snapshots ORDER BY 2").fetch_all(&db).await.unwrap();
    assert_eq!(held, [(old, day(-6)), (old, day(0))]);
    assert_eq!(latest_balance(&db, old).await, 20_000);
    let moved: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM app_settings WHERE key = 'rebalance:' || $1)").bind(old.to_string()).fetch_one(&db).await.unwrap();
    assert!(moved, "saved targets follow");
}

#[sqlx::test(migrations = "./migrations")]
async fn two_equal_purchases_and_accounts_that_arrive_together_stay_apart(db: PgPool) {
    let sf = connection(&db, "simplefin").await;
    // Both came in the first sync; only one came in the next.
    let (a, b) = (account(&db, sf, "Savings", "savings").await, account(&db, sf, "Savings", "savings").await);
    sqlx::query("UPDATE accounts SET last_seen_at = now() - interval '35 seconds'").execute(&db).await.unwrap();
    sqlx::query("UPDATE accounts SET last_seen_at = now() + interval '1 day' WHERE id = $1").bind(b).execute(&db).await.unwrap();
    link(&db).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts WHERE id IN ($1, $2)").bind(a).bind(b).fetch_one(&db).await.unwrap();
    assert_eq!(n, 2);
    // Two coffees at one price, one of them before the change; and another shop at that price.
    let old = account(&db, sf, "Card (6103)", "credit_card").await;
    sqlx::query("UPDATE accounts SET created_at = now() - interval '9 days', last_seen_at = now() - interval '6 days' WHERE id = $1").bind(old).execute(&db).await.unwrap();
    let new = account(&db, sf, "Card (6103)", "credit_card").await;
    txn(&db, old, "simplefin", day(-7), -500, "BLUE CAFE", false).await;
    for (d, who) in [(-7, "BLUE CAFE"), (-5, "BLUE CAFE"), (-6, "BOOK SHOP")] {
        txn(&db, new, "simplefin", day(d), -500, who, false).await;
    }
    payees(&db).await;
    link(&db).await;
    assert_eq!(counted(&db).await.len(), 3);
}

#[sqlx::test(migrations = "./migrations")]
async fn one_bank_linked_twice_in_simplefin_counts_once(db: PgPool) {
    let sf = connection(&db, "simplefin").await;
    let (a, b) = (account(&db, sf, "Card (6104)", "credit_card").await, account(&db, sf, "Card (6104)", "credit_card").await);
    let other = account(&db, sf, "Card (6105)", "credit_card").await;
    for (id, login) in [(a, "MBR-1"), (b, "MBR-2"), (other, "MBR-2")] {
        sqlx::query("UPDATE accounts SET source_conn_id = $2 WHERE id = $1").bind(id).bind(login).execute(&db).await.unwrap();
        balance(&db, id, "simplefin", day(0), -30_000).await;
    }
    for id in [a, b] {
        txn(&db, id, "simplefin", day(-1), -1_560, "POUR BROS", true).await;
    }
    assert_eq!(link(&db).await, 1);
    assert_eq!(counted(&db).await.len(), 1);
    let shown: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts WHERE NOT hidden").fetch_one(&db).await.unwrap();
    assert_eq!(shown, 2);
}

// ---- The same transaction sent again under a new id -----------------------------

/// Plaid investment activity as it's sent: an id, and the moment it happened.
fn activity(id: &str, date: NaiveDate, cents: i64, what: &str, at: &str) -> lumaurel::providers::Txn {
    let raw = serde_json::json!({ "investment_transaction_id": id, "transaction_datetime": at, "quantity": 1.5 });
    lumaurel::providers::Txn { raw: Some(raw), ..bank_txn(&format!("inv:{id}"), date, cents, what, false) }
}

async fn plaid_sync(db: &PgPool, account: Uuid, txns: &[lumaurel::providers::Txn], from: i64) -> (i64, i64) {
    let mut conn = db.acquire().await.unwrap();
    let r = lumaurel::sync::txn_ingest::ingest(&mut conn, account, "plaid", txns, day(from), day(0), true, day(0), Utc::now()).await.unwrap();
    (r.added, r.updated)
}

async fn ids(db: &PgPool, account: Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT source_txn_id FROM transactions WHERE account_id = $1 ORDER BY source_txn_id").bind(account).fetch_all(db).await.unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn a_transaction_sent_again_under_a_new_id_counts_once_and_keeps_your_edits(db: PgPool) {
    let plaid = connection(&db, "plaid").await;
    let ira = account(&db, plaid, "IRA", "retirement").await;
    let buy = |id: &str| activity(id, day(-3), -10_000, "buy 1.5 shares of AAA", "2026-12-18T15:00:00Z");
    assert_eq!(plaid_sync(&db, ira, &[buy("a")], -10).await, (1, 0));
    let first: Uuid = sqlx::query_scalar("UPDATE transactions SET note = 'mine' RETURNING id").fetch_one(&db).await.unwrap();
    assert_eq!(plaid_sync(&db, ira, &[buy("b")], -10).await, (0, 1), "not new");
    let now: Vec<(Uuid, String, Option<String>)> = sqlx::query_as("SELECT id, source_txn_id, note FROM transactions").fetch_all(&db).await.unwrap();
    assert_eq!(now, [(first, "inv:b".to_string(), Some("mine".to_string()))]);
    // Again and again, and back to the first id.
    for id in ["b", "c", "a", "a"] {
        plaid_sync(&db, ira, &[buy(id)], -10).await;
        assert_eq!(ids(&db, ira).await, [format!("inv:{id}")]);
    }
    // Two copies stored before this was caught become one at the next sync that covers them.
    sqlx::query("INSERT INTO transactions (account_id, source, source_txn_id, posted_date, amount_cents, description_raw, kind, created_at) VALUES ($1, 'plaid', 'inv:old', $2, -10000, 'buy 1.5 shares of AAA', 'investment', now() - interval '3 days')")
        .bind(ira).bind(day(-3)).execute(&db).await.unwrap();
    plaid_sync(&db, ira, &[buy("a")], -10).await;
    assert_eq!(ids(&db, ira).await, ["inv:a"]);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM archived_transactions WHERE reason = 'sent_again'").fetch_one(&db).await.unwrap();
    assert_eq!(kept, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn look_alike_transactions_that_are_both_still_listed_stay_two(db: PgPool) {
    let plaid = connection(&db, "plaid").await;
    let acct = account(&db, plaid, "Brokerage", "brokerage").await;
    let t = |id: &str| activity(id, day(-3), 100, "Stock Lending", "2026-12-18T00:00:00Z");
    // Two in one sync; a third a sync later.
    plaid_sync(&db, acct, &[t("a"), t("b")], -10).await;
    plaid_sync(&db, acct, &[t("a"), t("b"), t("c")], -10).await;
    assert_eq!(ids(&db, acct).await, ["inv:a", "inv:b", "inv:c"]);
    // All three under new ids are still three.
    plaid_sync(&db, acct, &[t("x"), t("y"), t("z")], -10).await;
    assert_eq!(ids(&db, acct).await, ["inv:x", "inv:y", "inv:z"]);
    // Days that weren't asked about, an empty answer, and another moment that day say nothing.
    plaid_sync(&db, acct, &[t("new")], -2).await;
    plaid_sync(&db, acct, &[], -10).await;
    assert_eq!(ids(&db, acct).await.len(), 4);
    let other = account(&db, plaid, "Other", "brokerage").await;
    plaid_sync(&db, other, &[activity("m", day(-3), -500, "buy AAA", "2026-12-18T15:00:00Z")], -10).await;
    plaid_sync(&db, other, &[activity("n", day(-3), -500, "buy AAA", "2026-12-18T16:00:00Z")], -10).await;
    assert_eq!(ids(&db, other).await, ["inv:m", "inv:n"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn copies_already_stored_are_joined_once_when_the_app_updates(db: PgPool) {
    let plaid = connection(&db, "plaid").await;
    let acct = account(&db, plaid, "IRA", "retirement").await;
    // (id, days since it was stored, moment)
    for (id, stored, at) in [("a", 5, "T1"), ("b", 5, "T1"), ("c", 3, "T1"), ("d", 1, "T1"), ("e", 5, "T2"), ("f", 3, "T3")] {
        sqlx::query("INSERT INTO transactions (account_id, source, source_txn_id, posted_date, amount_cents, description_raw, kind, raw, created_at)
                     VALUES ($1, 'plaid', 'inv:' || $2, $3, 100, 'Interest', 'interest', jsonb_build_object('transaction_datetime', $4::text, 'quantity', 0), date_trunc('day', now()) - make_interval(days => $5))")
            .bind(acct).bind(id).bind(day(-6)).bind(at).bind(stored).execute(&db).await.unwrap();
    }
    let mut tx = db.begin().await.unwrap();
    sqlx::query("UPDATE transactions SET note = 'mine', trip_id = NULL WHERE source_txn_id = 'inv:c'").execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO transaction_splits (transaction_id, amount_cents, category_id, position) SELECT t.id, 50, (SELECT min(id) FROM categories), p FROM transactions t, generate_series(0, 1) p WHERE t.source_txn_id = 'inv:d'")
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    for _ in 0..2 {
        let mut tx = db.begin().await.unwrap();
        sqlx::raw_sql(include_str!("../migrations/0039_sent_again.sql")).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        // a and b came together: two. c and d are one of them sent again.
        let left = ids(&db, acct).await;
        assert_eq!(left.len(), 4, "{left:?}");
        assert!(left.contains(&"inv:d".to_string()) && left.contains(&"inv:e".to_string()) && left.contains(&"inv:f".to_string()), "{left:?}");
        let mine: (Option<String>, i64) = sqlx::query_as("SELECT note, (SELECT count(*) FROM transaction_splits s WHERE s.transaction_id = t.id) FROM transactions t WHERE source_txn_id = 'inv:d'").fetch_one(&db).await.unwrap();
        assert_eq!(mine, (Some("mine".into()), 2));
        let archived: i64 = sqlx::query_scalar("SELECT count(*) FROM archived_transactions WHERE reason = 'sent_again'").fetch_one(&db).await.unwrap();
        assert_eq!(archived, 2);
    }
}
