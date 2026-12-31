//! Demo mode: the whole app over a second database (`<name>_demo`) that holds only
//! made-up data. With the demo cookie set, a signed-in request is answered by a copy
//! of the app that is connected to that database and to a pretend bank, so nothing
//! real (accounts, transactions, names) can show up on any page.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use chrono::{Datelike, NaiveDate, Utc};
use chrono_tz::Tz;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

use crate::auth::sessions::Session;
use crate::fake_simplefin::{self, FakeSimpleFin};
use crate::models::settings;
use crate::providers::ProviderError;
use crate::providers::http::{Http, Response as BankResponse};
use crate::state::AppState;
use crate::sync::policy::Trigger;
use crate::sync::runner::Runner;
use crate::web::core::{AppError, DEMO_COOKIE};

/// Days of made-up history.
pub const HISTORY_DAYS: i64 = 420;

/// The day the made-up data runs up to: last Sunday. Every copy of the app builds the
/// same data during a given week, whichever day it happens to build on.
pub fn data_date(today: NaiveDate) -> NaiveDate {
    today - chrono::Duration::days(i64::from(today.weekday().number_from_monday()))
}

/// The pretend bank's institutions under invented names (longest match first).
const NAMES: [(&str, &str); 17] = [
    ("Discover it Card", "Beacon Cash Card"),
    ("Capital One Venture Card", "Meridian Travel Card"),
    ("WEALTHFRONT", "HARBOR"),
    ("Wealthfront", "Harbor"),
    ("CHASE", "NORTHWIND"),
    ("Chase", "Northwind"),
    ("Marcus", "Summit"),
    ("DISCOVER", "BEACON"),
    ("Discover", "Beacon"),
    ("CAPONE", "MERIDIAN"),
    ("Capital One", "Meridian"),
    ("USBANK", "CEDAR"),
    ("U.S. Bank", "Cedar Bank"),
    ("RHCARD", "FINCH"),
    ("Robinhood", "Finch"),
    ("Fidelity", "Oakridge"),
    ("Vanguard", "Pinecrest"),
];

struct DemoBank(Tz);

#[async_trait::async_trait]
impl Http for DemoBank {
    async fn call(&self, method: &str, url: &str, headers: Vec<(String, String)>, body: Option<String>, timeout: Duration) -> Result<BankResponse, ProviderError> {
        let today = Utc::now().with_timezone(&self.0).date_naive();
        let bank = FakeSimpleFin::new(data_date(today), HISTORY_DAYS, self.0);
        let mut res = bank.call(method, url, headers, body, timeout).await?;
        for (from, to) in NAMES {
            res.body = res.body.replace(from, to);
        }
        Ok(res)
    }

    /// The demo's bank is made up, so "Sync now" isn't held to SimpleFIN's request limits.
    fn pretend(&self) -> bool {
        true
    }
}

pub struct Demo {
    real: PgPool,
    name: String,
    state: AppState,
    /// The `data_date` of the demo data in use.
    ready: tokio::sync::Mutex<Option<NaiveDate>>,
}

impl Demo {
    pub fn new(st: &AppState) -> Arc<Self> {
        let options = st.db.connect_options();
        // Postgres cuts names at 63 characters; keep room for the suffix.
        let base: String = options.get_database().unwrap_or("postgres").chars().take(58).collect();
        let name = format!("{base}_demo");
        // No cached statements: rebuilding the demo replaces the tables under them.
        let options = (*options).clone().database(&name).statement_cache_capacity(0);
        let mut cfg = (*st.cfg).clone();
        cfg.plaid_client_id = None;
        cfg.plaid_secret = None;
        // Only ever encrypts the pretend bank's password.
        cfg.encryption_key = Some(format!("{}=", "A".repeat(43)));
        let state = AppState {
            db: PgPoolOptions::new().max_connections(5).acquire_timeout(Duration::from_secs(15)).connect_lazy_with(options),
            http: Arc::new(DemoBank(cfg.tz)),
            cfg: Arc::new(cfg),
            webauthn: st.webauthn.clone(),
            keys: st.keys.clone(),
        };
        Arc::new(Demo { real: st.db.clone(), name, state, ready: Default::default() })
    }

