//! The sync pipeline: for each connection, check the request budget, fetch a
//! snapshot, write accounts, balances, holdings and transactions in one
//! database transaction, classify what arrived, then walk history backwards
//! (backfill) while requests and time allow. Finally refresh income sources.

use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::policy::{self, Backfill, Trigger, Window};
use super::{holdings_ingest, txn_ingest};
use crate::categorize::classifier;
use crate::config::Config;
use crate::income;
use crate::models::{NOT_SPENDING, guess_account_type, settings};
use crate::providers::http::Http;
use crate::providers::plaid::{Item, Plaid};
use crate::providers::simplefin::SimpleFin;
use crate::providers::{Message, Provider, Txn, ProviderError, Range, Snapshot, secret_box};

pub const LOCK_KEY: i64 = 7_204_611;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub run_id: Uuid,
    pub status: String,
    pub accounts_seen: i64,
    pub txns_added: i64,
    pub txns_updated: i64,
    pub errors: Vec<String>,
    pub messages: Vec<Message>,
    pub note: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Ingested {
    pub accounts_seen: i64,
    pub new_accounts: i64,
    pub txn_count: i64,
    pub added: i64,
    pub updated: i64,
    pub pending_resolved: i64,
}

#[derive(sqlx::FromRow)]
struct Conn {
    id: Uuid,
    provider: String,
    secret_encrypted: String,
    last_success_at: Option<DateTime<Utc>>,
    backoff_until: Option<DateTime<Utc>>,
}

pub struct Runner {
    pub db: PgPool,
    pub cfg: Arc<Config>,
    pub http: Arc<dyn Http>,
    pub now: Option<DateTime<Utc>>,
    pub backfill_time_budget: StdDuration,
}

/// Inserts a new account or refreshes a known one. Your type choice (type_locked) survives.
const ACCOUNT_UPSERT: &str = "INSERT INTO accounts (connection_id, source_account_id, source_conn_id, institution, source_name, account_type,
    include_in_spending, currency, display_order, last_seen_at, extra)
  VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
  ON CONFLICT (connection_id, source_account_id) DO UPDATE SET source_conn_id = excluded.source_conn_id,
    institution = excluded.institution, source_name = excluded.source_name, currency = excluded.currency,
    last_seen_at = excluded.last_seen_at, extra = excluded.extra,
    account_type = CASE WHEN accounts.type_locked THEN accounts.account_type ELSE excluded.account_type END
  RETURNING id, (xmax = 0)";

