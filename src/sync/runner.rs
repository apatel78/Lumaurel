//! The sync pipeline: for each connection, check that source's own request budget, fetch a
//! snapshot, write accounts, balances, holdings and transactions in one database transaction
//! per window, classify what arrived, then walk history backwards (backfill) while requests and
//! time allow. Finally link duplicates across sources and refresh income sources.
//!
//! Connections are independent: each is claimed on its own (two runs can sync different
//! connections at once, never the same one twice), fetched concurrently, and judged by its
//! own source's limits, so a slow, rate-limited or failing SimpleFIN never holds up Plaid and
//! the other way round. Only the short database writes take turns (one advisory lock), so two
//! sources writing at once can't deadlock on shared rows such as transfers.
//!
//! An automatic run asks a source that didn't answer again, a minute apart (`policy::RETRIES`), once the
//! others are done. What still fails is left to the catch-up sync a few hours later (daily.rs).
//!
//! A run can be cut off (the app closed, Lambda timing out): every window is written in one
//! transaction together with the history download's progress, so nothing is half-written and
//! the download resumes where it stopped; a claim nobody refreshes for LOCK_STALE_MIN minutes
//! stops blocking. Web handlers call `run_detached`, so a visitor leaving the page doesn't cut
//! a run off in the first place.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, NaiveDate, SubsecRound, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::policy::{self, Backfill, Limits, Trigger, Window};
use super::{holdings_ingest, txn_ingest};
use crate::categorize::classifier;
use crate::config::Config;
use crate::income;
use crate::models::{NOT_SPENDING, guess_account_type, settings};
use crate::providers::http::Http;
use crate::providers::plaid::{Item, NOT_READY, Plaid};
use crate::providers::plaid_keys;
use crate::providers::simplefin::SimpleFin;
use crate::providers::{ErrorKind, Message, Provider, Txn, ProviderError, Range, Snapshot, secret_box};

/// Held (per transaction) while a sync writes, so writes from two connections take turns.
pub const WRITE_LOCK: i64 = 7_204_611;
/// app_settings key prefix of a connection being synced right now: {"run": run id}, updated_at as heartbeat.
pub const CLAIM_PREFIX: &str = "sync_claim:";

pub fn claim_key(connection_id: Uuid) -> String {
    format!("{CLAIM_PREFIX}{connection_id}")
}

/// Connections some run is syncing right now (a claim that has shown signs of life lately).
pub async fn syncing_connections(db: &mut PgConnection) -> sqlx::Result<std::collections::HashSet<Uuid>> {
    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM app_settings WHERE key LIKE 'sync_claim:%' AND updated_at >= now() - make_interval(mins => $1)")
        .bind(policy::LOCK_STALE_MIN as i32)
        .fetch_all(db)
        .await?;
    Ok(keys.iter().filter_map(|k| k.strip_prefix(CLAIM_PREFIX).and_then(|id| Uuid::parse_str(id).ok())).collect())
}

