//! SimpleFIN and Plaid side by side: each source syncs on its own, under its own limits, and
//! neither a slow, failing, cooling-down or interrupted one holds the other back.
//! Runs against the local Docker Postgres like tests/app.rs (one fresh database per test).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{Duration as Days, NaiveDate};
use http_body_util::BodyExt;
use lumaurel::auth::sessions;
use lumaurel::config::Config;
use lumaurel::fake_simplefin::{self, FakeSimpleFin};
use lumaurel::providers::http::{Http, Response};
use lumaurel::providers::{ErrorKind, ProviderError};
use lumaurel::state::AppState;
use lumaurel::sync::policy::Trigger;
use lumaurel::sync::runner::{self, RunResult, Runner};
use lumaurel::web;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:3000";

// ---- Fake banks ------------------------------------------------------------------

/// Dials for one fake source.
#[derive(Default)]
struct Knobs {
    /// Data fetches answered (SimpleFIN /accounts, Plaid /accounts/get).
    fetches: AtomicUsize,
    /// Answer every request with this HTTP status (0: the network fails).
    fail: Mutex<Option<u16>>,
    /// Stop failing after this many more fetches (0: keep failing).
    fail_for: AtomicUsize,
    /// From this fetch on (1-based; 0 = never), wait until `release` is set.
    hang_from: AtomicUsize,
    release: AtomicBool,
    /// From this fetch on (1-based; 0 = never), the network fails.
    fail_from: AtomicUsize,
    /// A request is waiting on `hang_from` right now.
    hanging: AtomicBool,
    /// Don't answer until the other source has been asked something (proves they run side by side).
    wait_for_other: AtomicBool,
}

impl Knobs {
    fn fail(&self, status: Option<u16>) {
        *self.fail.lock().unwrap() = status;
    }
    fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
    /// What every request goes through before it is answered. Err(status) to fail it.
    async fn gate(&self, other: &Knobs, counts: bool) -> Result<(), u16> {
        let n = if counts { self.fetches.fetch_add(1, Ordering::SeqCst) + 1 } else { 0 };
        let from = self.hang_from.load(Ordering::SeqCst);
        if counts && from > 0 && n >= from {
            self.hanging.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.hanging.store(false, Ordering::SeqCst);
        }
        if self.wait_for_other.load(Ordering::SeqCst) {
            let mut waited = 0;
            while other.fetches() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                waited += 1;
                if waited > 500 {
                    return Err(500);
                }
            }
        }
        let fail_from = self.fail_from.load(Ordering::SeqCst);
        if counts && fail_from > 0 && n >= fail_from {
            return Err(0);
        }
        let mut fail = self.fail.lock().unwrap();
        match *fail {
            Some(s) => {
                if counts && self.fail_for.load(Ordering::SeqCst) > 0 && self.fail_for.fetch_sub(1, Ordering::SeqCst) == 1 {
                    *fail = None;
                }
                Err(s)
            }
            None => Ok(()),
        }
    }
}

/// SimpleFIN (the usual fake bank) and a small Plaid behind one `Http`.
struct Banks {
    today: NaiveDate,
    simplefin: FakeSimpleFin,
    sf: Knobs,
    plaid: Knobs,
    /// Plaid endpoints that answer with this error code instead.
    refuse: Mutex<Vec<(&'static str, &'static str)>>,
}

impl Banks {
    fn new(cfg: &Config) -> Self {
        Banks { today: cfg.today(), simplefin: FakeSimpleFin::new(cfg.today(), 400, cfg.tz), sf: Knobs::default(), plaid: Knobs::default(), refuse: Mutex::default() }
    }

    fn plaid_reply(&self, path: &str, body: &Value) -> Value {
        let item = body["access_token"].as_str().unwrap_or("").trim_start_matches("access-").to_string();
        let checking = format!("pc-{item}");
        let broker = format!("pi-{item}");
        match path {
            "/item/public_token/exchange" => {
                let t = body["public_token"].as_str().unwrap_or("");
                json!({ "access_token": format!("access-{t}"), "item_id": t })
            }
            "/item/remove" => json!({}),
            "/accounts/get" => json!({ "accounts": [
                { "account_id": checking, "type": "depository", "subtype": "checking", "name": format!("{item} Everyday"), "mask": "9876",
                  "balances": { "current": 1234.56, "available": 1200.0, "iso_currency_code": "USD" } },
                { "account_id": broker, "type": "investment", "subtype": "brokerage", "name": format!("{item} Investing"), "mask": "5555",
                  "balances": { "current": 5000.0, "iso_currency_code": "USD" } },
            ]}),
            "/transactions/get" => {
                let day = |k: &str| NaiveDate::parse_from_str(body[k].as_str().unwrap_or(""), "%Y-%m-%d").unwrap();
                let (start, end) = (day("start_date"), day("end_date"));
                // A coffee every four days for two years.
                let all: Vec<Value> = (0..730)
                    .step_by(4)
                    .map(|n| self.today - Days::days(n))
                    .filter(|d| *d >= start && *d <= end)
                    .map(|d| json!({ "transaction_id": format!("pt-{item}-{d}"), "account_id": checking, "date": d.to_string(),
                                     "amount": 4.5, "name": "PLAID COFFEE", "pending": false }))
                    .collect();
                let offset = body["options"]["offset"].as_u64().unwrap_or(0) as usize;
                let count = body["options"]["count"].as_u64().unwrap_or(100) as usize;
                let page: Vec<Value> = all.iter().skip(offset).take(count).cloned().collect();
                json!({ "transactions": page, "total_transactions": all.len() })
            }
            "/investments/transactions/get" => json!({ "investment_transactions": [], "securities": [], "total_investment_transactions": 0 }),
            "/investments/holdings/get" => json!({
                "holdings": [{ "account_id": broker, "security_id": "S1", "quantity": 10.0, "institution_value": 5000.0, "institution_price": 500.0, "cost_basis": 4000.0, "iso_currency_code": "USD" }],
                "securities": [{ "security_id": "S1", "ticker_symbol": "VTI", "name": "Vanguard Total Stock Market ETF" }],
            }),
            _ => json!({ "error_code": "NOT_FOUND", "error_message": format!("no such endpoint {path}") }),
        }
    }
}

#[async_trait::async_trait]
impl Http for Banks {
    async fn call(&self, method: &str, url: &str, headers: Vec<(String, String)>, body: Option<String>, timeout: Duration) -> Result<Response, ProviderError> {
        if let Some(path) = url.strip_prefix("https://sandbox.plaid.com") {
            let fetch = path == "/accounts/get";
            if let Err(status) = self.plaid.gate(&self.sf, fetch).await {
                let code = match status {
                    429 => "RATE_LIMIT_EXCEEDED",
                    400 => "ITEM_LOGIN_REQUIRED",
                    _ => "INTERNAL_SERVER_ERROR",
                };
                if status == 0 {
                    return Err(ProviderError::new("timed out", ErrorKind::Network));
                }
                return Ok(Response { status, body: json!({ "error_code": code, "error_message": format!("Plaid said {code}") }).to_string() });
            }
            if let Some((_, code)) = self.refuse.lock().unwrap().iter().find(|(p, _)| *p == path) {
                return Ok(Response { status: 400, body: json!({ "error_code": code, "error_message": code }).to_string() });
            }
            let body: Value = serde_json::from_str(body.as_deref().unwrap_or("{}")).unwrap_or(json!({}));
            return Ok(Response { status: 200, body: self.plaid_reply(path, &body).to_string() });
        }
        let fetch = method == "GET" && url.contains("/accounts");
        if let Err(status) = self.sf.gate(&self.plaid, fetch).await {
            if status == 0 {
                return Err(ProviderError::new("timed out", ErrorKind::Network));
            }
            return Ok(Response { status, body: String::new() });
        }
        self.simplefin.call(method, url, headers, body, timeout).await
    }
}

// ---- App helpers (copied from tests/app.rs, trimmed) -----------------------------

struct App {
    router: Router,
    state: AppState,
    banks: Arc<Banks>,
    cookie: Option<String>,
}

struct Reply {
    status: StatusCode,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

fn plaid_config() -> Config {
    let mut cfg = Config::for_tests();
    cfg.plaid_client_id = Some("test-client".into());
    cfg.plaid_secret = Some("test-secret".into());
    cfg
}

async fn app(db: PgPool) -> App {
    let cfg = plaid_config();
    let banks = Arc::new(Banks::new(&cfg));
    let state = AppState::new(db, cfg, banks.clone()).unwrap();
    let mut a = App { router: web::router(state.clone(), "static"), state, banks, cookie: None };
    let mut conn = a.state.db.acquire().await.unwrap();
    let token = sessions::start(&mut conn, &a.state.keys.sessions, Some("test"), false, false, None).await.unwrap();
    a.cookie = Some(format!("lumaurel_session={token}"));
    a
}

impl App {
    fn runner(&self) -> Runner {
        Runner::new(self.state.db.clone(), self.state.cfg.clone(), self.banks.clone())
    }