/// Writes accounts, balances, holdings and transactions from one snapshot. Idempotent. Call inside a transaction.
pub async fn ingest_snapshot(
    db: &mut PgConnection,
    cfg: &Config,
    connection_id: Uuid,
    source: &str,
    snap: &Snapshot,
    now: DateTime<Utc>,
    window: Option<Window>,
) -> sqlx::Result<Ingested> {
    let today = cfg.local_date(now);
    let mut next_order: i32 = sqlx::query_scalar::<_, Option<i32>>("SELECT max(display_order) FROM accounts").fetch_one(&mut *db).await?.unwrap_or(0) + 1;
    let mut r = Ingested { accounts_seen: snap.accounts.len() as i64, ..Default::default() };
    for a in &snap.accounts {
        let guessed = a.type_hint.clone().unwrap_or_else(|| guess_account_type(&a.name, &a.institution, !a.holdings.is_empty()).to_string());
        let (account_id, inserted): (Uuid, bool) = sqlx::query_as(ACCOUNT_UPSERT)
            .bind(connection_id)
            .bind(&a.source_account_id)
            .bind(&a.source_conn_id)
            .bind(&a.institution)
            .bind(&a.name)
            .bind(&guessed)
            .bind(!NOT_SPENDING.contains(&guessed.as_str()))
            .bind(&a.currency)
            .bind(next_order)
            .bind(now)
            .bind(&a.extra)
            .fetch_one(&mut *db)
            .await?;
        if inserted {
            next_order += 1;
            r.new_accounts += 1;
        }
        let latest: Option<(NaiveDate, i64)> =
            sqlx::query_as("SELECT as_of_date, balance_cents FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date DESC LIMIT 1")
                .bind(account_id)
                .fetch_optional(&mut *db)
                .await?;
        let is_new = latest.is_none_or(|(d, c)| a.balance_date > d || c != a.balance_cents);
        sqlx::query(
            "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, available_cents, source, recorded_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents,
               available_cents = excluded.available_cents, source = excluded.source, recorded_at = excluded.recorded_at",
        )
        .bind(account_id)
        .bind(a.balance_date)
        .bind(a.balance_cents)
        .bind(a.available_cents)
        .bind(source)
        .bind(now)
        .execute(&mut *db)
        .await?;
        holdings_ingest::ingest(&mut *db, account_id, a.balance_date, &a.holdings, source, now).await?;
        let mut got_new = false;
        if let Some(w) = window {
            // Loan servicers send junk through aggregators: payments on loans paid off long ago, and rows
            // that are really a payoff date. Neither is a transaction, so they are left out (and cleaned up).
            let is_loan: bool = sqlx::query_scalar("SELECT account_type = 'loan' FROM accounts WHERE id = $1").bind(account_id).fetch_one(&mut *db).await?;
            let kept: Vec<Txn>;
            let txns: &[Txn] = if is_loan {
                let paid_off = a.balance_cents == 0;
                kept = a.transactions.iter().filter(|t| !paid_off && !txn_ingest::is_just_a_date(&t.description)).cloned().collect();
                txn_ingest::remove_loan_junk(&mut *db, account_id, source, paid_off).await?;
                &kept
            } else {
                &a.transactions
            };
            let t = txn_ingest::ingest(&mut *db, account_id, source, txns, cfg.local_date(w.start), cfg.local_date(w.finish), today, now).await?;
            r.txn_count += txns.len() as i64;
            r.added += t.added;
            r.updated += t.updated;
            r.pending_resolved += t.pending_resolved;
            got_new = t.added > 0;
        }
        if is_new || got_new {
            sqlx::query("UPDATE accounts SET last_new_data_at = $2 WHERE id = $1").bind(account_id).bind(now).execute(&mut *db).await?;
        }
    }
    Ok(r)
}

type Statuses = Arc<Mutex<Vec<i32>>>;

impl Runner {
    pub fn new(db: PgPool, cfg: Arc<Config>, http: Arc<dyn Http>) -> Self {
        Runner { db, cfg, http, now: None, backfill_time_budget: StdDuration::from_secs(35) }
    }

    fn provider_for(&self, c: &Conn, statuses: Statuses) -> Result<Box<dyn Provider>, String> {
        let on_request = Box::new(move |s: i32| statuses.lock().unwrap().push(s));
        let key = self.cfg.encryption_key.as_deref();
        match c.provider.as_str() {
            "simplefin" => {
                let access = secret_box::decrypt(key, &c.secret_encrypted, secret_box::AAD_SIMPLEFIN)?;
                Ok(Box::new(SimpleFin::new(access, self.http.clone(), self.cfg.tz, on_request)))
            }
            "plaid" => {
                if !self.cfg.plaid_configured() {
                    return Err("Plaid is not set up. Add PLAID_CLIENT_ID and PLAID_SECRET to the app's environment variables".into());
                }
                let item: Item = serde_json::from_str(&secret_box::decrypt(key, &c.secret_encrypted, secret_box::AAD_PLAID)?)
                    .map_err(|_| "Stored Plaid access is unreadable")?;
                Ok(Box::new(Plaid::new(item, self.cfg.clone(), self.http.clone(), on_request)))
            }
            other => Err(format!("Provider {other} is not supported")),
        }
    }

    async fn record_requests(&self, connection_id: Uuid, statuses: &Statuses, now: DateTime<Utc>) -> sqlx::Result<i64> {
        let drained: Vec<i32> = std::mem::take(&mut *statuses.lock().unwrap());
        for s in &drained {
            sqlx::query("INSERT INTO provider_requests (connection_id, endpoint, status, requested_at) VALUES ($1, 'accounts', $2, $3)")
                .bind(connection_id)
                .bind(if *s < 0 { None } else { Some(*s) })
                .bind(now)
                .execute(&self.db)
                .await?;
        }
        Ok(drained.len() as i64)
    }