    /// The app's state over the demo database.
    pub fn state(&self) -> AppState {
        self.state.clone()
    }

    /// Creates and fills the demo database if it's missing or old. It runs as its own
    /// task, so reloading the page while it builds doesn't leave it half done.
    pub async fn prepare(self: &Arc<Self>) -> anyhow::Result<()> {
        let demo = self.clone();
        // (spawn_blocking because sqlx's migrator can't be moved between threads.)
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || runtime.block_on(demo.build())).await??;
        self.carry_balances().await
    }

    /// The history ends last Sunday, but balances are reported as of today, so nothing
    /// in the demo looks out of date.
    async fn carry_balances(&self) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source)
             SELECT DISTINCT ON (account_id) account_id, $1, balance_cents, 'demo' FROM balance_snapshots
             ORDER BY account_id, as_of_date DESC
             ON CONFLICT DO NOTHING",
        )
        .bind(self.state.cfg.today())
        .execute(&self.state.db)
        .await?;
        Ok(())
    }

    async fn build(&self) -> anyhow::Result<()> {
        let date = data_date(self.state.cfg.today());
        let mut ready = self.ready.lock().await;
        if *ready == Some(date) {
            return Ok(());
        }
        // One builder at a time, even across several running copies of the app.
        let mut lock = self.real.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('lumaurel-demo'))").execute(&mut *lock).await?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)").bind(&self.name).fetch_one(&mut *lock).await?;
        if !exists {
            anyhow::ensure!(self.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "Unexpected database name");
            sqlx::query(&format!("CREATE DATABASE \"{}\"", self.name)).execute(&self.real).await.context("creating the demo database")?;
        }
        let db = &self.state.db;
        // Never wipe anything that isn't the demo database.
        let current: String = sqlx::query_scalar("SELECT current_database()::text").fetch_one(db).await?;
        anyhow::ensure!(current == self.name && current.ends_with("_demo"), "Not the demo database");
        // One transaction, so it's all one database session: migrations leave temporary
        // functions behind that must be cleared, and a failed rebuild changes nothing.
        let mut tx = db.begin().await?;
        sqlx::query("DISCARD TEMP").execute(&mut *tx).await?;
        let has_data: bool = sqlx::query_scalar("SELECT to_regclass('public.app_settings') IS NOT NULL").fetch_one(&mut *tx).await?;
        let built: Option<String> = if has_data {
            sqlx::query_scalar("SELECT value #>> '{}' FROM app_settings WHERE key = 'demo_built'").fetch_optional(&mut *tx).await?
        } else {
            None
        };
        let built = built.and_then(|d| d.parse::<NaiveDate>().ok()).filter(|&d| d == date);
        if built.is_none() {
            sqlx::query("DROP SCHEMA public CASCADE").execute(&mut *tx).await?;
            sqlx::query("CREATE SCHEMA public").execute(&mut *tx).await?;
        }
        // For kept data this only applies migrations added since it was built.
        let mut migrations = sqlx::migrate!("./migrations");
        migrations.set_locking(false);
        migrations.run(&mut *tx).await?;
        tx.commit().await?;
        if built.is_none() {
            self.fill(date).await?;
            sqlx::query("INSERT INTO app_settings (key, value) VALUES ('demo_built', to_jsonb($1::text))").bind(date.to_string()).execute(db).await?;
        }
        sample_rates(db).await?;
        sample_contributions(db, date).await?;
        lock.commit().await?;
        *ready = Some(date);
        Ok(())
    }

    async fn fill(&self, today: NaiveDate) -> anyhow::Result<()> {
        let (db, cfg, bank) = (&self.state.db, &self.state.cfg, &self.state.http);
        crate::sync::connections::connect_simplefin(db, cfg, bank.as_ref(), &fake_simplefin::setup_token()).await.map_err(anyhow::Error::msg)?;
        let runner = Runner::new(db.clone(), cfg.clone(), bank.clone());
        runner.run(Trigger::Manual).await?;
        // Only while history is still downloading: a backfill started afresh re-reads
        // recent days without pending charges, which would remove them.
        for _ in 0..3 {
            let running: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM app_settings WHERE key LIKE 'backfill:%' AND value ->> 'status' = 'running')").fetch_one(db).await?;
            if !running {
                break;
            }
            runner.run(Trigger::Backfill).await?;
        }
        // Accounts entered by hand: a student loan and an HSA.
        for (institution, name, kind, balance) in [("Lakeside Servicing", "Student Loan", "loan", -1_284_000_i64), ("Juniper Health", "Health Savings", "hsa", 412_550)] {
            sqlx::query(
                "WITH a AS (INSERT INTO accounts (source_account_id, institution, source_name, account_type, is_manual)
                     VALUES ($2, $1, $2, $3, true) RETURNING id)
                 INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) SELECT id, $5, $4, 'manual' FROM a",
            )
            .bind(institution)
            .bind(name)
            .bind(kind)
            .bind(balance)
            .bind(today)
            .execute(db)
            .await?;
        }
        sample_extras(db, today).await?;
        sqlx::query(
            "INSERT INTO budgets (category_id, effective_from, monthly_limit_cents)
             SELECT c.id, date_trunc('month', $1::date - interval '11 months')::date, v.cents
             FROM (VALUES ('groceries', 60000::bigint), ('dining', 30000), ('shopping', 40000)) AS v(key, cents) JOIN categories c ON c.key = v.key",
        )
        .bind(today)
        .execute(db)
        .await?;
        let mut tx = db.begin().await?;
        crate::income::sources::refresh(&mut tx, today).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// What the made-up cards give back, for the Cards page: base, then percent, category, only at, up to.