/// Whether a sync or history download is going right now, from any tab, device or the daily job:
/// a connection is claimed, or a run started moments ago (it claims, or finishes up, around its fetches).
/// A run cut off mid-way stops counting once its claims go stale.
pub async fn sync_running(db: &mut PgConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM app_settings WHERE key LIKE 'sync_claim:%' AND updated_at >= now() - make_interval(mins => $1))
             OR EXISTS (SELECT 1 FROM sync_runs WHERE status = 'running' AND started_at > now() - interval '1 minute')",
    )
    .bind(policy::LOCK_STALE_MIN as i32)
    .fetch_one(db)
    .await
}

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
    /// What happened to each connection the run looked at, in connection order.
    pub sources: Vec<SourceResult>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceResult {
    pub connection_id: Uuid,
    pub provider: String,
    /// "SimpleFIN" or "Plaid (Chase)".
    pub name: String,
    /// ok, error, cooldown (fetched moments ago), out_of_requests, slowed_down (the source asked us to wait),
    /// busy (another run is syncing it right now) or removed (deleted while this run was going).
    pub status: &'static str,
    /// Requests this run sent to it.
    pub requests: i64,
    pub txns_added: i64,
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

#[derive(sqlx::FromRow, Clone)]
struct Conn {
    id: Uuid,
    provider: String,
    label: String,
    secret_encrypted: String,
    last_success_at: Option<DateTime<Utc>>,
    backoff_until: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    /// The last attempt didn't work.
    last_failed: bool,
}

#[derive(Clone)]
pub struct Runner {
    pub db: PgPool,
    pub cfg: Arc<Config>,
    pub http: Arc<dyn Http>,
    pub now: Option<DateTime<Utc>>,
    pub backfill_time_budget: StdDuration,
    /// How many more times an automatic run asks a source that didn't answer.
    pub retries: usize,
    pub run_limit: StdDuration,
    pub try_needs: StdDuration,
}

/// "Load 2 years" pressed while this run was going is kept: the saved target only ever grows.
async fn keep_asked(db: &mut PgConnection, connection_id: Uuid, b: &mut Backfill, now: DateTime<Utc>) -> sqlx::Result<()> {
    let saved: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM app_settings WHERE key = $1 FOR UPDATE").bind(policy::backfill_key(connection_id)).fetch_optional(&mut *db).await?;
    let asked = saved.and_then(|v| serde_json::from_value::<Backfill>(v).ok()).map_or(0, |s| s.target_days);
    if asked > b.target_days {
        b.target_days = asked;
        if let Some(more) = policy::resume_to_a_year(b, now) {
            *b = more;
        }
    }
    Ok(())
}

/// Why a fetch failed, for its request's record: never any of the bank's own data, which an unreadable answer can quote.
fn said(e: &ProviderError) -> &str {
    if e.kind == ErrorKind::InvalidResponse && e.status.is_none() { "Sent an answer that couldn't be read" } else { &e.message }
}

/// The source answered but is still loading this login's transactions.
fn not_ready(s: &Snapshot) -> bool {
    s.messages.iter().any(|m| m.code == NOT_READY)
}

/// Inserts a new account or refreshes a known one. Your type choice (type_locked) survives.
const ACCOUNT_UPSERT: &str = "INSERT INTO accounts (connection_id, source_account_id, source_conn_id, institution, source_name, account_type,
    include_in_spending, currency, display_order, last_seen_at, extra)
  VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
  ON CONFLICT (connection_id, source_account_id) DO UPDATE SET source_conn_id = excluded.source_conn_id,
    institution = excluded.institution, source_name = excluded.source_name, currency = excluded.currency,
    last_seen_at = excluded.last_seen_at,
    -- A history download brings no loan terms; the ones on record stay.
    extra = coalesce(accounts.extra, '{}'::jsonb) || coalesce(excluded.extra, '{}'::jsonb),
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
    // The days asked for, and whether pending ones were asked for too.
    asked: Option<(Window, bool)>,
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
        if let Some((w, with_pending)) = asked {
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
            let t = txn_ingest::ingest(&mut *db, account_id, source, txns, cfg.local_date(w.start), cfg.local_date(w.finish), with_pending, today, now).await?;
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

/// Shown for a run that was cut off before it finished.
pub const INTERRUPTED: &str = "Stopped before it finished (the app was closed or restarted). What it downloaded is kept";
const HISTORY_CONTINUES: &str = "History download continues on the next sync";

/// What one connection's part of a run did.
struct Outcome {
    source: SourceResult,
    limits: Limits,
    /// A fetch was tried.
    attempted: bool,
    succeeded: bool,
    /// Today's state arrived; anything after that is older history.
    current: bool,
    /// It didn't answer before anything was written, and may if asked again.
    again: bool,
    /// Something was written, so duplicates and income are worth re-checking.
    wrote: bool,
    /// Left out in a way that leaves its data behind (out of requests, asked to slow down).
    held_back: bool,
    accounts_seen: i64,
    updated: i64,
    errors: Vec<String>,
    messages: Vec<Message>,
    notes: Vec<String>,
    /// Minutes until it may be fetched, with the requests used when its daily budget is the reason.
    wait: Option<(i64, Option<i64>)>,
}

impl Outcome {
    fn new(c: &Conn) -> Self {
        Outcome {
            source: SourceResult {
                connection_id: c.id,
                provider: c.provider.clone(),
                name: policy::source_name(&c.provider, &c.label),
                status: "ok",
                requests: 0,
                txns_added: 0,
            },
            limits: policy::limits(&c.provider),
            attempted: false,
            succeeded: false,
            current: false,
            again: false,
            wrote: false,
            held_back: false,
            accounts_seen: 0,
            updated: 0,
            errors: vec![],
            messages: vec![],
            notes: vec![],
            wait: None,
        }
    }
}

/// Releases a run's claims and marks it interrupted if the run's future is dropped before it
/// finishes (the process is shutting down, or a caller didn't use `run_detached`).
struct RunGuard {
    db: PgPool,
    run_id: Uuid,
    claims: Vec<Uuid>,
    done: bool,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let (db, run_id, claims) = (self.db.clone(), self.run_id, std::mem::take(&mut self.claims));
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = release(&db, &claims, run_id).await;
                let _ = sqlx::query("UPDATE sync_runs SET status = 'error', finished_at = now(), note = $2 WHERE id = $1 AND status = 'running'")
                    .bind(run_id)
                    .bind(INTERRUPTED)
                    .execute(&db)
                    .await;
            });
        }
    }
}

async fn release(db: &PgPool, connection_ids: &[Uuid], run_id: Uuid) -> sqlx::Result<()> {
    if connection_ids.is_empty() {
        return Ok(());
    }
    let keys: Vec<String> = connection_ids.iter().map(|id| claim_key(*id)).collect();
    sqlx::query("DELETE FROM app_settings WHERE key = ANY($1) AND value ->> 'run' = $2")
        .bind(keys)
        .bind(run_id.to_string())
        .execute(db)
        .await?;
    Ok(())
}