    async fn fetch_and_store(
        &self,
        c: &Conn,
        provider: &dyn Provider,
        statuses: &Statuses,
        w: Window,
        pending: bool,
        now: DateTime<Utc>,
    ) -> Result<(Ingested, Snapshot), Failure> {
        let fetched = provider.fetch_snapshot(Range { start: w.start, finish: w.finish, include_transactions: true, include_pending: pending }).await;
        self.record_requests(c.id, statuses, now).await?;
        let snap = fetched?;
        let mut tx = self.db.begin().await?;
        let r = ingest_snapshot(&mut tx, &self.cfg, c.id, &c.provider, &snap, now, Some(w)).await?;
        // Transfers, categories and kinds for what just arrived.
        classifier::classify_range(&mut tx, Some(self.cfg.local_date(w.start)), Some(self.cfg.local_date(w.finish))).await?;
        tx.commit().await?;
        Ok((r, snap))
    }

    /// Opens a run, unless another started less than 10 minutes ago and is still going.
    async fn open_run(&self, trigger: Trigger, now: DateTime<Utc>) -> sqlx::Result<Option<Uuid>> {
        let mut tx = self.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(LOCK_KEY).execute(&mut *tx).await?;
        // Runs that never finished stop blocking after 10 minutes.
        sqlx::query("UPDATE sync_runs SET status = 'error', finished_at = $1, note = 'Abandoned (did not finish)' WHERE status = 'running' AND started_at < $2")
            .bind(now)
            .bind(now - Duration::minutes(policy::LOCK_STALE_MIN))
            .execute(&mut *tx)
            .await?;
        let running: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sync_runs WHERE status = 'running')").fetch_one(&mut *tx).await?;
        if running {
            return Ok(None);
        }
        let id: Uuid = sqlx::query_scalar("INSERT INTO sync_runs (trigger, started_at) VALUES ($1, $2) RETURNING id")
            .bind(trigger.as_str())
            .bind(now)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    async fn backfill_state(&self, connection_id: Uuid) -> sqlx::Result<Option<Backfill>> {
        let mut conn = self.db.acquire().await?;
        Ok(settings::get(&mut conn, &policy::backfill_key(connection_id)).await?.and_then(|v| serde_json::from_value(v).ok()))
    }

    async fn save_backfill(&self, connection_id: Uuid, b: &Backfill) -> sqlx::Result<()> {
        let mut conn = self.db.acquire().await?;
        settings::set(&mut conn, &policy::backfill_key(connection_id), &serde_json::to_value(b).unwrap()).await
    }

    pub async fn run(&self, trigger: Trigger) -> sqlx::Result<RunResult> {
        let now = self.now.unwrap_or_else(Utc::now);
        let Some(run_id) = self.open_run(trigger, now).await? else {
            let note = "Another sync is already running".to_string();
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO sync_runs (trigger, started_at, finished_at, status, note) VALUES ($1, $2, $2, 'skipped', $3) RETURNING id",
            )
            .bind(trigger.as_str())
            .bind(now)
            .bind(&note)
            .fetch_one(&self.db)
            .await?;
            return Ok(RunResult {
                run_id: id,
                status: "skipped".into(),
                accounts_seen: 0,
                txns_added: 0,
                txns_updated: 0,
                errors: vec![],
                messages: vec![],
                note: Some(note),
            });
        };
        let mut errors: Vec<String> = vec![];
        let mut messages: Vec<Message> = vec![];
        let mut notes: Vec<String> = vec![];
        // Minutes until connections that "Sync now" is too soon for can be fetched, and, for any
        // that are out of requests, (minutes until the daily limit is over, requests used).
        let mut cooldowns: Vec<i64> = vec![];
        let mut out_of_requests: Option<(i64, i64)> = None;
        let (mut accounts_seen, mut added, mut updated, mut succeeded, mut attempted) = (0i64, 0i64, 0i64, 0, 0);
        // Connections that weren't fetched this time (limit used up, cooling down, told to slow down).
        let mut held_back = 0;
        let deadline = Instant::now() + self.backfill_time_budget;
        let conns: Vec<Conn> =
            sqlx::query_as("SELECT id, provider, secret_encrypted, last_success_at, backoff_until FROM connections ORDER BY created_at")
                .fetch_all(&self.db)
                .await?;
        if conns.is_empty() {
            notes.push("No data source connected yet".into());
        }