async fn sample_rates(db: &PgPool) -> sqlx::Result<()> {
    type Line = (f64, &'static str, &'static str, &'static str);
    let cards: [(&str, f64, &[Line]); 4] = [
        ("Beacon", 1.0, &[(5.0, "groceries", "", "$1,500 a quarter"), (3.0, "subscriptions", "", "")]),
        ("Meridian", 1.0, &[(3.0, "dining", "", ""), (3.0, "travel", "", ""), (5.0, "travel", "Meridian Travel", "")]),
        ("Cedar", 1.0, &[(4.0, "transportation", "", ""), (3.0, "entertainment", "", "")]),
        ("Finch", 2.0, &[]),
    ];
    let ids: std::collections::HashMap<String, i64> = sqlx::query_as("SELECT key, id FROM categories WHERE key IS NOT NULL").fetch_all(db).await?.into_iter().collect();
    for (name, base, lines) in cards {
        let rates: Vec<_> = lines
            .iter()
            .filter_map(|(rate, key, at, limit)| Some(serde_json::json!({ "rate": rate, "category_ids": [ids.get(*key)?], "at": at, "limit": limit, "from": null, "until": null })))
            .collect();
        sqlx::query("UPDATE accounts SET card_rewards = $2 WHERE account_type = 'credit_card' AND card_rewards IS NULL AND source_name LIKE $1 || '%'")
            .bind(name)
            .bind(serde_json::json!({ "preset": null, "point_cents": 1.0, "base": base, "rates": rates }))
            .execute(db)
            .await?;
    }
    Ok(())
}

/// What went into the made-up 401(k), IRAs and HSA this year: the bank data has none, so they're typed in.
async fn sample_contributions(db: &PgPool, today: NaiveDate) -> sqlx::Result<()> {
    let year = chrono::Datelike::year(&today) as i16;
    let part = |yearly: i64| yearly * i64::from(chrono::Datelike::month(&today)) / 12 / 5_000 * 5_000;
    for (name, kind, cents) in [("Oakridge Roth IRA", "roth", part(420_000)), ("Finch Traditional IRA", "traditional", part(150_000)), ("Health Savings", "hsa", part(312_000)), ("Pinecrest 401(k)", "k401", part(1_440_000))] {
        // One at a time: a demo built before there was a sort of account gets that one.
        if sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM contribution_totals WHERE year = $1 AND kind = $2)").bind(year).bind(kind).fetch_one(db).await? {
            continue;
        }
        sqlx::query(
            "INSERT INTO contribution_totals (account_id, name, kind, year, cents, as_of)
             VALUES ((SELECT id FROM accounts WHERE account_type IN ('hsa', 'retirement') AND source_name = $1 LIMIT 1), $1, $2, $3, $4, $5)",
        )
        .bind(name)
        .bind(kind)
        .bind(year)
        .bind(cents)
        .bind(today)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Locks a session that's in demo mode when a passkey is needed to leave it: one that signed in again with demo mode
/// still on, or was in it before the setting was turned on elsewhere. True if it's locked now.
/// Requests sent just before a passkey let it out don't lock it again.
pub async fn lock_if_required(db: &PgPool, session: &str) -> sqlx::Result<bool> {
    let r = sqlx::query(
        "UPDATE owner_sessions SET demo_locked = true
         WHERE id = $1 AND (demo_left_at IS NULL OR demo_left_at < now() - interval '1 minute')
           AND EXISTS (SELECT 1 FROM app_settings WHERE key = 'demo_requires_passkey' AND value = 'true'::jsonb)",
    )
    .bind(session)
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Sends a signed-in request to the demo copy of the app when the demo cookie is set.
pub async fn switch(State((demo, app)): State<(Arc<Demo>, Router)>, req: Request, next: Next) -> Response {
    let cookie_on = CookieJar::from_headers(req.headers()).get(DEMO_COOKIE).is_some_and(|c| c.value() == "1");
    // A locked session is in demo whatever its cookie says: only a passkey gets it out.
    let locked = match req.extensions().get::<Session>() {
        Some(s) if s.demo_locked => true,
        Some(s) if cookie_on => match lock_if_required(&demo.real, &s.id).await {
            Ok(locked) => locked,
            Err(e) => return AppError::from(e).into_response(),
        },
        _ => false,
    };
    // These decide whether you're in demo, so they always talk to the real app.
    if req.uri().path().starts_with("/api/v1/demo/") {
        return next.run(req).await;
    }
    if !cookie_on && !locked {
        return next.run(req).await;
    }
    // Sign-in settings belong to the real app; in the demo they'd only mislead.
    if req.uri().path().starts_with("/settings/security") {
        return locked_page("Security", "Turn off demo mode to manage sign-in", req.method() != axum::http::Method::GET);
    }
    // While locked in, anything that touches accounts, banks, files or sign-in is off limits too,
    // whatever the person at the keyboard tries.
    if locked && let Some(what) = locked_area(req.uri().path()) {
        let api = req.method() != axum::http::Method::GET || req.uri().path().starts_with("/api/");
        return locked_page(what, "This is locked while demo mode is on. Turn off demo mode with your passkey to use it", api);
    }
    if let Err(e) = demo.prepare().await {
        return AppError::from(e).into_response();
    }
    // A fresh request, so the demo app matches the route again from scratch.
    let (parts, body) = req.into_parts();
    let mut fresh = Request::new(Body::new(body));
    *fresh.method_mut() = parts.method;
    *fresh.uri_mut() = parts.uri;
    *fresh.headers_mut() = parts.headers;
    if let Some(s) = parts.extensions.get::<Session>() {
        fresh.extensions_mut().insert(s.clone());
    }
    if let Some(a) = parts.extensions.get::<ConnectInfo<SocketAddr>>() {
        fresh.extensions_mut().insert(*a);
    }
    let mut reply = app.oneshot(fresh).await.into_response();
    if locked && !cookie_on {
        // Put the screen back in step with the server.
        let c = format!("{DEMO_COOKIE}=1; Path=/; Max-Age=31536000; SameSite=Lax");
        if let Ok(v) = axum::http::HeaderValue::from_str(&c) {
            reply.headers_mut().append(axum::http::header::SET_COOKIE, v);
        }
    }
    reply
}

const SAMPLE: &str = "sample_data";

/// `lumaurel demo-data` was loaded into this database, so every page says so. Restoring a backup of your own clears it.
pub async fn mark_sample(db: &PgPool) -> sqlx::Result<()> {
    settings::set(&mut *db.acquire().await?, SAMPLE, &serde_json::json!(true)).await
}

pub async fn is_sample(db: &mut sqlx::PgConnection) -> sqlx::Result<bool> {
    Ok(settings::get(db, SAMPLE).await?.is_some_and(|v| v == true))
}

/// Sample trips, recurring bills, renamed merchants and rules, so every screen
/// has something in it. Safe to run more than once.
pub async fn sample_extras(db: &sqlx::PgPool, today: chrono::NaiveDate) -> anyhow::Result<()> {
    use chrono::Duration;
    let mut tx = db.begin().await?;
    for ((name, month, day, length), (note, like)) in fake_simplefin::TRIPS.into_iter().zip([
        ("Flew in Friday, BBQ every day.", "(DELTA AIR LINES 0062|HOTEL ZAZA|LYFT|FRANKLIN|ROSE ROOM|SOUTH CONGRESS)"),
        ("", "(JETBLUE|MTA\\*NYCT|JOE'S PIZZA|MET MUSEUM|KATZ)"),
    ]) {
        let start = fake_simplefin::trip_start(today, month, day, length);
        let end = start + Duration::days(length);
        let id: i64 = match sqlx::query_scalar::<_, i64>("SELECT id FROM trips WHERE name = $1").bind(name).fetch_optional(&mut *tx).await? {
            Some(id) => id,
            None => {
                sqlx::query_scalar("INSERT INTO trips (name, start_date, end_date, note) VALUES ($1, $2, $3, NULLIF($4, '')) RETURNING id")
                    .bind(name)
                    .bind(start)
                    .bind(end)
                    .bind(note)
                    .fetch_one(&mut *tx)
                    .await?
            }
        };
        sqlx::query("UPDATE transactions SET trip_id = $1 WHERE trip_id IS NULL AND description_raw ~ $2 AND posted_date BETWEEN $3 AND $4")
            .bind(id)
            .bind(like)
            .bind(start - Duration::days(1))
            .bind(end + Duration::days(1))
            .execute(&mut *tx)
            .await?;
    }
    // Your own names for a few merchants.
    for (desc, alias) in [("VERIZON WIRELESS", "Phone bill"), ("ACME CORP PAYROLL", "Paycheck · Acme"), ("RENT PAYMENT ZELLE", "Rent")] {
        sqlx::query(
            "INSERT INTO payee_aliases (payee_normalized, display_name)
             SELECT payee_normalized, $2 FROM transactions WHERE description_raw LIKE $1 || '%' AND payee_normalized <> '' LIMIT 1
             ON CONFLICT DO NOTHING",
        )
        .bind(desc)
        .bind(alias)
        .execute(&mut *tx)
        .await?;
    }
    // Bills you've confirmed. Con Edison is left as a suggestion to try out.
    for (desc, name, cadence, key) in [
        ("RENT PAYMENT ZELLE", "Rent", "monthly", "housing"),
        ("ACME CORP PAYROLL", "Paycheck · Acme", "semimonthly", "paycheck"),
        ("VERIZON WIRELESS", "Phone bill", "monthly", "housing"),
    ] {
        sqlx::query(
            "INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, category_id)
             SELECT $2, t.payee_normalized, t.amount_cents, $3, t.posted_date, (SELECT id FROM categories WHERE key = $4)
             FROM transactions t WHERE t.description_raw LIKE $1 || '%' AND t.payee_normalized <> '' ORDER BY t.posted_date DESC LIMIT 1
             ON CONFLICT DO NOTHING",
        )
        .bind(desc)
        .bind(name)
        .bind(cadence)
        .bind(key)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO recurring (name, amount_cents, cadence, next_date, category_id)
         SELECT 'Car insurance', -64_800, 'quarterly', $1, (SELECT id FROM categories WHERE key = 'transportation')
         WHERE NOT EXISTS (SELECT 1 FROM recurring WHERE name = 'Car insurance')",
    )
    .bind(today + Duration::days(9))
    .execute(&mut *tx)
    .await?;
    for (pattern, key) in [("LYFT", "transportation"), ("JETBLUE", "travel"), ("HOTEL", "travel"), ("MET MUSEUM", "entertainment")] {
        sqlx::query(
            "INSERT INTO category_rules (field, match, pattern, set_category_id)
             SELECT 'description', 'contains', $1, id FROM categories WHERE key = $2
               AND NOT EXISTS (SELECT 1 FROM category_rules WHERE pattern = $1)",
        )
        .bind(pattern)
        .bind(key)
        .execute(&mut *tx)
        .await?;
    }
    crate::categorize::classifier::classify_range(&mut tx, None, None).await?;
    demo_history(&mut tx, today).await?;
    tx.commit().await?;
    Ok(())
}

/// A year of daily balances, so charts and sparklines have a shape (a real
/// connection builds this up one sync at a time). Investments drift upward with
/// day-to-day noise; cash and cards are worked back from their transactions.
async fn demo_history(tx: &mut sqlx::PgConnection, today: chrono::NaiveDate) -> anyhow::Result<()> {
    use chrono::Duration;
    let accounts: Vec<(uuid::Uuid, String, i64)> = sqlx::query_as(
        "SELECT a.id, a.account_type, b.balance_cents FROM accounts a
         JOIN LATERAL (SELECT balance_cents FROM balance_snapshots WHERE account_id = a.id ORDER BY as_of_date DESC LIMIT 1) b ON true
         WHERE (SELECT count(*) FROM balance_snapshots WHERE account_id = a.id) < 30",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 20_001) as f64 / 10_000.0 - 1.0
    };
    for (id, kind, now) in accounts {
        let flows: std::collections::HashMap<chrono::NaiveDate, i64> = sqlx::query_as::<_, (chrono::NaiveDate, i64)>(
            "SELECT posted_date, sum(amount_cents)::bigint FROM transactions WHERE account_id = $1 AND NOT pending GROUP BY 1",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        let investing = matches!(kind.as_str(), "brokerage" | "retirement" | "hsa");
        let (mut dates, mut values) = (vec![], vec![]);
        let mut v = now as f64;
        for i in 1..=365 {
            let d = today - Duration::days(i);
            if investing {
                // About +12% a year, ±1% a day.
                v /= 1.0 + 0.00045 + 0.01 * noise();
            } else {
                v -= *flows.get(&(d + Duration::days(1))).unwrap_or(&0) as f64;
            }
            dates.push(d);
            values.push(v.round() as i64);
        }
        sqlx::query(
            "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source)
             SELECT $1, d, c, 'demo' FROM unnest($2::date[], $3::bigint[]) AS x(d, c) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(&dates)
        .bind(&values)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Parts of the app that stay shut while demo mode is locked on.
pub fn locked_area(path: &str) -> Option<&'static str> {
    const AREAS: [(&str, &str); 7] = [
        ("/settings/connections", "Connections"),
        ("/settings/coverage", "Connections"),
        ("/settings/import", "Import Data"),
        ("/settings/export", "Export Data"),
        ("/plaid-oauth", "Connections"),
        ("/sync", "Sync"),
        ("/api/v1/sync", "Sync"),
    ];
    AREAS.iter().find(|(p, _)| path == *p || path.starts_with(&format!("{p}/"))).map(|(_, what)| *what)
}

fn locked_page(title: &str, message: &str, api: bool) -> Response {
    if api {
        return (axum::http::StatusCode::FORBIDDEN, axum::Json(serde_json::json!({ "error": message }))).into_response();
    }
    axum::response::Html(format!(
        r#"<!DOCTYPE html><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title} · Lumaurel</title><link rel="stylesheet" href="/app.css"><main class="auth"><div class="card"><h1>{title}</h1><p class="muted">{message}</p><p><a href="/app/">Back</a></p></div></main>"#
    ))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_bank_is_not_rationed_like_simplefin() {
        assert!(DemoBank(chrono_tz::UTC).pretend());
        assert!(!FakeSimpleFin::new(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), 10, chrono_tz::UTC).pretend(), "tests of the limits use the plain fake");
    }

    #[test]
    fn demo_data_is_the_same_all_week() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        // Monday the 14th to Sunday the 20th all show data up to Sunday the 13th.
        assert!((14..=20).all(|d| data_date(day(d)) == day(13)));
        assert_eq!(data_date(day(21)), day(20));
    }
}