    async fn simplefin(&self) -> Uuid {
        lumaurel::sync::connections::connect_simplefin(&self.state.db, &self.state.cfg, self.banks.as_ref(), &fake_simplefin::setup_token()).await.unwrap()
    }

    async fn plaid(&self, institution: &str) -> Uuid {
        lumaurel::sync::connections::connect_plaid(&self.state.db, &self.state.cfg, self.banks.as_ref(), institution, institution).await.unwrap()
    }

    async fn send(&self, req: Request<Body>) -> Reply {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
        Reply { status, body }
    }

    fn post(&self, uri: &str) -> axum::http::request::Builder {
        Request::builder().method("POST").uri(uri).header(header::COOKIE, self.cookie.clone().unwrap()).header(header::ORIGIN, ORIGIN)
    }

    async fn post_form(&self, uri: &str, pairs: &[(&str, &str)]) -> Reply {
        let body = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        self.send(self.post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(body)).unwrap()).await
    }

    fn sync_request(&self) -> Request<Body> {
        self.post("/sync").header(header::ACCEPT, "application/json").body(Body::empty()).unwrap()
    }

    async fn scalar<T>(&self, sql: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        sqlx::query_scalar(sql).fetch_one(&self.state.db).await.unwrap()
    }

    /// Requests counted against one connection's budget.
    async fn requests(&self, id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM provider_requests WHERE connection_id = $1").bind(id).fetch_one(&self.state.db).await.unwrap()
    }

    async fn conn_row(&self, id: Uuid) -> (Option<chrono::DateTime<chrono::Utc>>, Value, Option<chrono::DateTime<chrono::Utc>>) {
        sqlx::query_as("SELECT last_success_at, last_messages, backoff_until FROM connections WHERE id = $1").bind(id).fetch_one(&self.state.db).await.unwrap()
    }

    async fn backfill(&self, id: Uuid) -> Value {
        sqlx::query_scalar("SELECT value FROM app_settings WHERE key = $1").bind(format!("backfill:{id}")).fetch_one(&self.state.db).await.unwrap()
    }

    /// Moves a connection's requests into the past, as if it was last fetched `mins` minutes ago.
    async fn age_requests(&self, id: Uuid, mins: i64) {
        sqlx::query("UPDATE provider_requests SET requested_at = now() - make_interval(mins => $2::int) WHERE connection_id = $1")
            .bind(id)
            .bind(mins as i32)
            .execute(&self.state.db)
            .await
            .unwrap();
    }

    async fn claims(&self) -> i64 {
        self.scalar("SELECT count(*) FROM app_settings WHERE key LIKE 'sync_claim:%'").await
    }
}

fn source(r: &RunResult, id: Uuid) -> &runner::SourceResult {
    r.sources.iter().find(|s| s.connection_id == id).unwrap_or_else(|| panic!("{id} not in {r:?}"))
}

async fn until(what: &str, mut check: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

// ---- Who has what ----------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn a_simplefin_only_user_syncs_from_the_button(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let r = a.send(a.sync_request()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "ok", "{}", r.body);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 10);
    assert!(a.requests(sf).await > 1, "the first sync also downloads history");
    assert_eq!(a.banks.plaid.fetches(), 0);
    assert_eq!(a.claims().await, 0, "nothing is left claimed");
    // Straight away again: SimpleFIN's 15-minute wait, named.
    let r = a.send(a.sync_request()).await;
    assert_eq!(r.json()["status"], "skipped");
    assert_eq!(r.json()["message"], "SimpleFIN is already up to date. Try again in 1 minute");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_plaid_only_user_gets_transactions_holdings_and_history(db: PgPool) {
    let a = app(db).await;
    let chase = a.plaid("Chase").await;
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    assert_eq!(source(&r, chase).status, "ok");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 2);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM holding_snapshots").await, 1);
    // A year arrived: the routine window plus the history download.
    let oldest: NaiveDate = a.scalar("SELECT min(posted_date) FROM transactions").await;
    assert!(oldest <= a.banks.today - Days::days(360), "{oldest}");
    assert_eq!(a.backfill(chase).await["status"], "done");
    assert_eq!(a.banks.sf.fetches(), 0);
    // Plaid's wait is two minutes, not SimpleFIN's fifteen.
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.note.as_deref(), Some("Plaid is already up to date. Try again in 1 minute"));
    a.age_requests(chase, 3).await;
    assert_eq!(a.runner().run(Trigger::Manual).await.unwrap().status, "ok");
}

#[sqlx::test(migrations = "./migrations")]
async fn with_no_connections_or_only_manual_accounts_a_sync_says_so_and_changes_nothing(db: PgPool) {
    let a = app(db).await;
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!((r.status.as_str(), r.note.as_deref()), ("skipped", Some("No data source connected yet")));
    sqlx::query(
        "WITH m AS (INSERT INTO accounts (source_account_id, institution, source_name, account_type, is_manual) VALUES ('m1', 'Credit Union', 'Savings', 'savings', true) RETURNING id)
         INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) SELECT id, current_date, 50000, 'manual' FROM m",
    )
    .execute(&a.state.db)
    .await
    .unwrap();
    let r = a.send(a.sync_request()).await;
    assert_eq!(r.json()["status"], "skipped", "{}", r.body);
    assert_eq!(r.json()["message"], "No data source connected yet");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM balance_snapshots").await, 1);
    assert_eq!(a.scalar::<Option<Uuid>>("SELECT connection_id FROM accounts").await, None);
    assert_eq!((a.banks.sf.fetches(), a.banks.plaid.fetches()), (0, 0));
}

#[sqlx::test(migrations = "./migrations")]
async fn both_sources_sync_and_each_waits_only_for_itself(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    assert_eq!((source(&r, sf).status, source(&r, chase).status), ("ok", "ok"));
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 12, "both sources' accounts");
    assert_eq!(source(&r, sf).requests, a.requests(sf).await);
    assert_eq!(source(&r, chase).requests, a.requests(chase).await);

    // Right after connecting, asking again is fine (banks are still being added); after that each names its own wait.
    sqlx::query("UPDATE connections SET created_at = created_at - interval '2 hours'").execute(&a.state.db).await.unwrap();
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "skipped");
    assert_eq!(r.note.as_deref(), Some("SimpleFIN is already up to date. Try again in 15 minutes. Plaid is already up to date. Try again in 2 minutes"));

    // Three minutes on: Plaid syncs, SimpleFIN still waits, and the run is a success that says only SimpleFIN waited.
    a.age_requests(chase, 3).await;
    a.age_requests(sf, 3).await;
    let (sf_before, sf_fetches) = (a.requests(sf).await, a.banks.sf.fetches());
    let (plaid_ok_before, _, _) = a.conn_row(chase).await;
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    assert_eq!(source(&r, chase).status, "ok");
    assert_eq!(source(&r, sf).status, "cooldown");
    assert_eq!(r.note.as_deref(), Some("SimpleFIN is already up to date. Try again in 12 minutes"));
    assert!(a.conn_row(chase).await.0 > plaid_ok_before, "Plaid's last success moved on");
    assert_eq!((a.requests(sf).await, a.banks.sf.fetches()), (sf_before, sf_fetches), "SimpleFIN spent nothing");
}

// ---- At the same time ------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn connections_are_fetched_side_by_side(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    // SimpleFIN (first in line) won't answer until Plaid has been asked: one after the other, it would fail.
    a.banks.sf.wait_for_other.store(true, Ordering::SeqCst);
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    assert_eq!((source(&r, sf).status, source(&r, chase).status), ("ok", "ok"));
}