        for c in &conns {
            let (mut used, last_at, budget_at): (i64, Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
                "SELECT count(*), max(requested_at), (array_agg(requested_at ORDER BY requested_at DESC))[$3]
                 FROM provider_requests WHERE connection_id = $1 AND requested_at >= $2",
            )
            .bind(c.id)
            .bind(now - Duration::days(1))
            .bind(policy::DAILY_REQUEST_BUDGET as i32)
            .fetch_one(&self.db)
            .await?;
            if let Some(blocked) = policy::blocked_reason(trigger, now, c.backoff_until, self.cfg.tz) {
                // Several connections blocked for the same reason say it once.
                if !notes.contains(&blocked) {
                    notes.push(blocked);
                }
                held_back += 1;
                continue;
            }
            if let Some(mins) = policy::wait_minutes(trigger, now, budget_at, last_at) {
                if budget_at.is_some() {
                    out_of_requests = out_of_requests.max(Some((mins, used)));
                } else {
                    cooldowns.push(mins);
                }
                held_back += 1;
                continue;
            }
            attempted += 1;
            let statuses: Statuses = Arc::new(Mutex::new(vec![]));
            let outcome: Result<(), Failure> = async {
                let provider = self.provider_for(c, statuses.clone()).map_err(Failure::Other)?;
                let mut backfill = self.backfill_state(c.id).await?;
                let synced_before = c.last_success_at.is_some();
                if trigger != Trigger::Backfill {
                    let window = policy::routine_window(c.last_success_at, now);
                    let (r, snap) = self.fetch_and_store(c, provider.as_ref(), &statuses, window, true, now).await?;
                    used += 1;
                    accounts_seen += r.accounts_seen;
                    added += r.added;
                    updated += r.updated;
                    messages.extend(snap.messages.iter().cloned());
                    let rate_limited = snap.messages.iter().any(|m| m.code == "rate_limit");
                    sqlx::query(
                        "UPDATE connections SET last_sync_at = $2, last_success_at = $2, last_messages = $3, backoff_until = $4 WHERE id = $1",
                    )
                    .bind(c.id)
                    .bind(now)
                    .bind(json!(snap.messages))
                    .bind(if rate_limited { Some(now + Duration::hours(policy::BACKOFF_HOURS)) } else { None })
                    .execute(&self.db)
                    .await?;
                    if rate_limited {
                        return Ok(());
                    }
                    // First sync, or a new account appeared: fetch its history too.
                    backfill = match backfill {
                        None if synced_before => Some(policy::start_backfill(now)),
                        None => Some(policy::advance_backfill(&policy::start_backfill(now), r.txn_count, now)),
                        Some(b) if r.new_accounts > 0 && !b.running() => Some(policy::start_backfill(now)),
                        Some(b) => policy::resume_to_a_year(&b, now).or(Some(b)),
                    };
                } else if backfill.as_ref().is_none_or(|b| !b.running()) {
                    backfill = Some(policy::start_backfill(now));
                }
                let mut b = backfill.expect("set above");
                let reserve = if trigger == Trigger::Backfill { 0 } else { policy::BACKFILL_RESERVE };
                while b.running() && used < policy::DAILY_REQUEST_BUDGET - reserve && Instant::now() < deadline {
                    let (r, _) = self.fetch_and_store(c, provider.as_ref(), &statuses, policy::backfill_window(&b), false, now).await?;
                    used += 1;
                    accounts_seen = accounts_seen.max(r.accounts_seen);
                    added += r.added;
                    updated += r.updated;
                    b = policy::advance_backfill(&b, r.txn_count, now);
                    self.save_backfill(c.id, &b).await?;
                }
                self.save_backfill(c.id, &b).await?;
                let more = "History download continues on the next sync".to_string();
                if b.running() && !notes.contains(&more) {
                    notes.push(more);
                }
                if trigger == Trigger::Backfill {
                    // The provider answered, so an earlier "could not reach it" is out of date; other notes stay.
                    sqlx::query(
                        "UPDATE connections SET last_sync_at = $2, last_success_at = coalesce(last_success_at, $2),
                           last_messages = coalesce((SELECT jsonb_agg(m) FROM jsonb_array_elements(last_messages) m WHERE NOT coalesce(m->>'code', '') LIKE 'error.%'), '[]'::jsonb)
                         WHERE id = $1",
                    )
                    .bind(c.id)
                    .bind(now)
                    .execute(&self.db)
                    .await?;
                }
                Ok(())
            }
            .await;
            match outcome {
                Ok(()) => succeeded += 1,
                Err(Failure::Provider(e)) => {
                    errors.push(e.message.clone());
                    let backoff = if e.kind == crate::providers::ErrorKind::RateLimit {
                        Some(now + Duration::hours(policy::BACKOFF_HOURS))
                    } else {
                        c.backoff_until
                    };
                    sqlx::query("UPDATE connections SET last_sync_at = $2, last_messages = $3, backoff_until = $4 WHERE id = $1")
                        .bind(c.id)
                        .bind(now)
                        .bind(json!([Message::simple(format!("error.{}", e.kind.as_str()), e.message)]))
                        .bind(backoff)
                        .execute(&self.db)
                        .await?;
                }
                Err(other) => {
                    let msg = other.to_string();
                    tracing::warn!("Sync of connection {} failed: {msg}", c.id);
                    errors.push(msg);
                    sqlx::query("UPDATE connections SET last_sync_at = $2 WHERE id = $1").bind(c.id).bind(now).execute(&self.db).await?;
                }
            }
        }