impl Runner {
    pub fn new(db: PgPool, cfg: Arc<Config>, http: Arc<dyn Http>) -> Self {
        Runner { db, cfg, http, now: None, backfill_time_budget: StdDuration::from_secs(35), retries: policy::RETRIES, run_limit: policy::RUN_LIMIT, try_needs: policy::TRY_NEEDS }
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
                    return Err("Plaid isn't set up. Add its keys on the Connections page".into());
                }
                let item: Item = serde_json::from_str(&secret_box::decrypt(key, &c.secret_encrypted, secret_box::AAD_PLAID)?)
                    .map_err(|_| "Stored Plaid access is unreadable")?;
                Ok(Box::new(Plaid::new(item, self.cfg.clone(), self.http.clone(), on_request)))
            }
            other => Err(format!("Provider {other} is not supported")),
        }
    }

    /// Counts the requests a fetch sent against this connection's own budget.
    /// `took` and `error` are the fetch's (one counted request for each).
    async fn record_requests(&self, connection_id: Uuid, statuses: &Statuses, at: DateTime<Utc>, took: StdDuration, error: Option<&str>) -> sqlx::Result<i64> {
        let drained: Vec<i32> = std::mem::take(&mut *statuses.lock().unwrap());
        for s in &drained {
            sqlx::query("INSERT INTO provider_requests (connection_id, endpoint, status, requested_at, took_ms, error) VALUES ($1, 'accounts', $2, $3, $4, $5)")
                .bind(connection_id)
                .bind(if *s < 0 { None } else { Some(*s) })
                .bind(at)
                .bind(took.as_millis() as i32)
                .bind(error)
                .execute(&self.db)
                .await?;
        }
        Ok(drained.len() as i64)
    }

    /// Fetches one window and writes it in one transaction, together with the history download's
    /// next step when `backfill` is given (so a cut-off download resumes after the last saved window).
    #[allow(clippy::too_many_arguments)]
    async fn fetch_and_store(
        &self,
        c: &Conn,
        provider: &dyn Provider,
        statuses: &Statuses,
        w: Window,
        pending: bool,
        now: DateTime<Utc>,
        backfill: Option<&Backfill>,
        o: &mut Outcome,
    ) -> Result<(Ingested, Snapshot, Option<Backfill>), Failure> {
        // A retry is minutes after the run began.
        let at = self.now.unwrap_or_else(Utc::now);
        let started = Instant::now();
        let fetched = provider.fetch_snapshot(Range { start: w.start, finish: w.finish, include_transactions: true, include_pending: pending }).await;
        let sent = statuses.lock().unwrap().len() as i64;
        o.source.requests += sent;
        self.record_requests(c.id, statuses, at, started.elapsed(), fetched.as_ref().err().map(said)).await?;
        let snap = fetched?;
        let mut tx = self.db.begin().await?;
        // Writes from two connections take turns: classifying matches transfers across every account.
        sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(WRITE_LOCK).execute(&mut *tx).await?;
        let r = ingest_snapshot(&mut tx, &self.cfg, c.id, &c.provider, &snap, now, Some((w, pending))).await?;
        // Transfers, categories and kinds for what just arrived.
        classifier::classify_range(&mut tx, Some(self.cfg.local_date(w.start)), Some(self.cfg.local_date(w.finish))).await?;
        // A window the source wasn't ready to answer isn't done: it is asked for again next time.
        let mut next = backfill.map(|b| if not_ready(&snap) { b.clone() } else { policy::advance_backfill(b, r.txn_count, now) });
        if let Some(b) = &mut next {
            keep_asked(&mut tx, c.id, b, now).await?;
            settings::set(&mut tx, &policy::backfill_key(c.id), &serde_json::to_value(b).unwrap()).await?;
        }
        tx.commit().await?;
        o.wrote = true;
        Ok((r, snap, next))
    }

    /// Opens a run. Runs never block each other as a whole (connections are claimed one by one);
    /// a run left 'running' by a process that was killed is closed here once it has gone quiet.
    async fn open_run(&self, trigger: Trigger, now: DateTime<Utc>) -> sqlx::Result<Uuid> {
        sqlx::query(
            "UPDATE sync_runs r SET status = 'error', finished_at = $1, note = $3
             WHERE status = 'running' AND started_at < $2
               AND NOT EXISTS (SELECT 1 FROM app_settings s WHERE s.key LIKE 'sync_claim:%' AND s.value ->> 'run' = r.id::text
                                 AND s.updated_at >= now() - make_interval(mins => $4))",
        )
        .bind(now)
        .bind(now - Duration::minutes(policy::LOCK_STALE_MIN))
        .bind(INTERRUPTED)
        .bind(policy::LOCK_STALE_MIN as i32)
        .execute(&self.db)
        .await?;
        // Claims left by a killed process, or for connections removed since.
        sqlx::query("DELETE FROM app_settings WHERE key LIKE 'sync_claim:%' AND updated_at < now() - make_interval(mins => $1)")
            .bind(policy::LOCK_STALE_MIN as i32)
            .execute(&self.db)
            .await?;
        sqlx::query_scalar("INSERT INTO sync_runs (trigger, started_at) VALUES ($1, $2) RETURNING id").bind(trigger.as_str()).bind(now).fetch_one(&self.db).await
    }

    /// Claims a connection for this run, unless another run is syncing it (and has shown signs of
    /// life in the last LOCK_STALE_MIN minutes).
    async fn claim(&self, connection_id: Uuid, run_id: Uuid) -> sqlx::Result<bool> {
        let got: Option<String> = sqlx::query_scalar(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ($1, jsonb_build_object('run', $2::text), now())
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
               WHERE app_settings.updated_at < now() - make_interval(mins => $3)
             RETURNING key",
        )
        .bind(claim_key(connection_id))
        .bind(run_id.to_string())
        .bind(policy::LOCK_STALE_MIN as i32)
        .fetch_optional(&self.db)
        .await?;
        Ok(got.is_some())
    }

    /// Still going: keeps the claim from being taken as abandoned.
    async fn heartbeat(&self, connection_id: Uuid, run_id: Uuid) -> sqlx::Result<()> {
        sqlx::query("UPDATE app_settings SET updated_at = now() WHERE key = $1 AND value ->> 'run' = $2")
            .bind(claim_key(connection_id))
            .bind(run_id.to_string())
            .execute(&self.db)
            .await?;
        Ok(())
    }

    async fn backfill_state(&self, connection_id: Uuid) -> sqlx::Result<Option<Backfill>> {
        let mut conn = self.db.acquire().await?;
        Ok(settings::get(&mut conn, &policy::backfill_key(connection_id)).await?.and_then(|v| serde_json::from_value(v).ok()))
    }

    async fn save_backfill(&self, connection_id: Uuid, b: &mut Backfill, now: DateTime<Utc>) -> sqlx::Result<()> {
        let mut tx = self.db.begin().await?;
        keep_asked(&mut tx, connection_id, b, now).await?;
        settings::set(&mut tx, &policy::backfill_key(connection_id), &serde_json::to_value(b).unwrap()).await?;
        tx.commit().await
    }

    /// Syncs every connection.
    pub async fn run(&self, trigger: Trigger) -> sqlx::Result<RunResult> {
        self.run_only(trigger, None).await
    }

    /// Like `run_only`, in a task of its own: a web request whose visitor leaves the page (or closes
    /// the app) is dropped mid-way, and this keeps the sync going to the end regardless. The caller
    /// still waits for it, so on Lambda the work finishes before the invocation does.
    pub async fn run_detached(&self, trigger: Trigger, only: Option<Vec<Uuid>>) -> sqlx::Result<RunResult> {
        let me = self.clone();
        tokio::spawn(async move { me.run_only(trigger, only.as_deref()).await })
            .await
            .map_err(|e| sqlx::Error::Protocol(format!("The sync stopped unexpectedly: {e}")))?
    }

    /// Syncs the given connections (all of them for None). Others are left alone: no requests to
    /// them, and their messages, budgets and history downloads are untouched.
    pub async fn run_only(&self, trigger: Trigger, only: Option<&[Uuid]>) -> sqlx::Result<RunResult> {
        let me = Runner { cfg: plaid_keys::with_saved(&self.db, &self.cfg).await, ..self.clone() };
        me.run_claimed(trigger, only).await
    }

    async fn run_claimed(&self, trigger: Trigger, only: Option<&[Uuid]>) -> sqlx::Result<RunResult> {
        // To the microsecond, like Postgres: a finer time would look later than itself once saved.
        let now = self.now.unwrap_or_else(Utc::now).trunc_subsecs(6);
        let run_id = self.open_run(trigger, now).await?;
        let mut guard = RunGuard { db: self.db.clone(), run_id, claims: vec![], done: false };
        let result = self.run_inner(trigger, only, now, run_id, &mut guard).await;
        let released = release(&self.db, &guard.claims, run_id).await;
        guard.done = released.is_ok();
        match result {
            Ok(r) => {
                released?;
                Ok(r)
            }
            Err(e) => {
                tracing::error!("Sync run {run_id} failed: {e}");
                sqlx::query("UPDATE sync_runs SET status = 'error', finished_at = now(), errors_list = $2 WHERE id = $1 AND status = 'running'")
                    .bind(run_id)
                    .bind(json!([e.to_string()]))
                    .execute(&self.db)
                    .await?;
                Err(e)
            }
        }
    }

    async fn run_inner(&self, trigger: Trigger, only: Option<&[Uuid]>, now: DateTime<Utc>, run_id: Uuid, guard: &mut RunGuard) -> sqlx::Result<RunResult> {
        let began = Instant::now();
        let deadline = began + self.backfill_time_budget;
        let conns = self.connections(only).await?;
        let mut notes: Vec<String> = vec![];
        if conns.is_empty() {
            notes.push(if only.is_some() { "Nothing to sync" } else { "No data source connected yet" }.into());
        }

        let mut outcomes = self.sync_all(&conns, trigger, now, deadline, run_id, guard).await?;
        // What did arrive is finished first, so it's right during the waits below and if they are cut off.
        self.settle(&outcomes, now, &mut notes).await?;
        let wait = self.cfg.sync_retry_wait;
        for _ in 0..if trigger.automatic() { self.retries } else { 0 } {
            if !outcomes.iter().any(|o| o.again) || began.elapsed() + wait + self.try_needs > self.run_limit {
                break;
            }
            tokio::time::sleep(wait).await;
            self.try_again(&mut outcomes, &mut notes, trigger, now, (began, deadline), run_id, guard).await?;
            self.settle(&outcomes, now, &mut notes).await?;
        }

        let mut errors: Vec<String> = vec![];
        let mut messages: Vec<Message> = vec![];
        for o in &outcomes {
            errors.extend(o.errors.iter().cloned());
            messages.extend(o.messages.iter().cloned());
            for n in &o.notes {
                // Several connections held back for the same reason say it once.
                if !notes.contains(n) {
                    notes.push(n.clone());
                }
            }
        }
        let mut sources: Vec<Limits> = vec![];
        for o in &outcomes {
            if !sources.contains(&o.limits) {
                sources.push(o.limits);
            }
        }
        let busy = outcomes.iter().filter(|o| o.source.status == "busy").count();
        if busy > 0 && busy == outcomes.len() {
            notes.push("Another sync is already running".into());
        }
        for limits in &sources {
            let mine: Vec<&Outcome> = outcomes.iter().filter(|o| o.limits == *limits).collect();
            if busy < outcomes.len() && mine.iter().any(|o| o.source.status == "busy") {
                notes.push(format!("{} is already syncing", limits.source));
            }
            // A used-up daily limit is always worth saying, with when it's over. "Fetched moments ago"
            // only when none of this source's connections were fetched, so it's clear which source waited.
            let out_of = mine.iter().filter_map(|o| o.wait.and_then(|(m, used)| used.map(|u| (m, u)))).max();
            let cooldown = mine.iter().filter_map(|o| o.wait.filter(|(_, used)| used.is_none()).map(|(m, _)| m)).min();
            match (out_of, cooldown) {
                (Some((mins, used)), _) => notes.push(policy::wait_message(*limits, mins, Some(used))),
                (None, Some(mins)) if !mine.iter().any(|o| o.attempted) => notes.push(policy::wait_message(*limits, mins, None)),
                _ => {}
            }
        }
        if let Some(i) = notes.iter().position(|n| n == HISTORY_CONTINUES) {
            let n = notes.remove(i);
            notes.push(n);
        }

        let attempted = outcomes.iter().filter(|o| o.attempted).count();
        let succeeded = outcomes.iter().filter(|o| o.succeeded).count();
        let held_back = outcomes.iter().any(|o| o.held_back);
        let status = if attempted == 0 {
            "skipped"
        } else if succeeded == attempted && !held_back {
            "ok"
        } else if succeeded > 0 {
            "partial"
        } else {
            "error"
        };
        let accounts_seen: i64 = outcomes.iter().map(|o| o.accounts_seen).sum();
        let mut added: i64 = outcomes.iter().map(|o| o.source.txns_added).sum();
        if added > 0 {
            // One that came from both sources, or that the account already had from the other one, is new once or not at all.
            let counted: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id
                 LEFT JOIN transactions o ON t.merged_from IS NOT NULL AND o.account_id = t.merged_from AND t.source_txn_id = 'merged:' || o.id
                 WHERE a.duplicate_of IS NULL AND coalesce(o.created_at, t.created_at) = $1",
            )
            .bind(now)
            .fetch_one(&self.db)
            .await?;
            // A pending one that settled was already there.
            let settled: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM archived_transactions x JOIN accounts a ON a.id = x.account_id
                 WHERE x.reason = 'replaced_by_posted' AND x.archived_at >= $1 AND a.duplicate_of IS NULL
                   -- Only ones this run brought the posted copy of: another may have synced meanwhile.
                   AND EXISTS (SELECT 1 FROM transactions t WHERE t.account_id = x.account_id AND t.source_txn_id = x.replaced_by_source_txn_id AND t.created_at = $1)",
            )
            .bind(now)
            .fetch_one(&self.db)
            .await?;
            added = added.min((counted - settled).max(0));
        }
        let updated: i64 = outcomes.iter().map(|o| o.updated).sum();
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
        Ok(RunResult {
            run_id,
            status: status.into(),
            accounts_seen,
            txns_added: added,
            txns_updated: updated,
            errors,
            messages,
            note,
            sources: outcomes.into_iter().map(|o| o.source).collect(),
        })
    }

    async fn connections(&self, only: Option<&[Uuid]>) -> sqlx::Result<Vec<Conn>> {
        sqlx::query_as(
            "SELECT id, provider, label, secret_encrypted, last_success_at, backoff_until, created_at,
               EXISTS (SELECT 1 FROM jsonb_array_elements(last_messages) m WHERE m->>'code' LIKE 'error.%') AS last_failed FROM connections
             WHERE $1::uuid[] IS NULL OR id = ANY($1) ORDER BY created_at",
        )
        .bind(only.map(<[Uuid]>::to_vec))
        .fetch_all(&self.db)
        .await
    }

    /// Syncs these side by side, one outcome for each, in order.
    async fn sync_all(&self, conns: &[Conn], trigger: Trigger, now: DateTime<Utc>, deadline: Instant, run_id: Uuid, guard: &mut RunGuard) -> sqlx::Result<Vec<Outcome>> {
        // Each connection is claimed on its own; one that another run is syncing right now is left to it.
        let mut outcomes: Vec<Option<Outcome>> = conns.iter().map(|_| None).collect();
        let mut todo = vec![];
        for (i, c) in conns.iter().enumerate() {
            if self.claim(c.id, run_id).await? {
                guard.claims.push(c.id);
                todo.push(i);
            } else {
                let mut o = Outcome::new(c);
                o.source.status = "busy";
                outcomes[i] = Some(o);
            }
        }

        // Fetched side by side, so a slow or timing-out source doesn't hold up the others.
        let mut set = tokio::task::JoinSet::new();
        let mut index: HashMap<tokio::task::Id, usize> = HashMap::new();
        let mut queue = todo.into_iter();
        loop {
            while set.len() < policy::PARALLEL_CONNECTIONS
                && let Some(i) = queue.next()
            {
                let (me, c) = (self.clone(), conns[i].clone());
                let handle = set.spawn(async move { me.sync_one(&c, trigger, now, deadline, run_id).await });
                index.insert(handle.id(), i);
            }
            let Some(joined) = set.join_next_with_id().await else { break };
            let i = match joined {
                Ok((id, o)) => {
                    let i = index[&id];
                    outcomes[i] = Some(o);
                    i
                }
                Err(e) => {
                    let i = index[&e.id()];
                    let mut o = Outcome::new(&conns[i]);
                    tracing::error!("Sync of connection {} stopped unexpectedly: {e}", conns[i].id);
                    o.attempted = true;
                    o.source.status = "error";
                    o.errors.push(format!("{}: the sync stopped unexpectedly", o.source.name));
                    outcomes[i] = Some(o);
                    i
                }
            };
            // Done with it: another run may have it now, even while this one waits on a slower source.
            release(&self.db, &[conns[i].id], run_id).await?;
            guard.claims.retain(|id| *id != conns[i].id);
        }
        Ok(outcomes.into_iter().flatten().collect())
    }

    /// Asks the connections that didn't answer once more, each in place of its first outcome.
    #[allow(clippy::too_many_arguments)]
    async fn try_again(&self, outcomes: &mut [Outcome], notes: &mut Vec<String>, trigger: Trigger, now: DateTime<Utc>, (began, deadline): (Instant, Instant), run_id: Uuid, guard: &mut RunGuard) -> sqlx::Result<()> {
        let ids: Vec<Uuid> = outcomes.iter().filter(|o| o.again).map(|o| o.source.connection_id).collect();
        for o in outcomes.iter_mut() {
            o.wrote = false;
        }
        // Read again: "Sync now" may have been pressed during the wait, or the connection removed.
        let (done, todo): (Vec<Conn>, Vec<Conn>) = self.connections(Some(&ids)).await?.into_iter().partition(|c| c.last_success_at.is_some_and(|t| t > now));
        for o in outcomes.iter_mut().filter(|o| o.again && !todo.iter().any(|c| c.id == o.source.connection_id)) {
            let synced = done.iter().any(|c| c.id == o.source.connection_id);
            (o.again, o.attempted, o.succeeded, o.source.status) = (false, synced, synced, if synced { "ok" } else { "removed" });
            o.errors.clear();
            if !synced {
                notes.push(format!("{} was removed during the sync", o.source.name));
            }
        }
        // Many slow banks could take longer than Lambda allows: what isn't done by then is left to the catch-up sync.
        let left = self.run_limit.saturating_sub(began.elapsed());
        let Ok(tried) = tokio::time::timeout(left, self.sync_all(&todo, trigger, now, deadline, run_id, guard)).await else {
            // Some may have made it before the rest were stopped.
            let made = self.connections(Some(&ids)).await?;
            for o in outcomes.iter_mut().filter(|o| o.again && made.iter().any(|c| c.id == o.source.connection_id && c.last_success_at.is_some_and(|t| t >= now))) {
                (o.again, o.succeeded, o.wrote, o.source.status) = (false, true, true, "ok");
                o.errors.clear();
            }
            return Ok(());
        };
        for mut new in tried? {
            if let Some(old) = outcomes.iter_mut().find(|o| o.source.connection_id == new.source.connection_id) {
                if new.held_back {
                    // Out of requests now: what went wrong before is still what happened.
                    old.again = false;
                    continue;
                }
                new.source.requests += old.source.requests;
                *old = new;
            }
        }
        Ok(())
    }

    /// What follows new data: accounts seen twice, recurring amounts and income.
    async fn settle(&self, outcomes: &[Outcome], now: DateTime<Utc>, notes: &mut Vec<String>) -> sqlx::Result<()> {
        if outcomes.iter().any(|o| o.wrote) {
            // Taken in turn with other runs' writes; held on a connection of its own so it is
            // released even if this is cut off.
            let mut lock = self.db.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(WRITE_LOCK).execute(&mut *lock).await?;
            let mut conn = self.db.acquire().await?;
            // The same account through two sources counts once (before income, so it isn't doubled either).
            match super::dedupe::link(&mut conn).await {
                Ok(0) => {}
                Ok(n) => notes.push(format!("{n} account{} seen through two sources now count{} once", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" })),
                Err(e) => tracing::error!("Duplicate account check failed: {e}"),
            }
            // Recurring amounts follow what really posted, and interest follows each savings account's balance and APY.
            if let Err(e) = crate::recurring::refresh_amounts(&mut conn, self.cfg.local_date(now), self.cfg.tz).await {
                tracing::error!("Interest refresh failed: {e}");
            }
            if let Err(e) = income::sources::refresh(&mut conn, self.cfg.local_date(now)).await {
                tracing::error!("Income detection failed: {e}");
            }
            drop(conn);
            lock.commit().await?;
        }
        Ok(())
    }

    /// One connection's part of a run. Never fails as a whole: what went wrong is in the outcome,
    /// and only this connection's row is touched.
    async fn sync_one(&self, c: &Conn, trigger: Trigger, now: DateTime<Utc>, deadline: Instant, run_id: Uuid) -> Outcome {
        let mut o = Outcome::new(c);
        let statuses: Statuses = Arc::new(Mutex::new(vec![]));
        if let Err(f) = self.try_sync(c, trigger, now, deadline, run_id, &statuses, &mut o).await {
            self.record_failure(c, now, f, &mut o).await;
        }
        o
    }

    #[allow(clippy::too_many_arguments)]
    async fn try_sync(&self, c: &Conn, trigger: Trigger, now: DateTime<Utc>, deadline: Instant, run_id: Uuid, statuses: &Statuses, o: &mut Outcome) -> Result<(), Failure> {
        let limits = o.limits;
        // A request that failed counts toward the day's limit, but not toward the "already up to date" wait.
        let (mut used, last_at, budget_at): (i64, Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT count(*), max(requested_at) FILTER (WHERE status BETWEEN 200 AND 299), (array_agg(requested_at ORDER BY requested_at DESC))[$3]
             FROM provider_requests WHERE connection_id = $1 AND requested_at >= $2",
        )
        .bind(c.id)
        .bind(now - Duration::days(1))
        .bind(limits.daily_requests as i32)
        .fetch_one(&self.db)
        .await?;
        // A made-up bank (demo mode) is never rationed.
        let pretend = self.http.pretend();
        // An answer that couldn't be read got nothing, so it's fine to ask again.
        let last_at = last_at.filter(|_| !c.last_failed);
        // Just connected: banks are still being added on the source's site, so asking again soon is expected.
        let last_at = last_at.filter(|t| now - c.created_at > Duration::hours(1) || now - *t < Duration::minutes(1));
        if let Some(blocked) = policy::blocked_reason(&o.source.name, trigger, now, c.backoff_until, self.cfg.tz).filter(|_| !pretend) {
            o.notes.push(blocked);
            o.held_back = true;
            o.source.status = "slowed_down";
            return Ok(());
        }
        if let Some(mins) = policy::wait_minutes(limits, trigger, now, budget_at, last_at).filter(|_| !pretend) {
            if budget_at.is_some() {
                o.wait = Some((mins, Some(used)));
                o.held_back = true;
                o.source.status = "out_of_requests";
            } else {
                // Just connected: it's only a minute.
                let mins = if now - c.created_at <= Duration::hours(1) { 1 } else { mins };
                o.wait = Some((mins, None));
                o.source.status = "cooldown";
            }
            return Ok(());
        }
        o.attempted = true;
        let provider = self.provider_for(c, statuses.clone()).map_err(Failure::Other)?;
        let mut backfill = self.backfill_state(c.id).await?;
        let synced_before = c.last_success_at.is_some();
        // The source is still preparing its history: asking for older windows now would only find them empty.
        let mut waiting = false;
        // A plain history download only reads old windows. Everything else starts with today's state, which is the
        // only fetch that asks for holdings: without it, approving investments on a link would bring none.
        if trigger != Trigger::Backfill {
            let window = policy::routine_window(c.last_success_at, now);
            let (r, snap, _) = self.fetch_and_store(c, provider.as_ref(), statuses, window, true, now, None, o).await?;
            used += 1;
            o.accounts_seen += r.accounts_seen;
            o.source.txns_added += r.added;
            o.updated += r.updated;
            o.messages.extend(snap.messages.iter().cloned());
            let rate_limited = snap.messages.iter().any(|m| m.code == "rate_limit");
            // Only this connection's own results replace its messages.
            sqlx::query("UPDATE connections SET last_sync_at = $2, last_success_at = $2, last_messages = $3, backoff_until = $4 WHERE id = $1")
                .bind(c.id)
                .bind(now)
                .bind(json!(snap.messages))
                .bind(if rate_limited { Some(now + Duration::hours(limits.backoff_hours)) } else { None })
                .execute(&self.db)
                .await?;
            o.current = true;
            if rate_limited {
                o.succeeded = true;
                return Ok(());
            }
            // First sync, or a new account appeared: fetch its history too.
            backfill = match backfill {
                None if synced_before => Some(policy::start_backfill(now)),
                None if not_ready(&snap) => Some(policy::start_backfill(now)),
                None => Some(policy::advance_backfill(&policy::start_backfill(now), r.txn_count, now)),
                Some(b) if r.new_accounts > 0 && !b.running() => Some(policy::start_backfill(now)),
                // Signed in again or approved more: what's newly shared has a history of its own.
                Some(b) if matches!(trigger, Trigger::Connect | Trigger::Reconnect) && !b.running() => Some(policy::start_backfill(now)),
                Some(b) => policy::resume_to_a_year(&b, now).or(Some(b)),
            };
            waiting = not_ready(&snap);
        } else if backfill.as_ref().is_none_or(|b| !b.running()) {
            backfill = Some(policy::start_backfill(now));
        }
        let mut b = backfill.expect("set above");
        self.save_backfill(c.id, &mut b, now).await?;
        let reserve = if trigger.downloads_history() { 0 } else { limits.backfill_reserve };
        while b.running() && !waiting && used < limits.daily_requests - reserve && Instant::now() < deadline {
            let (r, snap, next) = self.fetch_and_store(c, provider.as_ref(), statuses, policy::backfill_window(&b), false, now, Some(&b), o).await?;
            used += 1;
            o.accounts_seen = o.accounts_seen.max(r.accounts_seen);
            o.source.txns_added += r.added;
            o.updated += r.updated;
            b = next.expect("a backfill was passed");
            waiting = not_ready(&snap);
            self.heartbeat(c.id, run_id).await?;
        }
        if b.running() {
            o.notes.push(HISTORY_CONTINUES.into());
        }
        if trigger.downloads_history() {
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
        o.succeeded = true;
        Ok(())
    }

    /// Notes a failed connection on its own row (its messages, and a pause if it was rate-limited).
    async fn record_failure(&self, c: &Conn, now: DateTime<Utc>, f: Failure, o: &mut Outcome) {
        o.succeeded = false;
        o.again = !o.wrote && matches!(&f, Failure::Provider(e) if e.passing());
        // Removed while this run was going: its accounts and history are kept, and there is nothing to report.
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM connections WHERE id = $1)").bind(c.id).fetch_one(&self.db).await.unwrap_or(true);
        if !exists {
            o.attempted = false;
            o.again = false;
            o.source.status = "removed";
            o.notes.push(format!("{} was removed during the sync", o.source.name));
            return;
        }
        // Everything up to today is in and only older history is missing, which the next sync carries on with.
        if o.current && matches!(&f, Failure::Provider(e) if e.passing()) {
            o.succeeded = true;
            o.notes.push(HISTORY_CONTINUES.into());
            return;
        }
        o.source.status = "error";
        // Each error says which source it came from.
        let inst = c.label.trim_end_matches("(Plaid)").trim();
        let named = |m: &str| {
            if let Some(rest) = m.strip_prefix("Plaid ").filter(|_| c.provider == "plaid" && !m.contains(inst)) {
                // "Plaid (Chase) didn't answer"
                return format!("{} {rest}", o.source.name);
            }
            if m.contains(&o.source.name) || (c.provider == "plaid" && !inst.is_empty() && m.contains(inst)) { m.to_string() } else { format!("{}: {m}", o.source.name) }
        };
        let saved = match &f {
            Failure::Provider(e) => {
                o.errors.push(named(&e.message));
                let backoff = if e.kind == ErrorKind::RateLimit { Some(now + Duration::hours(o.limits.backoff_hours)) } else { c.backoff_until };
                sqlx::query("UPDATE connections SET last_sync_at = $2, last_messages = $3, backoff_until = $4 WHERE id = $1")
                    .bind(c.id)
                    .bind(now)
                    .bind(json!([Message::simple(format!("error.{}", e.kind.as_str()), e.message.clone())]))
                    .bind(backoff)
                    .execute(&self.db)
                    .await
            }
            other => {
                let msg = other.to_string();
                tracing::warn!("Sync of connection {} failed: {msg}", c.id);
                o.errors.push(named(&msg));
                // Kept on the connection too: without it a sync that never got to ask would look fine.
                let text = if matches!(other, Failure::Other(_)) { msg } else { "Something went wrong while saving it".into() };
                sqlx::query("UPDATE connections SET last_sync_at = $2, last_messages = $3 WHERE id = $1")
                    .bind(c.id)
                    .bind(now)
                    .bind(json!([Message::simple("error.internal", text)]))
                    .execute(&self.db)
                    .await
            }
        };
        if let Err(e) = saved {
            tracing::warn!("Could not save how connection {} did: {e}", c.id);
        }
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