#[sqlx::test(migrations = "./migrations")]
async fn two_runs_for_different_sources_both_go_ahead(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    // A SimpleFIN history download that is slow, and a Plaid one alongside it.
    a.banks.sf.hang_from.store(2, Ordering::SeqCst);
    let slow = tokio::spawn({
        let r = a.runner();
        async move { r.run_only(Trigger::Backfill, Some(&[sf])).await.unwrap() }
    });
    until("SimpleFIN to be busy", async || a.banks.sf.hanging.load(Ordering::SeqCst)).await;
    let plaid = a.runner().run_only(Trigger::Backfill, Some(&[chase])).await.unwrap();
    assert_eq!(plaid.status, "ok", "Plaid isn't told another sync is running: {plaid:?}");
    a.banks.sf.release.store(true, Ordering::SeqCst);
    let simple = slow.await.unwrap();
    assert_eq!(simple.status, "ok", "{simple:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_same_connection_is_never_synced_twice_at_once(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.banks.sf.hang_from.store(1, Ordering::SeqCst);
    // Two tabs press Sync at once.
    let first = tokio::spawn({
        let (router, req) = (a.router.clone(), a.sync_request());
        async move { router.oneshot(req).await.unwrap().status() }
    });
    until("the first sync to reach SimpleFIN", async || a.banks.sf.hanging.load(Ordering::SeqCst)).await;
    until("the first sync to be done with Plaid", async || a.claims().await == 1).await;
    let second = a.send(a.sync_request()).await;
    // Plaid was already done by the first tab (fetched side by side); SimpleFIN is still busy with it.
    assert_eq!(second.json()["status"], "skipped", "{}", second.body);
    assert_eq!(second.json()["message"], "SimpleFIN is already syncing. Plaid is already up to date. Try again in 1 minute", "{}", second.body);
    // The daily job fires meanwhile: it leaves SimpleFIN to the run that has it and still syncs Plaid.
    let cron = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!((source(&cron, sf).status, source(&cron, chase).status), ("busy", "ok"), "{cron:?}");
    assert_eq!(cron.status, "ok");
    // Asked for SimpleFIN alone, it's plainly already running.
    let only = a.runner().run_only(Trigger::Manual, Some(&[sf])).await.unwrap();
    assert_eq!((only.status.as_str(), only.note.as_deref()), ("skipped", Some("Another sync is already running")));
    a.banks.sf.release.store(true, Ordering::SeqCst);
    assert_eq!(first.await.unwrap(), StatusCode::OK);
    assert_eq!(a.banks.sf.fetches() as i64, a.requests(sf).await, "every SimpleFIN request came from the one run");
    assert_eq!(a.claims().await, 0);
}

// ---- One source in trouble ------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn simplefin_out_of_requests_does_not_hold_back_plaid(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    sqlx::query("INSERT INTO provider_requests (connection_id, requested_at, endpoint) SELECT $1, now() - interval '20 hours' + i * interval '1 minute', 'accounts' FROM generate_series(0, 15) i")
        .bind(sf)
        .execute(&a.state.db)
        .await
        .unwrap();
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!(source(&r, chase).status, "ok");
    assert_eq!(source(&r, sf).status, "out_of_requests");
    assert_eq!(r.status, "partial", "SimpleFIN's data is behind");
    assert_eq!(r.note.as_deref(), Some("Used 16 of 16 SimpleFIN requests in the last 24 hours. Try again in 4 hours"));
    assert_eq!(a.banks.sf.fetches(), 0);
    assert!(a.conn_row(chase).await.0.is_some());
    // Plaid's own budget is separate (and far larger): its requests don't count toward SimpleFIN's.
    assert!(a.requests(chase).await > 0 && a.requests(sf).await == 16);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_rate_limited_or_failing_simplefin_leaves_plaid_alone(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.runner().run(Trigger::Cron).await.unwrap();

    // SimpleFIN says slow down: it pauses for a day, Plaid carries on.
    a.banks.sf.fail(Some(429));
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!((source(&r, sf).status, source(&r, chase).status, r.status.as_str()), ("error", "ok", "partial"), "{r:?}");
    let (_, sf_msgs, sf_backoff) = a.conn_row(sf).await;
    assert!(sf_backoff.unwrap() > chrono::Utc::now() + Days::hours(23));
    assert_eq!(sf_msgs[0]["code"], "error.rate_limit");
    let (_, plaid_msgs, plaid_backoff) = a.conn_row(chase).await;
    assert!(plaid_backoff.is_none() && !plaid_msgs.to_string().contains("error."), "{plaid_msgs}");

    // The next scheduled sync skips SimpleFIN, names it, and still fetches Plaid.
    let fetched = a.banks.sf.fetches();
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!((source(&r, sf).status, source(&r, chase).status), ("slowed_down", "ok"));
    assert!(r.note.as_deref().unwrap().starts_with("SimpleFIN asked us to slow down"), "{r:?}");
    assert_eq!(a.banks.sf.fetches(), fetched);

    // SimpleFIN down altogether (timeouts): its error is its own; Plaid's last success and notes are untouched by it.
    sqlx::query("UPDATE connections SET backoff_until = NULL").execute(&a.state.db).await.unwrap();
    a.banks.sf.fail(Some(0));
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!(r.status, "partial");
    assert_eq!(r.errors, vec!["SimpleFIN didn't answer".to_string()]);
    assert!(!a.conn_row(chase).await.1.to_string().contains("error."));
    // A Plaid-only run leaves SimpleFIN's message as it was.
    let before = a.conn_row(sf).await;
    a.runner().run_only(Trigger::Cron, Some(&[chase])).await.unwrap();
    assert_eq!(a.conn_row(sf).await, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_rate_limited_plaid_pauses_a_day_even_for_sync_now_and_simplefin_syncs(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.banks.plaid.fail(Some(429));
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!((source(&r, sf).status, source(&r, chase).status, r.status.as_str()), ("ok", "error", "partial"), "{r:?}");
    let backoff = a.conn_row(chase).await.2.unwrap();
    assert!(backoff > chrono::Utc::now() + Days::hours(23), "the pause is a day for every source");
    assert!(r.errors[0].starts_with("Plaid (Chase)"), "the error names its source: {:?}", r.errors);
    assert!(a.conn_row(sf).await.0.is_some());
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert!(r.note.as_deref().unwrap().starts_with("Plaid (Chase) asked us to slow down"), "{r:?}");
    // "Sync now" waits it out too, and SimpleFIN isn't held up by it.
    let r = a.runner().run_only(Trigger::Manual, Some(&[chase])).await.unwrap();
    assert_eq!(source(&r, chase).status, "slowed_down", "{r:?}");
}

// ---- History downloads -----------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn loading_history_for_one_source_spends_nothing_on_the_other(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    let fid = a.plaid("Fidelity").await;
    a.runner().run(Trigger::Cron).await.unwrap();
    let count = async || (a.requests(sf).await, a.requests(chase).await, a.requests(fid).await);

    // The Plaid card's "Load more history" is every Plaid link, and only them.
    let (s0, c0, f0) = count().await;
    let r = a.post_form(&format!("/settings/connections/{chase}/backfill"), &[("scope", "plaid"), ("years", "2")]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let (s1, c1, f1) = count().await;
    assert_eq!(s1, s0, "SimpleFIN spent nothing");
    assert!(c1 > c0 && f1 > f0, "both Plaid links loaded more");
    assert_eq!(a.backfill(chase).await["targetDays"], 730);

    // SimpleFIN's button is SimpleFIN only.
    a.post_form(&format!("/settings/connections/{sf}/backfill"), &[]).await;
    let (s2, c2, f2) = count().await;
    assert!(s2 > s1);
    assert_eq!((c2, f2), (c1, f1), "Plaid spent nothing");

    // Linking a new Plaid institution downloads it alone.
    let plaid_before = a.banks.plaid.fetches();
    let r = a
        .send(
            a.post("/settings/connections/plaid_exchange")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "public_token": "Ally", "institution": "Ally" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let ally: Uuid = a.scalar("SELECT id FROM connections WHERE label = 'Ally (Plaid)'").await;
    assert_eq!(count().await, (s2, c2, f2), "no other connection was fetched");
    assert_eq!(a.requests(ally).await as usize, a.banks.plaid.fetches() - plaid_before);

    // Signing in again (update mode) refreshes that link only.
    a.post_form(&format!("/settings/connections/{fid}/reconnected"), &[]).await;
    let (s3, c3, f3) = count().await;
    assert_eq!((s3, c3), (s2, c2));
    assert!(f3 > f2);
}

// ---- Cut off part-way ------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn a_stale_running_sync_blocks_nothing(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    // A process was killed mid-sync 20 minutes ago: its run says running and it still claims SimpleFIN.
    let dead: Uuid = a.scalar("INSERT INTO sync_runs (trigger, started_at) VALUES ('manual', now() - interval '20 minutes') RETURNING id").await;
    sqlx::query("INSERT INTO app_settings (key, value, updated_at) VALUES ($1, jsonb_build_object('run', $2::text), now() - interval '20 minutes')")
        .bind(runner::claim_key(sf))
        .bind(dead.to_string())
        .execute(&a.state.db)
        .await
        .unwrap();
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    assert_eq!((source(&r, sf).status, source(&r, chase).status), ("ok", "ok"));
    let (status, note): (String, Option<String>) = sqlx::query_as("SELECT status, note FROM sync_runs WHERE id = $1").bind(dead).fetch_one(&a.state.db).await.unwrap();
    assert_eq!((status.as_str(), note.as_deref()), ("error", Some(runner::INTERRUPTED)));
    // The Connections page shows it plainly.
    let page = a.send(Request::builder().uri("/settings/connections").header(header::COOKIE, a.cookie.clone().unwrap()).body(Body::empty()).unwrap()).await;
    assert!(page.body.contains("Stopped before it finished"), "{}", page.status);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_live_claim_on_one_connection_only_holds_that_one(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    // Another instance (say a second Lambda) is syncing SimpleFIN right now.
    sqlx::query("INSERT INTO app_settings (key, value) VALUES ($1, jsonb_build_object('run', gen_random_uuid()::text))").bind(runner::claim_key(sf)).execute(&a.state.db).await.unwrap();
    let r = a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!((source(&r, sf).status, source(&r, chase).status, r.status.as_str()), ("busy", "ok", "ok"), "{r:?}");
    assert_eq!(r.note.as_deref(), Some("SimpleFIN is already syncing"));
    assert_eq!(a.banks.sf.fetches(), 0);
    assert_eq!(a.claims().await, 1, "someone else's claim is left alone");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_history_download_cut_off_part_way_keeps_what_it_got_and_resumes(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    // The third SimpleFIN window never answers, and the run's future is dropped (the process stops).
    a.banks.sf.hang_from.store(3, Ordering::SeqCst);
    let r = a.runner();
    let only = [sf];
    let run = r.run_only(Trigger::Backfill, Some(&only));
    tokio::select! {
        _ = run => panic!("the run should still be waiting on SimpleFIN"),
        _ = until("SimpleFIN to hang", async || a.banks.sf.hanging.load(Ordering::SeqCst)) => {}
    }
    // Two windows were written, each with the download's progress.
    let saved = a.backfill(sf).await;
    assert_eq!((saved["status"].as_str(), saved["windowsFetched"].as_i64()), (Some("running"), Some(2)), "{saved}");
    let txns: i64 = a.scalar("SELECT count(*) FROM transactions").await;
    assert!(txns > 0);
    // The dropped run doesn't leave anything claimed or "running".
    until("the claim to be released", async || a.claims().await == 0).await;
    until("the run to be closed", async || a.scalar::<i64>("SELECT count(*) FROM sync_runs WHERE status = 'running'").await == 0).await;
    let note: Option<String> = a.scalar("SELECT note FROM sync_runs ORDER BY started_at DESC LIMIT 1").await;
    assert_eq!(note.as_deref(), Some(runner::INTERRUPTED));
    // Plaid was never in it and syncs normally.
    assert_eq!(a.runner().run_only(Trigger::Manual, Some(&[chase])).await.unwrap().status, "ok");

    // SimpleFIN answers again: the download picks up at the third window instead of starting over.
    a.banks.sf.hang_from.store(0, Ordering::SeqCst);
    a.banks.sf.release.store(true, Ordering::SeqCst);
    let before = a.banks.sf.fetches();
    let r = a.runner().run_only(Trigger::Backfill, Some(&[sf])).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    let done = a.backfill(sf).await;
    assert_eq!((done["status"].as_str(), done["windowsFetched"].as_i64()), (Some("done"), Some(5)), "{done}");
    assert_eq!(a.banks.sf.fetches() - before, 3, "only the three windows still missing");
    let dupes: i64 = a.scalar("SELECT count(*) FROM (SELECT account_id, source_txn_id FROM transactions GROUP BY 1, 2 HAVING count(*) > 1) d").await;
    assert_eq!(dupes, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn leaving_the_page_mid_sync_does_not_stop_it(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.banks.sf.hang_from.store(1, Ordering::SeqCst);
    // The browser goes away while "Sync now" is waiting on SimpleFIN: the request's future is dropped.
    let req = a.router.clone().oneshot(a.sync_request());
    tokio::select! {
        _ = req => panic!("the request should still be waiting"),
        _ = until("SimpleFIN to be asked", async || a.banks.sf.hanging.load(Ordering::SeqCst)) => {}
    }
    a.banks.sf.release.store(true, Ordering::SeqCst);
    // The sync carries on to the end anyway.
    until("the run to finish", async || a.scalar::<i64>("SELECT count(*) FROM sync_runs WHERE status = 'ok'").await == 1).await;
    assert!(a.conn_row(sf).await.0.is_some() && a.conn_row(chase).await.0.is_some());
    until("claims to be released", async || a.claims().await == 0).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a_connection_removed_mid_sync_is_left_out_quietly(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.runner().run(Trigger::Cron).await.unwrap();
    let accounts: i64 = a.scalar("SELECT count(*) FROM accounts").await;
    a.banks.sf.hang_from.store(a.banks.sf.fetches() + 1, Ordering::SeqCst);
    let run = tokio::spawn({
        let r = a.runner();
        async move { r.run(Trigger::Cron).await.unwrap() }
    });
    until("SimpleFIN to be asked", async || a.banks.sf.hanging.load(Ordering::SeqCst)).await;
    let r = a.post_form(&format!("/settings/connections/{sf}/remove"), &[]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    a.banks.sf.release.store(true, Ordering::SeqCst);
    let r = run.await.unwrap();
    assert_eq!((source(&r, sf).status, source(&r, chase).status, r.status.as_str()), ("removed", "ok", "ok"), "{r:?}");
    assert!(r.errors.is_empty(), "{r:?}");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, accounts, "its accounts and history are kept");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE connection_id IS NULL").await, 10);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_scheduled_lambda_sync_runs_both_sources(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    let event = lambda_runtime::LambdaEvent::new(json!({ "task": "sync" }), lambda_runtime::Context::default());
    let r = lumaurel::lambda::handle(a.state.clone(), a.router.clone(), event).await.unwrap();
    assert_eq!(r["status"], "ok", "{r}");
    let names: Vec<&str> = r["sources"].as_array().unwrap().iter().map(|s| s["status"].as_str().unwrap()).collect();
    assert_eq!(names, ["ok", "ok"]);
    assert!(a.requests(sf).await > 0 && a.requests(chase).await > 0);
}

// ---- Follow-ups from browser testing ---------------------------------------------

impl App {
    /// A form post the way the React app sends it (asking for JSON): notices are 200 with a message, alerts 422.
    async fn post_api(&self, uri: &str, pairs: &[(&str, &str)]) -> Reply {
        let body = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        self.send(
            self.post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").header(header::ACCEPT, "application/json").body(Body::from(body)).unwrap(),
        )
        .await
    }

    async fn page(&self) -> String {
        let r = self.send(Request::builder().uri("/settings/connections").header(header::COOKIE, self.cookie.clone().unwrap()).body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK);
        r.body
    }

    async fn sidebar_says_running(&self) -> bool {
        let r = self.send(Request::builder().uri("/api/v1/sidebar").header(header::COOKIE, self.cookie.clone().unwrap()).header(header::ACCEPT, "application/json").body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.json()["sync_running"].as_bool().unwrap()
    }

    /// Someone else (another tab, device or the daily job) is fetching this connection right now.
    async fn hold(&self, id: Uuid) {
        sqlx::query("INSERT INTO app_settings (key, value) VALUES ($1, jsonb_build_object('run', gen_random_uuid()::text))").bind(runner::claim_key(id)).execute(&self.state.db).await.unwrap();
    }

    async fn let_go(&self) {
        sqlx::query("DELETE FROM app_settings WHERE key LIKE 'sync_claim:%'").execute(&self.state.db).await.unwrap();
    }

    async fn last_trigger(&self) -> String {
        self.scalar("SELECT trigger FROM sync_runs ORDER BY started_at DESC LIMIT 1").await
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_sidebar_knows_a_sync_is_going_from_the_live_claims(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    assert!(!a.sidebar_says_running().await);
    a.hold(sf).await;
    assert!(a.sidebar_says_running().await, "a connection is being fetched");
    a.let_go().await;
    // A run cut off 20 minutes ago (its claim long stale) isn't "syncing" any more.
    sqlx::query("INSERT INTO sync_runs (trigger, started_at) VALUES ('manual', now() - interval '20 minutes')").execute(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO app_settings (key, value, updated_at) VALUES ($1, '{\"run\":\"x\"}', now() - interval '20 minutes')").bind(runner::claim_key(sf)).execute(&a.state.db).await.unwrap();
    assert!(!a.sidebar_says_running().await);
    // Mid-sync, through the real button.
    a.let_go().await;
    a.banks.sf.hang_from.store(1, Ordering::SeqCst);
    let req = tokio::spawn(a.router.clone().oneshot(a.sync_request()));
    until("SimpleFIN to be asked", async || a.banks.sf.hanging.load(Ordering::SeqCst)).await;
    assert!(a.sidebar_says_running().await);
    a.banks.sf.release.store(true, Ordering::SeqCst);
    req.await.unwrap().unwrap();
    assert!(!a.sidebar_says_running().await, "done");
}

#[sqlx::test(migrations = "./migrations")]
async fn connecting_finishes_even_if_the_page_is_left(db: PgPool) {
    let a = app(db).await;
    // SimpleFIN: the one-time token is claimed, then the first download waits on the bank while the visitor leaves.
    a.banks.sf.hang_from.store(1, Ordering::SeqCst);
    let token = fake_simplefin::setup_token();
    let req = a.router.clone().oneshot(
        a.post("/settings/connections").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(format!("setup_token={token}"))).unwrap(),
    );
    tokio::select! {
        _ = req => panic!("should still be waiting on SimpleFIN"),
        _ = until("SimpleFIN to be asked", async || a.banks.sf.hanging.load(Ordering::SeqCst)) => {}
    }
    a.banks.sf.release.store(true, Ordering::SeqCst);
    until("the first download to finish", async || a.scalar::<i64>("SELECT count(*) FROM sync_runs WHERE trigger = 'connect' AND status = 'ok'").await == 1).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 10, "the token wasn't spent for nothing");

    // Plaid: the exchanged item becomes a connection with its accounts, not an orphan.
    a.banks.plaid.hang_from.store(1, Ordering::SeqCst);
    let req = a.router.clone().oneshot(
        a.post("/settings/connections/plaid_exchange").header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({ "public_token": "Ally", "institution": "Ally" }).to_string())).unwrap(),
    );
    tokio::select! {
        _ = req => panic!("should still be waiting on Plaid"),
        _ = until("Plaid to be asked", async || a.banks.plaid.hanging.load(Ordering::SeqCst)) => {}
    }
    a.banks.plaid.release.store(true, Ordering::SeqCst);
    until("the Plaid download to finish", async || a.scalar::<i64>("SELECT count(*) FROM sync_runs WHERE trigger = 'connect' AND status = 'ok'").await == 2).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts a JOIN connections c ON c.id = a.connection_id WHERE c.label = 'Ally (Plaid)'").await, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn download_now_while_it_runs_says_so_and_failures_are_alerts(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    a.runner().run(Trigger::Cron).await.unwrap();
    a.hold(sf).await;
    let r = a.post_api(&format!("/settings/connections/{sf}/backfill"), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json()["message"].as_str().unwrap().starts_with("A sync is running right now"), "a routine sync isn't a history download: {}", r.body);
    sqlx::query("INSERT INTO sync_runs (trigger, status, started_at) VALUES ('backfill', 'running', now())").execute(&a.state.db).await.unwrap();
    let r = a.post_api(&format!("/settings/connections/{sf}/backfill"), &[]).await;
    assert!(r.json()["message"].as_str().unwrap().starts_with("History download is already running"), "{}", r.body);
    a.let_go().await;
    a.banks.sf.fail(Some(500));
    let r = a.post_api(&format!("/settings/connections/{sf}/backfill"), &[]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "an error is an alert: {}", r.body);
    assert!(r.body.contains("SimpleFIN returned an error (500)"), "{}", r.body);
    assert!(!r.body.contains("History download ran"), "{}", r.body);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_card_shows_a_download_in_progress_instead_of_its_buttons(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.runner().run(Trigger::Cron).await.unwrap();
    // SimpleFIN's download still has a way to go; Plaid's year is in and two could be asked for.
    sqlx::query("UPDATE app_settings SET value = jsonb_set(value, '{status}', '\"running\"') WHERE key = $1").bind(format!("backfill:{sf}")).execute(&a.state.db).await.unwrap();
    let page = a.page().await;
    assert!(page.contains(">Download now<") && page.contains("Load 2 years") && !page.contains("Downloading now…"));
    a.hold(sf).await;
    a.hold(chase).await;
    let page = a.page().await;
    assert!(!page.contains(">Download now<") && !page.contains("Load 2 years"), "no buttons while it runs");
    assert_eq!(page.matches("Downloading now…").count(), 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn plaid_offers_more_years_only_when_the_bank_might_have_them(db: PgPool) {
    let a = app(db).await;
    a.plaid("Chase").await;
    a.runner().run(Trigger::Cron).await.unwrap();
    let page = a.page().await;
    assert!(page.contains("Load 2 years") && !page.contains("nothing more to load"), "a full year came back");
    // The bank only sent a month although a year was asked for: no button promising more.
    sqlx::query("DELETE FROM transactions WHERE posted_date < current_date - 30").execute(&a.state.db).await.unwrap();
    let page = a.page().await;
    assert!(page.contains("nothing more to load") && !page.contains("Load 2 years"), "the note and the button agree");
}

#[sqlx::test(migrations = "./migrations")]
async fn sync_now_says_no_new_transactions_and_names_what_failed(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.banks.sf.fail(Some(0));
    let r = a.send(a.sync_request()).await;
    assert_eq!(r.json()["status"], "partial", "{}", r.body);
    let msg = r.json()["message"].as_str().unwrap().to_string();
    assert!(msg.starts_with("Synced Plaid (Chase). ") && msg.contains("new transactions"), "{msg}");
    assert!(msg.contains("SimpleFIN didn't answer"), "{msg}");
    // Later, with nothing new anywhere.
    a.banks.sf.fail(None);
    a.runner().run(Trigger::Cron).await.unwrap();
    a.age_requests(sf, 20).await;
    a.age_requests(chase, 20).await;
    let r = a.send(a.sync_request()).await;
    assert_eq!((r.json()["status"].as_str(), r.json()["message"].as_str()), (Some("ok"), Some("No new transactions")), "{}", r.body);
}

#[sqlx::test(migrations = "./migrations")]
async fn messages_point_at_settings_and_name_plaid_in_our_own_words(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.banks.sf.fail(Some(403));
    a.banks.plaid.fail(Some(429));
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!(r.status, "error");
    assert_eq!(a.conn_row(sf).await.1[0]["message"], "SimpleFIN rejected the saved access. It needs a new setup token: paste one on the Connections page");
    let plaid = a.conn_row(chase).await.1;
    assert_eq!(plaid[0]["message"], "Plaid (Chase) asked us to slow down (too many requests); this link pauses for a day");
    let page = a.page().await;
    assert!(!page.contains("More → Connections") && !page.contains("Plaid said"), "no raw Plaid text");
}

#[sqlx::test(migrations = "./migrations")]
async fn recent_syncs_name_connects_and_history_downloads(db: PgPool) {
    let a = app(db).await;
    let token = fake_simplefin::setup_token();
    let r = a.post_form("/settings/connections", &[("setup_token", &token)]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(a.last_trigger().await, "connect");
    let sf: Uuid = a.scalar("SELECT id FROM connections").await;
    a.post_form(&format!("/settings/connections/{sf}/backfill"), &[]).await;
    assert_eq!(a.last_trigger().await, "backfill");
    a.runner().run(Trigger::Cron).await.unwrap();
    let page = a.page().await;
    for label in ["<b>New connection</b>", "<b>History download</b>", "<b>Automatic sync</b>"] {
        assert!(page.contains(label), "{label}");
    }
    assert!(!page.contains("History download sync") && !page.contains("New connection sync"));
}

/// The fake banks, but made up the way demo mode's bank is.
struct Pretend(Arc<Banks>);

#[async_trait::async_trait]
impl Http for Pretend {
    async fn call(&self, method: &str, url: &str, headers: Vec<(String, String)>, body: Option<String>, timeout: Duration) -> Result<Response, ProviderError> {
        self.0.call(method, url, headers, body, timeout).await
    }
    fn pretend(&self) -> bool {
        true
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_made_up_bank_is_not_rationed(db: PgPool) {
    let a = app(db).await;
    a.simplefin().await;
    let demo = Runner::new(a.state.db.clone(), a.state.cfg.clone(), Arc::new(Pretend(a.banks.clone())));
    assert_eq!(demo.run(Trigger::Manual).await.unwrap().status, "ok");
    let again = demo.run(Trigger::Manual).await.unwrap();
    assert_eq!(again.status, "ok", "no 15-minute wait for the demo: {again:?}");
    // The real fake still is.
    assert_eq!(a.runner().run(Trigger::Manual).await.unwrap().status, "skipped");
}

// ---- Holdings and history right after linking --------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn linking_through_plaid_brings_cost_basis_to_the_simplefin_copy_at_once(db: PgPool) {
    let a = app(db).await;
    // Fidelity through SimpleFIN: counted, holds VTI, never says what it cost.
    let sf = a.simplefin().await;
    let counted: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (connection_id, source_account_id, institution, source_name, account_type) VALUES ($1, 'fid', 'Fidelity Investments', 'Individual - TOD (5555)', 'brokerage') RETURNING id",
    )
    .bind(sf)
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    let vti: i64 = a.scalar("INSERT INTO securities (source_key, symbol, name, security_type) VALUES ('sym:VTI', 'VTI', 'Vanguard Total Stock Market', 'etf') RETURNING id").await;
    for back in 0..3 {
        let day = a.state.cfg.today() - Days::days(back);
        sqlx::query("INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, market_value_cents, source) VALUES ($1, $2, $3, 10, 500000, 'simplefin')")
            .bind(counted).bind(vti).bind(day).execute(&a.state.db).await.unwrap();
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 500000, 'simplefin')").bind(counted).bind(day).execute(&a.state.db).await.unwrap();
    }
    let body = json!({ "public_token": "Fidelity", "institution": "Fidelity" }).to_string();
    let r = a.send(a.post("/settings/connections/plaid_exchange").header(header::CONTENT_TYPE, "application/json").body(Body::from(body)).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // No other sync: linking alone is enough.
    let dup: Option<Uuid> = a.scalar("SELECT duplicate_of FROM accounts WHERE source_account_id = 'pi-Fidelity'").await;
    assert_eq!(dup, Some(counted), "the SimpleFIN copy stays the counted one");
    let cost: Option<i64> =
        sqlx::query_scalar("SELECT cost_basis_cents FROM holding_snapshots WHERE account_id = $1 ORDER BY as_of_date DESC LIMIT 1").bind(counted).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(cost, Some(400_000));
}

#[sqlx::test(migrations = "./migrations")]
async fn approving_investments_later_brings_holdings_without_another_sync(db: PgPool) {
    let a = app(db).await;
    *a.banks.refuse.lock().unwrap() = vec![("/investments/holdings/get", "ADDITIONAL_CONSENT_REQUIRED")];
    let id = a.plaid("Fidelity").await;
    a.runner().run_only(Trigger::Connect, Some(&[id])).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM holding_snapshots").await, 0);
    assert!(a.conn_row(id).await.1.to_string().contains("Allow investments"), "linking says what is missing: {}", a.conn_row(id).await.1);
    a.banks.refuse.lock().unwrap().clear();
    let r = a.send(a.post(&format!("/settings/connections/{id}/reconnected")).header(header::CONTENT_TYPE, "application/json").body(Body::from("{}")).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(a.scalar::<Option<i64>>("SELECT cost_basis_cents FROM holding_snapshots").await, Some(400_000));
    assert_eq!(a.conn_row(id).await.1, json!([]), "and the note is gone");
}

#[sqlx::test(migrations = "./migrations")]
async fn history_plaid_was_still_preparing_is_asked_for_again(db: PgPool) {
    let a = app(db).await;
    *a.banks.refuse.lock().unwrap() = vec![("/transactions/get", "PRODUCT_NOT_READY"), ("/investments/holdings/get", "PRODUCT_NOT_READY")];
    let id = a.plaid("Chase").await;
    let r = a.runner().run_only(Trigger::Connect, Some(&[id])).await.unwrap();
    assert_eq!(r.status, "ok", "accounts and balances still arrive: {r:?}");
    assert_eq!((r.accounts_seen, r.txns_added, a.banks.plaid.fetches()), (2, 0, 1), "no point asking for older windows yet");
    a.banks.refuse.lock().unwrap().clear();
    a.runner().run_only(Trigger::Cron, Some(&[id])).await.unwrap();
    let oldest: NaiveDate = a.scalar("SELECT min(posted_date) FROM transactions").await;
    assert!(oldest < a.state.cfg.today() - Days::days(360), "the whole year arrives once it's ready, got {oldest}");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM holding_snapshots").await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn two_years_asked_for_during_a_sync_are_not_forgotten(db: PgPool) {
    let a = app(db).await;
    let chase = a.plaid("Chase").await;
    a.runner().run(Trigger::Cron).await.unwrap();
    // A routine sync is waiting on the bank when "Load 2 years" is pressed.
    a.banks.plaid.hang_from.store(a.banks.plaid.fetches() + 1, Ordering::SeqCst);
    let going = tokio::spawn({
        let r = a.runner();
        async move { r.run(Trigger::Cron).await }
    });
    until("Plaid to be asked", async || a.banks.plaid.hanging.load(Ordering::SeqCst)).await;
    let r = a.post_api(&format!("/settings/connections/{chase}/backfill"), &[("scope", "plaid"), ("years", "2")]).await;
    assert!(r.body.contains("A sync is running right now"), "{}", r.body);
    a.banks.plaid.release.store(true, Ordering::SeqCst);
    going.await.unwrap().unwrap();
    assert_eq!(a.backfill(chase).await["targetDays"], 730, "the sync's own save kept it");
    a.runner().run(Trigger::Cron).await.unwrap();
    let oldest: NaiveDate = a.scalar("SELECT min(posted_date) FROM transactions").await;
    assert!(oldest < a.banks.today - Days::days(600), "and the older year is loaded: {oldest}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_failed_first_download_is_said_in_red_and_can_be_retried_at_once(db: PgPool) {
    let a = app(db).await;
    *a.banks.refuse.lock().unwrap() = vec![("/accounts/get", "INTERNAL_SERVER_ERROR")];
    let req = a.post("/settings/connections/plaid_exchange").header(header::CONTENT_TYPE, "application/json").body(Body::from(json!({ "public_token": "Ally", "institution": "Ally" }).to_string())).unwrap();
    let r = a.router.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK, "the link itself is saved");
    let flash: Vec<&str> = r.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap()).collect();
    assert!(flash.iter().any(|c| c.starts_with("lumaurel_flash=a%3AAlly%20connected%2C%20but%20its%20accounts%20couldn")), "says so in red: {flash:?}");
    // Nothing came, so Sync now isn't told it's up to date.
    a.banks.refuse.lock().unwrap().clear();
    let r = a.send(a.sync_request()).await;
    assert_eq!(r.json()["status"], "ok", "{}", r.body);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn connecting_simplefin_twice_at_once_makes_one_connection(db: PgPool) {
    let a = app(db).await;
    let token = fake_simplefin::setup_token();
    let one = lumaurel::sync::connections::connect_simplefin(&a.state.db, &a.state.cfg, a.banks.as_ref(), &token);
    let two = lumaurel::sync::connections::connect_simplefin(&a.state.db, &a.state.cfg, a.banks.as_ref(), &token);
    let (one, two) = tokio::join!(one, two);
    assert_eq!(one.unwrap(), two.unwrap());
}

// ---- Plaid keys pasted in the app, and the daily sync at home ----------------------------

/// Plaid that knows one client, whose secret is for `env`, and one redirect address or none.
struct KeyedPlaid {
    env: &'static str,
    redirect_allowed: bool,
    seen: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Http for KeyedPlaid {
    async fn call(&self, _: &str, url: &str, _: Vec<(String, String)>, body: Option<String>, _: Duration) -> Result<Response, ProviderError> {
        let b: Value = serde_json::from_str(&body.unwrap()).unwrap();
        self.seen.lock().unwrap().push(url.to_string());
        let no = |code: &str, m: &str| Ok(Response { status: 400, body: json!({ "error_code": code, "error_message": m }).to_string() });
        if !url.starts_with(&format!("https://{}.plaid.com", self.env)) || b["client_id"] != "me" || b["secret"] != "right" {
            return no("INVALID_API_KEYS", "invalid client_id or secret provided");
        }
        if b.get("redirect_uri").is_some() && !self.redirect_allowed {
            return no("INVALID_FIELD", "OAuth redirect URI must be configured in the developer dashboard");
        }
        Ok(Response { status: 200, body: json!({ "link_token": "link-1", "institutions": [] }).to_string() })
    }
}

async fn app_without_keys(db: PgPool, http: Arc<dyn Http>) -> (Router, AppState, String) {
    let mut cfg = Config::for_tests();
    cfg.app_url = "https://money.example.test".into();
    let state = AppState::new(db, cfg, http).unwrap();
    let token = sessions::start(&mut state.db.acquire().await.unwrap(), &state.keys.sessions, None, false, false, None).await.unwrap();
    (web::router(state.clone(), "static"), state, format!("__Host-lumaurel_session={token}"))
}

async fn ask(r: &Router, cookie: &str, method: &str, uri: &str, body: &str) -> Reply {
    let kind = if body.starts_with('{') { "application/json" } else { "application/x-www-form-urlencoded" };
    let req = Request::builder().method(method).uri(uri).header(header::COOKIE, cookie).header(header::ORIGIN, "https://money.example.test")
        .header(header::ACCEPT, "application/json").header(header::CONTENT_TYPE, kind).body(Body::from(body.to_string())).unwrap();
    let res = r.clone().oneshot(req).await.unwrap();
    Reply { status: res.status(), body: String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned() }
}

#[sqlx::test(migrations = "./migrations")]
async fn plaid_keys_can_be_pasted_in_the_app(db: PgPool) {
    let bank = Arc::new(KeyedPlaid { env: "production", redirect_allowed: false, seen: Mutex::default() });
    let (r, st, me) = app_without_keys(db.clone(), bank.clone()).await;
    const KEYS: &str = "/settings/connections/plaid_keys";
    let page = ask(&r, &me, "GET", "/settings/connections", "").await.body;
    assert!(page.contains("name=\"client_id\"") && page.contains("https://money.example.test/plaid-oauth"), "{page}");

    let bad = ask(&r, &me, "POST", KEYS, "client_id=me&secret=wrong").await;
    assert!(bad.body.contains("didn't accept those keys"), "{}", bad.body);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM app_settings WHERE key = 'plaid_keys'").fetch_one(&db).await.unwrap(), 0);

    let ok = ask(&r, &me, "POST", KEYS, "client_id=+me+&secret=right").await;
    assert!(ok.status.is_success(), "{}", ok.body);
    let stored: Value = sqlx::query_scalar("SELECT value FROM app_settings WHERE key = 'plaid_keys'").fetch_one(&db).await.unwrap();
    assert!(!stored.to_string().contains("right"), "encrypted");
    let page = ask(&r, &me, "GET", "/settings/connections", "").await.body;
    assert!(page.contains("Connect with Plaid") && !page.contains("right\""), "the secret never comes back");

    // The address isn't on Plaid's list yet: it still connects, without it.
    let link = ask(&r, &me, "POST", "/settings/connections/plaid_link_token", "{}").await;
    assert_eq!(link.json()["linkToken"], "link-1", "{}", link.body);

    // They stay out of backups.
    let backup = lumaurel::backup::make(&mut db.acquire().await.unwrap(), chrono::Utc::now()).await;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&backup.unwrap()[..]), &mut text).unwrap();
    assert!(!text.contains("plaid_keys"));

    // With a bank linked they can't be removed or swapped for another Plaid account's.
    let id = lumaurel::sync::connections::connect_plaid(&db, lumaurel::providers::plaid_keys::with_saved(&db, &st.cfg).await.as_ref(), bank.as_ref(), "p", "Bank").await.unwrap();
    assert!(!ask(&r, &me, "POST", "/settings/connections/plaid_keys/remove", "").await.status.is_success());
    assert!(ask(&r, &me, "POST", KEYS, "client_id=other&secret=right").await.body.contains("belong to the Plaid account"));
    sqlx::query("DELETE FROM connections WHERE id = $1").bind(id).execute(&db).await.unwrap();
    assert!(ask(&r, &me, "POST", "/settings/connections/plaid_keys/remove", "").await.status.is_success());
    assert!(ask(&r, &me, "GET", "/settings/connections", "").await.body.contains("name=\"client_id\""));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_sandbox_secret_is_recognised_and_the_settings_file_wins(db: PgPool) {
    let bank = Arc::new(KeyedPlaid { env: "sandbox", redirect_allowed: true, seen: Mutex::default() });
    let mut cfg = Config::for_tests();
    let said = lumaurel::providers::plaid_keys::save(&db, &Arc::new(cfg.clone()), bank.as_ref(), "me", "right").await.unwrap();
    assert!(said.contains("test banks"), "{said}");
    let used = lumaurel::providers::plaid_keys::with_saved(&db, &Arc::new(cfg.clone())).await;
    assert_eq!((used.plaid_env.as_str(), used.plaid_client_id.as_deref()), ("sandbox", Some("me")));
    cfg.plaid_client_id = Some("file".into());
    cfg.plaid_secret = Some("file".into());
    let cfg = Arc::new(cfg);
    assert_eq!(lumaurel::providers::plaid_keys::with_saved(&db, &cfg).await.plaid_client_id.as_deref(), Some("file"));
    assert!(lumaurel::providers::plaid_keys::save(&db, &cfg, bank.as_ref(), "me", "right").await.unwrap_err().contains("settings file"));
}

#[sqlx::test(migrations = "./migrations")]
async fn the_daily_sync_at_home_runs_once_a_day(db: PgPool) {
    use lumaurel::sync::daily::due;
    assert!(!due(&db).await.unwrap(), "nothing connected");
    let a = app(db.clone()).await;
    a.simplefin().await;
    assert!(!due(&db).await.unwrap(), "just connected");
    sqlx::query("UPDATE connections SET created_at = now() - interval '2 days'").execute(&db).await.unwrap();
    assert!(due(&db).await.unwrap());
    a.runner().run(Trigger::Cron).await.unwrap();
    assert!(!due(&db).await.unwrap(), "done for today");
    sqlx::query("UPDATE sync_runs SET started_at = started_at - interval '25 hours'").execute(&db).await.unwrap();
    assert!(due(&db).await.unwrap());
    lumaurel::demo::mark_sample(&db).await.unwrap();
    assert!(!due(&db).await.unwrap(), "the made-up accounts have no bank to ask");
}

// ---- A source that doesn't answer the nightly sync (issue 11) --------------------

async fn event(a: &App, e: Value) -> Value {
    let e = lambda_runtime::LambdaEvent::new(e, lambda_runtime::Context::default());
    lumaurel::lambda::handle(a.state.clone(), a.router.clone(), e).await.unwrap()
}

/// Both sources connected and synced `hours` ago.
async fn synced_before(a: &App, hours: i64) -> (Uuid, Uuid) {
    let (sf, chase) = (a.simplefin().await, a.plaid("Chase").await);
    a.runner().run(Trigger::Cron).await.unwrap();
    let then = chrono::Utc::now() - Days::hours(hours);
    for q in [
        "UPDATE connections SET created_at = created_at - interval '9 days', last_success_at = $1, last_sync_at = $1",
        "UPDATE provider_requests SET requested_at = $1 - interval '2 hours'",
        "UPDATE sync_runs SET started_at = $1",
    ] {
        sqlx::query(q).bind(then).execute(&a.state.db).await.unwrap();
    }
    (sf, chase)
}

#[sqlx::test(migrations = "./migrations")]
async fn a_source_that_stalls_is_asked_again_the_same_night(db: PgPool) {
    let a = app(db).await;
    let (sf, _) = synced_before(&a, 24).await;
    let (s0, p0) = (a.banks.sf.fetches(), a.banks.plaid.fetches());
    a.banks.sf.fail(Some(0));
    a.banks.sf.fail_for.store(1, Ordering::SeqCst);
    let r = event(&a, json!({ "task": "sync" })).await;
    assert_eq!((r["status"].as_str().unwrap(), &r["errors"]), ("ok", &json!([])), "{r}");
    assert_eq!((a.banks.sf.fetches() - s0, a.banks.plaid.fetches() - p0), (2, 1), "only SimpleFIN is asked again");
    assert_eq!(r["sources"][0]["requests"], 2);
    let (ok, messages, _) = a.conn_row(sf).await;
    assert!(ok.unwrap() > chrono::Utc::now() - Days::minutes(1) && !messages.to_string().contains("error."), "{messages}");
    // Both tries count toward the day's limit, and the one that failed says why.
    let tried: Vec<(Option<i32>, Option<String>, bool)> =
        sqlx::query_as("SELECT status, error, took_ms IS NOT NULL FROM provider_requests WHERE connection_id = $1 AND requested_at > now() - interval '1 hour' ORDER BY id").bind(sf).fetch_all(&a.state.db).await.unwrap();
    assert_eq!(tried, [(None, Some("SimpleFIN didn't answer".into()), true), (Some(200), None, true)]);
    assert_eq!(a.claims().await, 0);
    assert_eq!(event(&a, json!({ "task": "sync", "only": "behind" })).await["status"], "skipped", "nothing left to catch up on");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_source_down_all_night_is_caught_up_on_later_by_itself(db: PgPool) {
    let a = app(db).await;
    let (sf, chase) = synced_before(&a, 24).await;
    let (s0, p0) = (a.banks.sf.fetches(), a.banks.plaid.fetches());
    a.banks.sf.fail(Some(0));
    let r = event(&a, json!({ "task": "sync" })).await;
    assert_eq!((r["status"].as_str().unwrap(), r["errors"].as_array().unwrap().len()), ("partial", 1), "said once: {r}");
    assert_eq!((a.banks.sf.fetches() - s0, a.banks.plaid.fetches() - p0), (3, 1));
    a.runner().run(Trigger::Manual).await.unwrap();
    assert_eq!(a.banks.sf.fetches() - s0, 4, "Sync now doesn't wait and retry");

    a.banks.sf.fail(None);
    let p1 = a.banks.plaid.fetches();
    let r = event(&a, json!({ "task": "sync", "only": "behind" })).await;
    assert_eq!((r["status"].as_str().unwrap(), r["sources"].as_array().unwrap().len()), ("ok", 1), "{r}");
    assert_eq!(a.banks.plaid.fetches(), p1);
    assert!(a.conn_row(sf).await.0 > a.conn_row(chase).await.0);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM sync_runs WHERE trigger = 'catch_up'").await, 1);
    assert_eq!(event(&a, json!({ "task": "sync", "only": "behind" })).await["status"], "skipped");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_refusal_or_slow_down_is_never_asked_again(db: PgPool) {
    let a = app(db).await;
    synced_before(&a, 24).await;
    for (status, tries) in [(429, 1), (403, 1), (402, 1), (503, 3)] {
        sqlx::query("UPDATE connections SET backoff_until = NULL").execute(&a.state.db).await.unwrap();
        a.banks.sf.fail(Some(status));
        let before = a.banks.sf.fetches();
        event(&a, json!({ "task": "sync" })).await;
        assert_eq!(a.banks.sf.fetches() - before, tries, "{status}");
        let late = lumaurel::sync::daily::behind(&a.state.db, 0).await.unwrap();
        assert_eq!(late.len(), (status == 503) as usize, "the catch-up leaves {status} alone unless it may pass");
    }
    // Alone and down, Lambda isn't told to run it all again on top of the retries.
    sqlx::query("DELETE FROM connections WHERE provider = 'plaid'").execute(&a.state.db).await.unwrap();
    assert_eq!(event(&a, json!({ "task": "sync" })).await["status"], "error");
}

#[sqlx::test(migrations = "./migrations")]
async fn sync_now_during_the_wait_is_not_repeated(db: PgPool) {
    let a = app(db).await;
    let (sf, _) = synced_before(&a, 24).await;
    a.banks.sf.fail(Some(0));
    a.banks.sf.fail_for.store(1, Ordering::SeqCst);
    let mut cfg = plaid_config();
    cfg.sync_retry_wait = Duration::from_secs(2);
    let night = Runner::new(a.state.db.clone(), Arc::new(cfg), a.banks.clone());
    let s0 = a.banks.sf.fetches();
    let night = tokio::spawn(async move { night.run(Trigger::Cron).await.unwrap() });
    until("the first try to fail", async || a.conn_row(sf).await.1.to_string().contains("error.network") && a.claims().await == 0).await;
    let r = a.runner().run_only(Trigger::Manual, Some(&[sf])).await.unwrap();
    assert_eq!(r.status, "ok", "{r:?}");
    let r = night.await.unwrap();
    assert_eq!((r.status.as_str(), source(&r, sf).status, r.errors.len()), ("ok", "ok", 0), "{r:?}");
    assert_eq!(a.banks.sf.fetches() - s0, 2, "the night's try and Sync now");
}

#[sqlx::test(migrations = "./migrations")]
async fn at_home_only_what_is_behind_is_asked_again_every_few_hours(db: PgPool) {
    use lumaurel::sync::daily::{behind, due};
    let a = app(db.clone()).await;
    let (sf, _) = synced_before(&a, 23).await;
    assert!(behind(&db, 6).await.unwrap().is_empty() && !due(&db).await.unwrap(), "a normal day: no extra syncs before the next daily one");
    sqlx::query("UPDATE connections SET last_success_at = now() - interval '47 hours' WHERE id = $1").bind(sf).execute(&db).await.unwrap();
    assert_eq!(behind(&db, 6).await.unwrap(), [sf], "the last daily sync missed it");
    sqlx::query("UPDATE connections SET last_sync_at = now() - interval '5 hours'").execute(&db).await.unwrap();
    assert!(behind(&db, 6).await.unwrap().is_empty(), "tried lately");
    a.runner().run_only(Trigger::CatchUp, Some(&[sf])).await.unwrap();
    assert!(!due(&db).await.unwrap());
    sqlx::query("UPDATE sync_runs SET started_at = started_at - interval '2 hours' WHERE trigger = 'cron'").execute(&db).await.unwrap();
    assert!(due(&db).await.unwrap(), "catching up doesn't push the next daily sync back");
}

#[sqlx::test(migrations = "./migrations")]
async fn the_app_names_the_service_that_is_behind_until_it_has_synced(db: PgPool) {
    let a = app(db).await;
    synced_before(&a, 24).await;
    let get = async |uri: &str| a.send(Request::builder().uri(uri).header(header::COOKIE, a.cookie.clone().unwrap()).body(Body::empty()).unwrap()).await.json();
    let now = get("/api/v1/sidebar").await;
    assert_eq!((&now["attention"], &now["retrying"]), (&json!([]), &json!(false)), "{now}");

    a.banks.sf.fail(Some(0));
    event(&a, json!({ "task": "sync" })).await;
    for page in ["/api/v1/sidebar", "/api/v1/accounts"] {
        let d = get(page).await;
        let said = d["attention"][0].as_str().unwrap();
        assert!(d["retrying"] == true && said.ends_with(" banks last updated yesterday") && !said.contains("SimpleFIN"), "{page}: {d}");
    }
    // An account's own page goes by its own service.
    let id: Uuid = a.scalar("SELECT id FROM accounts WHERE connection_id = (SELECT id FROM connections WHERE provider = 'simplefin') LIMIT 1").await;
    assert!(get(&format!("/api/v1/accounts/{id}")).await["last_sync_label"].as_str().unwrap().starts_with("Yesterday"));
    let page = a.send(Request::builder().uri("/settings/connections").header(header::COOKIE, a.cookie.clone().unwrap()).body(Body::empty()).unwrap()).await.body;
    assert!(page.contains("there&#39;s nothing you need to do") || page.contains("there&#x27;s nothing you need to do"), "{page}");
    assert!(page.contains("Will retry") && !page.contains("Last sync failed"));

    a.banks.sf.fail(None);
    event(&a, json!({ "task": "sync", "only": "behind" })).await;
    let d = get("/api/v1/sidebar").await;
    assert_eq!(d["attention"], json!([]), "{d}");
}

#[sqlx::test(migrations = "./migrations")]
async fn many_slow_banks_still_end_before_the_time_limit(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    let chase = a.plaid("Chase").await;
    a.banks.sf.fail(Some(0));
    a.banks.plaid.fail(Some(0));
    let mut night = a.runner();
    // The retry itself never comes back: it's stopped, and what was known before stands.
    let banks = a.banks.clone();
    let cfg = { let mut c = plaid_config(); c.sync_retry_wait = Duration::from_millis(300); c };
    night.cfg = Arc::new(cfg);
    (night.run_limit, night.try_needs) = (Duration::from_secs(3), Duration::from_secs(1));
    // Linux clocks are finer than the microseconds Postgres keeps, so what was just saved reads as a little earlier.
    night.now = Some(chrono::SubsecRound::trunc_subsecs(chrono::Utc::now(), 6) + chrono::Duration::nanoseconds(500));
    let run = tokio::spawn(async move { let t = std::time::Instant::now(); (night.run(Trigger::Cron).await.unwrap(), t.elapsed()) });
    until("both first tries", async || banks.sf.fetches() == 1 && banks.plaid.fetches() == 1).await;
    a.banks.plaid.fail(None);
    a.banks.sf.hang_from.store(2, Ordering::SeqCst);
    until("SimpleFIN to hang", async || a.banks.sf.hanging.load(Ordering::SeqCst)).await;
    until("Chase to be in", async || a.conn_row(chase).await.0.is_some()).await;
    let (r, took) = run.await.unwrap();
    assert!(took < Duration::from_secs(6), "{took:?}");
    assert_eq!((source(&r, sf).status, source(&r, chase).status, r.status.as_str()), ("error", "ok", "partial"), "{r:?}");
    assert_eq!(a.claims().await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn history_that_stalls_after_todays_data_is_not_a_failure(db: PgPool) {
    let a = app(db).await;
    let sf = a.simplefin().await;
    a.banks.sf.fail_from.store(2, Ordering::SeqCst);
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!((r.status.as_str(), r.errors.len(), a.banks.sf.fetches()), ("ok", 0, 2), "{r:?}");
    assert!(r.note.as_deref().unwrap().contains("History download continues"), "{r:?}");
    assert!(!a.conn_row(sf).await.1.to_string().contains("error."));
    a.banks.sf.fail_from.store(0, Ordering::SeqCst);
    a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!(a.backfill(sf).await["status"], "done", "the next sync carries on");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_sync_that_could_not_even_ask_says_so(db: PgPool) {
    let a = app(db).await;
    let (sf, _) = synced_before(&a, 1).await;
    sqlx::query("UPDATE connections SET secret_encrypted = 'v1.nonsense' WHERE id = $1").bind(sf).execute(&a.state.db).await.unwrap();
    a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!(a.conn_row(sf).await.1[0]["code"], "error.internal");
    let links = lumaurel::web::settings::banks::links(&mut a.state.db.acquire().await.unwrap()).await.unwrap();
    let f = lumaurel::web::settings::banks::freshness(&links, &[], chrono::Utc::now(), a.state.cfg.tz);
    assert_eq!((f.attention, f.retrying), (vec!["SimpleFIN couldn't sync".to_string()], false));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_retry_without_requests_left_keeps_the_reason(db: PgPool) {
    let a = app(db).await;
    let (sf, _) = synced_before(&a, 30).await;
    sqlx::query("DELETE FROM connections WHERE provider = 'plaid'").execute(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO provider_requests (connection_id, endpoint, requested_at) SELECT $1, 'accounts', now() - interval '3 hours' FROM generate_series(1, 15)").bind(sf).execute(&a.state.db).await.unwrap();
    a.banks.sf.fail(Some(0));
    let r = a.runner().run(Trigger::Cron).await.unwrap();
    assert_eq!((r.status.as_str(), r.errors), ("error", vec!["SimpleFIN didn't answer".to_string()]));
}

#[sqlx::test(migrations = "./migrations")]
async fn at_home_a_bad_day_neither_fills_the_list_nor_uses_up_requests(db: PgPool) {
    let a = app(db.clone()).await;
    let (sf, _) = synced_before(&a, 23).await;
    sqlx::query("UPDATE connections SET last_success_at = now() - interval '47 hours', last_sync_at = now() - interval '23 hours' WHERE id = $1").bind(sf).execute(&db).await.unwrap();
    a.banks.sf.fail(Some(0));
    let f0 = a.banks.sf.fetches();
    for _ in 0..3 {
        lumaurel::sync::daily::look(&a.state).await.unwrap();
    }
    assert_eq!(a.banks.sf.fetches() - f0, 1, "one try, then a wait of hours");
    // Out of requests: one line in Recent syncs, not one every ten minutes.
    sqlx::query("DELETE FROM sync_runs WHERE trigger = 'catch_up'").execute(&db).await.unwrap();
    sqlx::query("UPDATE connections SET last_sync_at = now() - interval '7 hours'").execute(&db).await.unwrap();
    sqlx::query("INSERT INTO provider_requests (connection_id, endpoint, requested_at) SELECT $1, 'accounts', now() - interval '3 hours' FROM generate_series(1, 16)").bind(sf).execute(&db).await.unwrap();
    for _ in 0..3 {
        lumaurel::sync::daily::look(&a.state).await.unwrap();
    }
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM sync_runs WHERE trigger = 'catch_up'").await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_sync_already_going_when_the_daily_one_starts_is_not_behind(db: PgPool) {
    let a = app(db.clone()).await;
    synced_before(&a, 3).await;
    sqlx::query("INSERT INTO sync_runs (trigger, status, started_at) SELECT 'cron', 'skipped', max(last_success_at) + interval '2 minutes' FROM connections").execute(&db).await.unwrap();
    assert!(lumaurel::sync::daily::behind(&db, 0).await.unwrap().is_empty());
}