        // A used-up daily limit is always worth saying, with when it's over. The short
        // cooldown only matters when nothing could be fetched.
        match (out_of_requests, cooldowns.iter().min()) {
            (Some((mins, used)), _) => notes.push(policy::wait_message(mins, Some(used))),
            (None, Some(&mins)) if attempted == 0 => notes.push(policy::wait_message(mins, None)),
            _ => {}
        }

        if succeeded > 0 {
            let mut conn = self.db.acquire().await?;
            // The same account through two sources counts once (before income, so it isn't doubled either).
            match super::dedupe::link(&mut conn).await {
                Ok(0) => {}
                Ok(n) => notes.push(format!("{n} account{} seen through two sources now count{} once (see Accounts → hidden)", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" })),
                Err(e) => tracing::error!("Duplicate account check failed: {e}"),
            }
            // Recurring amounts follow what really posted, and interest follows each savings account's balance and APY.
            if let Err(e) = crate::recurring::refresh_amounts(&mut conn, self.cfg.local_date(now)).await {
                tracing::error!("Interest refresh failed: {e}");
            }
            if let Err(e) = income::sources::refresh(&mut conn, self.cfg.local_date(now)).await {
                tracing::error!("Income detection failed: {e}");
            }
        }
        let status = if attempted == 0 {
            "skipped"
        } else if succeeded == attempted && held_back == 0 {
            "ok"
        } else if succeeded > 0 {
            "partial"
        } else {
            "error"
        };
        let note = if notes.is_empty() { None } else { Some(crate::util::sentences(&notes)) };
        sqlx::query(
            "UPDATE sync_runs SET finished_at = now(), status = $2, accounts_seen = $3, txns_added = $4, txns_updated = $5,
               errors_list = $6, provider_messages = $7, note = $8 WHERE id = $1",
        )
        .bind(run_id)
        .bind(status)
        .bind(accounts_seen as i32)
        .bind(added as i32)
        .bind(updated as i32)
        .bind(json!(errors))
        .bind(json!(messages))
        .bind(&note)
        .execute(&self.db)
        .await?;
        Ok(RunResult { run_id, status: status.into(), accounts_seen, txns_added: added, txns_updated: updated, errors, messages, note })
    }
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Provider(#[from] ProviderError),
    #[error("{0}")]
    Db(#[from] sqlx::Error),
    #[error("{0}")]
    Other(String),
}
