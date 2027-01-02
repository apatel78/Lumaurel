//! End-to-end tests through the router against a real Postgres database.
//! Each test gets its own fresh database (sqlx::test), so DATABASE_URL must
//! point at a server where the user may create databases.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lumaurel::auth::{owner, sessions};
use lumaurel::config::Config;
use lumaurel::export::{self, Cell, Range, Sheet};
use lumaurel::fake_simplefin::{self, FakeSimpleFin};
use lumaurel::providers::http::Http;
use lumaurel::state::AppState;
use lumaurel::sync::policy::Trigger;
use lumaurel::sync::runner::{RunResult, Runner};
use lumaurel::imports::importer::{self, Request as ImportRequest};
use lumaurel::{spending, web};
use lumaurel::ledger::edits;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:3000";

struct App {
    router: Router,
    state: AppState,
    cookie: Option<String>,
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    fn location(&self) -> &str {
        self.headers.get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
    fn set_cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with(&format!("{name}=")))
            .map(|c| c.split(';').next().unwrap().to_string())
    }
}

fn app_with(db: PgPool, http: Arc<dyn Http>) -> App {
    let state = AppState::new(db, Config::for_tests(), http).unwrap();
    App { router: web::router(state.clone(), "static"), state, cookie: None }
}

fn app(db: PgPool) -> App {
    app_with(db, Arc::new(FakeSimpleFin::new(Config::for_tests().today(), 120, Config::for_tests().tz)))
}

impl App {
    /// Starts an owner session without a passkey ceremony (WebAuthn verification itself is webauthn-rs's).
    async fn sign_in(&mut self) {
        let mut conn = self.state.db.acquire().await.unwrap();
        let token = sessions::start(&mut conn, &self.state.keys.sessions, Some("test"), false, false, None).await.unwrap();
        self.cookie = Some(format!("lumaurel_session={token}"));
    }

    async fn send(&self, req: Request<Body>) -> Reply {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
        Reply { status, headers, body }
    }

    fn req(&self, method: &str, uri: &str) -> axum::http::request::Builder {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some(c) = &self.cookie {
            b = b.header(header::COOKIE, c);
        }
        if method != "GET" {
            b = b.header(header::ORIGIN, ORIGIN);
        }
        b
    }

    async fn get(&self, uri: &str) -> Reply {
        self.send(self.req("GET", uri).body(Body::empty()).unwrap()).await
    }

    async fn post_form(&self, uri: &str, pairs: &[(&str, String)]) -> Reply {
        let body = pairs.iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&");
        self.send(
            self.req("POST", uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    /// A form post the way the React app sends it: urlencoded, asking for JSON.
    async fn post_api(&self, uri: &str, pairs: &[(&str, String)]) -> Reply {
        let body = pairs.iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&");
        self.send(
            self.req("POST", uri)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::ACCEPT, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
    }

    async fn get_api(&self, uri: &str) -> Value {
        let r = self.send(self.req("GET", uri).header(header::ACCEPT, "application/json").body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}: {}", r.body);
        r.json()
    }

    async fn post_json(&self, uri: &str, body: Value, bearer: Option<&str>) -> Reply {
        let mut b = self.req("POST", uri).header(header::CONTENT_TYPE, "application/json").header(header::ACCEPT, "application/json");
        if let Some(t) = bearer {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(b.body(Body::from(body.to_string())).unwrap()).await
    }

    async fn load_fake_bank(&self) -> RunResult {
        let fake = Arc::new(FakeSimpleFin::new(self.state.cfg.today(), 120, self.state.cfg.tz));
        lumaurel::sync::connections::connect_simplefin(&self.state.db, &self.state.cfg, fake.as_ref(), &fake_simplefin::setup_token()).await.unwrap();
        Runner::new(self.state.db.clone(), self.state.cfg.clone(), fake).run(Trigger::Manual).await.unwrap()
    }

    async fn scalar<T>(&self, sql: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        sqlx::query_scalar(sql).fetch_one(&self.state.db).await.unwrap()
    }

    /// What every sync does with the deposits it brought.
    async fn find_payers(&self) {
        let mut conn = self.state.db.acquire().await.unwrap();
        lumaurel::income::sources::refresh(&mut conn, self.state.cfg.today()).await.unwrap();
    }

    async fn category_id(&self, name: &str) -> i64 {
        sqlx::query_scalar("SELECT id FROM categories WHERE name = $1").bind(name).fetch_one(&self.state.db).await.unwrap()
    }
}

fn urlencode(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

// ---- Sign-in -------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn every_page_needs_a_signed_in_owner(db: PgPool) {
    let a = app(db);
    let r = a.get("/").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location(), "/login");
    let r = a.send(a.req("GET", "/transactions").header(header::ACCEPT, "application/json").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(a.get("/login").await.status, StatusCode::OK);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_react_apps_json_needs_a_signed_in_owner(db: PgPool) {
    let mut a = app(db);
    let pages = [
        "/api/v1/overview", "/api/v1/transactions", "/api/v1/trips", "/api/v1/recurring", "/api/v1/rules", "/api/v1/spending", "/api/v1/spending/1",
        "/api/v1/income", "/api/v1/investments", "/api/v1/hsa", "/api/v1/loans", "/api/v1/accounts", "/api/v1/categories", "/api/v1/settings",
    ];
    for uri in pages {
        let r = a.send(a.req("GET", uri).header(header::ACCEPT, "application/json").body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let r = a.post_api("/api/v1/trips", &[("name", "Sneaky".into())]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    a.sign_in().await;
    for uri in pages {
        let r = a.send(a.req("GET", uri).header(header::ACCEPT, "application/json").body(Body::empty()).unwrap()).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn large_bodies_are_refused_outside_imports(db: PgPool) {
    let a = app(db);
    let big = "x".repeat(400 * 1024);
    let r = a.post_json("/login", json!({ "credential": big }), None).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[sqlx::test(migrations = "./migrations")]
async fn setup_is_locked_without_the_right_token(db: PgPool) {
    let a = app(db);
    // A brand new copy says what's missing instead of asking for a passkey nobody has.
    assert!(a.get("/setup?token=wrong").await.body.contains("Setup needs your token"));
    assert!(a.get("/login").await.body.contains(r#"action="/setup""#));
    has_a_passkey(&a).await;
    let r = a.get("/setup?token=wrong").await;
    assert!(r.body.contains("Setup is locked"));
    let r = a.post_json("/setup/options", json!({ "token": "wrong" }), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrations = "./migrations")]
async fn setup_with_the_token_offers_passkey_creation_options(db: PgPool) {
    let a = app(db);
    let token = a.state.cfg.setup_token.clone().unwrap();
    let r = a.get(&format!("/setup?token={token}")).await;
    assert!(r.body.contains("Create your passkey"));
    let r = a.post_json("/setup/options", json!({ "token": token }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let opts = &r.json()["options"]["publicKey"];
    assert!(opts["challenge"].as_str().is_some_and(|c| !c.is_empty()));
    assert_eq!(opts["authenticatorSelection"]["userVerification"], "required");
    assert!(r.set_cookie("lumaurel_passkey").is_some(), "the ceremony is remembered");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_recovery_code_works_once_and_only_allows_adding_a_passkey(db: PgPool) {
    let mut a = app(db);
    let codes = {
        let mut conn = a.state.db.acquire().await.unwrap();
        owner::replace_recovery_codes(&mut conn, &a.state.keys.recovery).await.unwrap()
    };
    let r = a.post_form("/recover", &[("code", codes[0].clone())]).await;
    assert_eq!(r.location(), "/recover/passkey");
    a.cookie = r.set_cookie("lumaurel_session");
    let r = a.get("/").await;
    assert_eq!(r.location(), "/recover/passkey", "a recovery session can't see pages");
    assert_eq!(a.get("/recover/passkey").await.status, StatusCode::OK);

    a.cookie = None;
    let r = a.post_form("/recover", &[("code", codes[0].clone())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn machine_endpoints_need_their_bearer_secret(db: PgPool) {
    let a = app(db);
    let r = a.post_json("/api/sync", json!({}), Some("nope")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(a.get("/api/health").await.status, StatusCode::OK);
}

#[sqlx::test(migrations = "./migrations")]
async fn cross_site_form_posts_are_blocked(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let r = a
        .send(
            Request::builder()
                .method("POST")
                .uri("/sync")
                .header(header::COOKIE, a.cookie.clone().unwrap())
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

// ---- Sync ------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn simplefin_sync_stores_accounts_transactions_holdings_and_categories(db: PgPool) {
    let a = app(db);
    let result = a.load_fake_bank().await;
    assert_eq!(result.status, "ok", "{:?}", result.errors);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 10);
    assert!(a.scalar::<i64>("SELECT count(*) FROM transactions").await > 100);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM holding_snapshots").await, 7);
    // The access URL is stored encrypted.
    assert!(!a.scalar::<String>("SELECT secret_encrypted FROM connections").await.contains("bridge.example.test"));
    // Paychecks are income, rent is housing, card payments are transfers.
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT kind FROM transactions WHERE description_raw LIKE 'ACME CORP PAYROLL%'").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(kinds, vec!["income"]);
    let rent: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT c.name FROM transactions t JOIN categories c ON c.id = t.category_id WHERE t.description_raw = 'RENT PAYMENT ZELLE'",
    )
    .fetch_all(&a.state.db)
    .await
    .unwrap();
    assert_eq!(rent, vec!["Housing & Utilities"]);
    let card: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT kind FROM transactions WHERE description_raw = 'PAYMENT THANK YOU'").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(card, vec!["transfer"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn syncing_again_does_not_duplicate_anything(db: PgPool) {
    let a = app(db);
    a.load_fake_bank().await;
    let count: i64 = a.scalar("SELECT count(*) FROM transactions").await;
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Cron).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions").await, count);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_daily_job_can_trigger_a_sync_with_the_sync_secret(db: PgPool) {
    let fake = Arc::new(FakeSimpleFin::new(Config::for_tests().today(), 30, Config::for_tests().tz));
    let a = app_with(db, fake.clone());
    lumaurel::sync::connections::connect_simplefin(&a.state.db, &a.state.cfg, fake.as_ref(), &fake_simplefin::setup_token()).await.unwrap();
    let secret = a.state.cfg.sync_secret.clone().unwrap();
    let r = a.post_json("/api/sync", json!({}), Some(&secret)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "ok");
}

#[sqlx::test(migrations = "./migrations")]
async fn syncing_too_soon_says_so_once_however_many_logins(db: PgPool) {
    let a = app(db);
    a.load_fake_bank().await;
    // A second and third login, fetched at the same moment as the first.
    sqlx::query("INSERT INTO connections (provider, label, secret_encrypted) SELECT provider, label, secret_encrypted FROM connections, generate_series(1, 2)")
        .execute(&a.state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO provider_requests (connection_id, requested_at, endpoint, status) SELECT id, now(), 'accounts', 200 FROM connections")
        .execute(&a.state.db)
        .await
        .unwrap();
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 30, a.state.cfg.tz));
    let r = Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Manual).await.unwrap();
    assert_eq!(r.status, "skipped");
    assert_eq!(r.note.as_deref(), Some("SimpleFIN is already up to date. Try again in 1 minute"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_login_out_of_requests_gives_one_message_with_the_real_wait(db: PgPool) {
    let a = app(db);
    a.load_fake_bank().await;
    // The first login used all 16 requests, the oldest 20 hours ago; a second one synced 5 minutes ago.
    sqlx::query("INSERT INTO connections (provider, label, secret_encrypted) SELECT provider, label, secret_encrypted FROM connections").execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE connections SET created_at = created_at - interval '2 days'").execute(&a.state.db).await.unwrap();
    sqlx::query("DELETE FROM provider_requests").execute(&a.state.db).await.unwrap();
    sqlx::query(
        "WITH c AS (SELECT id, row_number() OVER (ORDER BY created_at) AS n FROM connections)
         INSERT INTO provider_requests (connection_id, requested_at, endpoint, status)
         SELECT id, now() - interval '20 hours' + (i * interval '1 minute'), 'accounts', 200 FROM c, generate_series(0, 15) i WHERE n = 1
         UNION ALL SELECT id, now() - interval '5 minutes', 'accounts', 200 FROM c WHERE n = 2",
    )
    .execute(&a.state.db)
    .await
    .unwrap();
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 30, a.state.cfg.tz));
    let r = Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Manual).await.unwrap();
    // It says when the daily limit is over (4 hours from now), not when the second login's
    // 15 minutes are up.
    assert_eq!(r.note.as_deref(), Some("Used 16 of 16 SimpleFIN requests in the last 24 hours. Try again in 4 hours"));
}

#[sqlx::test(migrations = "./migrations")]
async fn categories_can_be_reordered_and_income_ones_have_a_page(db: PgPool) {
    let mut a = app(db);
    a.load_fake_bank().await;
    a.sign_in().await;
    let paycheck: i64 = a.scalar("SELECT id FROM categories WHERE key = 'paycheck'").await;
    let page = a.get(&format!("/api/v1/income/{paycheck}")).await.json();
    let listed = a.get("/api/v1/income").await.json();
    let row = listed["by_category"].as_array().unwrap().iter().find(|r| r["category_id"] == json!(paycheck)).cloned();
    assert_eq!(page["spent_cents"], row.map(|r| r["total_cents"].clone()).unwrap_or(json!(0)));
    assert_eq!(page["trend"].as_array().unwrap().len(), 12);
    assert!(page["trend"].as_array().unwrap().iter().any(|p| p[1].as_i64().unwrap() > 0), "the fake bank has pay");

    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM categories WHERE kind = 'expense' ORDER BY sort_order DESC").fetch_all(&a.state.db).await.unwrap();
    let r = a.post_json("/settings/categories/arrange", json!({ "ids": ids }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after: Vec<i64> = sqlx::query_scalar("SELECT id FROM categories WHERE kind = 'expense' ORDER BY sort_order").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(after, ids);
}

// ---- Transactions, splits, limits ---------------------------------------------------

async fn signed_in_with_bank(db: PgPool) -> App {
    let mut a = app(db);
    a.load_fake_bank().await;
    a.sign_in().await;
    a
}

#[sqlx::test(migrations = "./migrations")]
async fn changing_a_category_is_one_tap_and_can_be_reset(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let (id, before): (Uuid, Option<i64>) =
        sqlx::query_as("SELECT id, category_id FROM transactions WHERE description_raw = 'CON EDISON PAYMENT' LIMIT 1").fetch_one(&a.state.db).await.unwrap();
    let utilities = a.category_id("Housing & Utilities").await;
    let r = a.post_api(&format!("/transactions/{id}/category"), &[("category_id", utilities.to_string())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let (cat, locked): (Option<i64>, bool) =
        sqlx::query_as("SELECT category_id, category_locked FROM transactions WHERE id = $1").bind(id).fetch_one(&a.state.db).await.unwrap();
    assert_eq!((cat, locked), (Some(utilities), true));
    assert_eq!(r.json()["message"], "Moved to Housing & Utilities");
    // Reset hands it back to the rules, which file it where it was.
    let r = a.post_api("/transactions/bulk_category", &[("ids", id.to_string()), ("category_id", "clear".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after: (Option<i64>, bool) =
        sqlx::query_as("SELECT category_id, category_locked FROM transactions WHERE id = $1").bind(id).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(after, (before, false));
}

#[sqlx::test(migrations = "./migrations")]
async fn always_for_this_payee_remembers_the_merchant(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let id: Uuid = a.scalar("SELECT id FROM transactions WHERE description_raw = 'CON EDISON PAYMENT' LIMIT 1").await;
    let utilities = a.category_id("Housing & Utilities").await;
    a.post_form(&format!("/transactions/{id}/category"), &[("category_id", utilities.to_string()), ("always", "1".into())]).await;
    let cats: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT DISTINCT category_id FROM transactions WHERE description_raw = 'CON EDISON PAYMENT'").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(cats, vec![Some(utilities)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn bulk_change_sets_many_at_once(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM transactions WHERE description_raw LIKE 'STARBUCKS%' LIMIT 3").fetch_all(&a.state.db).await.unwrap();
    assert!(!ids.is_empty());
    let travel = a.category_id("Travel").await;
    let mut pairs: Vec<(&str, String)> = ids.iter().map(|i| ("ids", i.to_string())).collect();
    pairs.push(("category_id", travel.to_string()));
    let r = a.post_api("/transactions/bulk_category", &pairs).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json()["message"].as_str().unwrap().starts_with("Moved"));
    let cats: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT DISTINCT category_id FROM transactions WHERE id = ANY($1)").bind(&ids).fetch_all(&a.state.db).await.unwrap();
    assert_eq!(cats, vec![Some(travel)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn splits_must_add_up_to_the_transaction(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let (id, amount, posted): (Uuid, i64, chrono::NaiveDate) =
        sqlx::query_as("SELECT id, amount_cents, posted_date FROM transactions WHERE amount_cents < -3000 AND kind = 'expense' LIMIT 1")
            .fetch_one(&a.state.db)
            .await
            .unwrap();
    let total = amount.abs();
    let groceries = a.category_id("Groceries").await.to_string();
    let shopping = a.category_id("Clothing & Accessories").await;
    let url = format!("/transactions/{id}/splits");
    let bad = [
        ("lines[0][category_id]", groceries.clone()),
        ("lines[0][amount]", "1.00".into()),
        ("lines[1][category_id]", shopping.to_string()),
        ("lines[1][amount]", "1.00".into()),
    ];
    let r = a.post_api(&url, &bad).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    assert!(r.json()["error"].is_string());
    let count = |a: &App| {
        let db = a.state.db.clone();
        async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM transaction_splits WHERE transaction_id = $1").bind(id).fetch_one(&db).await.unwrap() }
    };
    assert_eq!(count(&a).await, 0);
    let good = [
        ("lines[0][category_id]", groceries),
        ("lines[0][amount]", format!("{:.2}", (total - 1000) as f64 / 100.0)),
        ("lines[1][category_id]", shopping.to_string()),
        ("lines[1][amount]", "10.00".into()),
        ("lines[2][category_id]", String::new()),
        ("lines[2][amount]", String::new()),
    ];
    assert_eq!(a.post_api(&url, &good).await.status, StatusCode::OK);
    assert_eq!(count(&a).await, 2);
    let editor = a.get_api(&format!("/api/v1/transactions/{id}/splits")).await;
    assert_eq!(editor["total_cents"], total);
    assert_eq!(editor["lines"].as_array().unwrap().len(), 2);
    assert_eq!(editor["lines"][1]["amount_cents"], 1000, "amounts come back positive");
    let sum: i64 = sqlx::query_scalar("SELECT sum(amount_cents)::bigint FROM transaction_splits WHERE transaction_id = $1")
        .bind(id)
        .fetch_one(&a.state.db)
        .await
        .unwrap();
    assert_eq!(sum, amount);
    // Split amounts count toward their own categories.
    let mut conn = a.state.db.acquire().await.unwrap();
    let month = lumaurel::util::month_start(posted);
    let ids: Vec<Option<i64>> = spending::by_category(&mut conn, month).await.unwrap().iter().map(|s| s.category_id).collect();
    assert!(ids.contains(&Some(shopping)));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_soft_limit_can_be_set_and_going_over_is_allowed(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let dining = a.category_id("Dining").await;
    let r = a.post_form("/spending/limits", &[("category_id", dining.to_string()), ("limit", "1".into())]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let cents: Option<i64> =
        sqlx::query_scalar("SELECT monthly_limit_cents FROM budgets WHERE category_id = $1").bind(dining).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(cents, Some(100));
    let page = a.get_api("/api/v1/spending").await;
    let row = page["rows"].as_array().unwrap().iter().find(|r| r["category_id"] == dining).expect("the limit shows even before spending").clone();
    assert_eq!(row["limit_cents"], 100);
}

#[sqlx::test(migrations = "./migrations")]
async fn every_page_renders_with_data(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    // The pages still drawn by the server (the rest live in the React app).
    let pages = [
        "/settings/connections",
        "/settings/security",
        "/settings/import",
        "/settings/export",
    ];
    for p in pages {
        let r = a.get(p).await;
        assert_eq!(r.status, StatusCode::OK, "{p} should render: {}", &r.body[..r.body.len().min(500)]);
        assert!(r.body.contains("/app/#/settings"), "{p} has the app's navigation");
    }
}

// ---- The React pages and their JSON ------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn old_addresses_open_the_same_screen_in_the_app(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let account: Uuid = a.scalar("SELECT id FROM accounts ORDER BY display_order LIMIT 1").await;
    let cat: i64 = a.scalar("SELECT id FROM categories WHERE key = 'dining'").await;
    let cases = [
        ("/".to_string(), "/app/".to_string()),
        ("/home".into(), "/app/#/".into()),
        ("/accounts".into(), "/app/#/accounts".into()),
        (format!("/accounts/{account}"), format!("/app/#/accounts/{account}")),
        ("/transactions?category=none".into(), "/app/#/transactions?category=none".into()),
        ("/spending?month=2026-01".into(), "/app/#/spending?month=2026-01".into()),
        (format!("/spending/{cat}"), format!("/app/#/spending/{cat}")),
        ("/income".into(), "/app/#/income".into()),
        ("/investments?p=1Y".into(), "/app/#/investments?p=1Y".into()),
        ("/hsa".into(), "/app/#/hsa".into()),
        ("/loans".into(), "/app/#/loans".into()),
        ("/settings".into(), "/app/#/settings".into()),
        ("/settings/categories".into(), "/app/#/settings/categories".into()),
        ("/settings/rules".into(), "/app/#/rules".into()),
        ("/accounts/x%22%3E%3Cscript%3E".into(), "/app/#/accounts".into()),
    ];
    for (from, to) in cases {
        let r = a.get(&from).await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{from}");
        assert_eq!(r.location(), to, "{from}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn every_json_page_loads_with_data(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let account: Uuid = a.scalar("SELECT id FROM accounts WHERE account_type IN ('brokerage', 'retirement') ORDER BY display_order LIMIT 1").await;
    let checking: Uuid = a.scalar("SELECT id FROM accounts WHERE account_type = 'checking' LIMIT 1").await;
    let cat: i64 = a.scalar("SELECT id FROM categories WHERE key = 'dining'").await;
    let month = lumaurel::util::month_key(a.state.cfg.today());
    let pages: Vec<(String, &str)> = vec![
        ("/api/v1/overview".into(), "totals"),
        (format!("/api/v1/overview?month={month}"), "month"),
        ("/api/v1/transactions?q=uber".into(), "rows"),
        ("/api/v1/transactions?category=none&page=2".into(), "rows"),
        (format!("/api/v1/transactions?account={checking}"), "rows"),
        ("/api/v1/spending".into(), "rows"),
        (format!("/api/v1/spending?month={month}"), "trend"),
        (format!("/api/v1/spending/{cat}"), "merchants"),
        ("/api/v1/income".into(), "months"),
        ("/api/v1/investments".into(), "holdings"),
        ("/api/v1/investments?p=ALL".into(), "perf"),
        (format!("/api/v1/investments?p=custom&from=2020-01-01&account={account}"), "chart"),
        ("/api/v1/hsa".into(), "period"),
        ("/api/v1/loans".into(), "loans"),
        ("/api/v1/accounts".into(), "groups"),
        (format!("/api/v1/accounts/{checking}"), "history"),
        ("/api/v1/categories".into(), "categories"),
        ("/api/v1/settings".into(), "last_sync_label"),
        ("/api/v1/trips".into(), "trips"),
        ("/api/v1/recurring".into(), "items"),
        ("/api/v1/rules".into(), "rules"),
    ];
    for (uri, key) in pages {
        let v = a.get_api(&uri).await;
        assert!(!v[key].is_null(), "{uri} has {key}: {v}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn json_pages_cope_with_bad_input(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let current = lumaurel::util::month_key(a.state.cfg.today());
    for q in ["garbage", "2099-01", "2026-13", ""] {
        let v = a.get_api(&format!("/api/v1/spending?month={q}")).await;
        assert_eq!(v["month"]["key"], current, "month={q} falls back to this month");
    }
    let get = |uri: &'static str| a.send(a.req("GET", uri).header(header::ACCEPT, "application/json").body(Body::empty()).unwrap());
    assert_eq!(get("/api/v1/spending/999999").await.status, StatusCode::NOT_FOUND);
    assert_eq!(get("/api/v1/accounts/00000000-0000-0000-0000-000000000000").await.status, StatusCode::NOT_FOUND);
    assert_ne!(get("/api/v1/accounts/not-a-uuid").await.status, StatusCode::OK);
    assert_eq!(get("/api/v1/trips/424242").await.status, StatusCode::NOT_FOUND);
    let v = a.get_api("/api/v1/investments?account=not-a-uuid").await;
    assert!(v["selected"].is_null(), "an unknown account shows all of them");
}

#[sqlx::test(migrations = "./migrations")]
async fn spending_totals_add_up(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let v = a.get_api("/api/v1/spending").await;
    let rows = v["rows"].as_array().unwrap();
    let sum: i64 = rows.iter().map(|r| r["spent_cents"].as_i64().unwrap()).sum();
    assert_eq!(sum, v["total_cents"].as_i64().unwrap());
    assert_eq!(v["trend"].as_array().unwrap().len(), 12);
    assert_eq!(v["trend"][11][1], v["total_cents"], "the last bar is this month");
    let biggest = rows.iter().filter(|r| !r["category_id"].is_null()).max_by_key(|r| r["spent_cents"].as_i64()).unwrap();
    let one = a.get_api(&format!("/api/v1/spending/{}", biggest["category_id"])).await;
    assert_eq!(one["spent_cents"], biggest["spent_cents"]);
    let listed: i64 = one["rows"].as_array().unwrap().iter().map(|r| -r["amount_cents"].as_i64().unwrap()).sum();
    assert!(listed >= one["spent_cents"].as_i64().unwrap(), "its transactions cover what it says was spent");
    let merchants: i64 = one["merchants"].as_array().unwrap().iter().map(|m| m["spent_cents"].as_i64().unwrap()).sum();
    assert_eq!(merchants, one["spent_cents"].as_i64().unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn soft_limits_from_the_app(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let groceries = a.category_id("Groceries").await;
    let month = lumaurel::util::month_key(a.state.cfg.today());
    let r = a.post_api("/spending/limits", &[("category_id", groceries.to_string()), ("month", month.clone()), ("limit", "450".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json()["message"].as_str().unwrap().contains("Groceries"));
    let v = a.get_api("/api/v1/spending").await;
    let limit = |v: &Value| v["rows"].as_array().unwrap().iter().find(|r| r["category_id"] == groceries).map(|r| r["limit_cents"].clone());
    assert_eq!(limit(&v), Some(json!(45000)));
    let one = a.get_api(&format!("/api/v1/spending/{groceries}")).await;
    assert_eq!(one["limit_cents"], 45000);
    let bad = a.post_api("/spending/limits", &[("category_id", groceries.to_string()), ("month", month.clone()), ("limit", "-5".into())]).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(bad.json()["error"].is_string());
    a.post_api("/spending/limits", &[("category_id", groceries.to_string()), ("month", month), ("limit", "".into())]).await;
    assert!(limit(&a.get_api("/api/v1/spending").await).is_none_or(|l| l.is_null()), "an empty limit removes it");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_removed_payer_stays_gone_until_you_add_it_back(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    a.find_payers().await;
    let payroll = a.get_api("/api/v1/income").await["sources"].as_array().unwrap().iter().find(|s| s["name"].as_str().unwrap().to_uppercase().contains("ACME")).unwrap().clone();
    let r = a.post_api(&format!("/income/sources/{}/remove", payroll["id"]), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.find_payers().await;
    let v = a.get_api("/api/v1/income").await;
    assert!(v["sources"].as_array().unwrap().iter().all(|s| s["id"] != payroll["id"]), "not suggested again");
    let payee = v["payers"].as_array().unwrap().iter().find(|p| p["name"] == payroll["name"]).expect("offered when adding by hand")["payee"].as_str().unwrap().to_string();
    let paycheck = a.category_id("Paycheck").await.to_string();
    let r = a.post_api("/income/sources/add", &[("payee", payee.clone()), ("name", "My job".into()), ("category_id", paycheck.clone())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = a.get_api("/api/v1/income").await;
    let back = v["sources"].as_array().unwrap().iter().find(|s| s["id"] == payroll["id"]).unwrap().clone();
    assert_eq!((back["name"].as_str(), back["status"].as_str(), back["deposit_count"].as_i64()), (Some("My job"), Some("confirmed"), payroll["deposit_count"].as_i64()));
    assert!(v["payers"].as_array().unwrap().iter().all(|p| p["payee"] != payee.as_str()), "listed once");
    let bad = a.post_api("/income/sources/add", &[("payee", "NOBODY".into()), ("category_id", paycheck)]).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn income_payers_can_be_found_confirmed_and_removed_from_the_app(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    a.find_payers().await;
    let v = a.get_api("/api/v1/income").await;
    assert_eq!(v["months"].as_array().unwrap().len(), 12);
    let sources = v["sources"].as_array().unwrap().clone();
    let payroll = sources.iter().find(|s| s["name"].as_str().unwrap().to_uppercase().contains("ACME")).expect("payroll is found").clone();
    let paycheck = a.category_id("Paycheck").await;
    let r = a.post_api(&format!("/income/sources/{}/confirm", payroll["id"]), &[("category_id", paycheck.to_string())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = a.get_api("/api/v1/income").await;
    let now = v["sources"].as_array().unwrap().iter().find(|s| s["id"] == payroll["id"]).unwrap().clone();
    assert_eq!((now["status"].as_str(), now["category_id"].as_i64()), (Some("confirmed"), Some(paycheck)));
    if let Some(other) = sources.iter().find(|s| s["id"] != payroll["id"]) {
        a.post_api(&format!("/income/sources/{}/remove", other["id"]), &[]).await;
        let v = a.get_api("/api/v1/income").await;
        assert!(v["sources"].as_array().unwrap().iter().all(|s| s["id"] != other["id"]));
    }
    let month = &v["months"][11];
    let parts: i64 = ["paychecks", "interest", "dividends", "other"].iter().map(|k| month[*k].as_i64().unwrap()).sum();
    assert_eq!(parts, month["total_cents"].as_i64().unwrap(), "the buckets add up to the month");
}

#[sqlx::test(migrations = "./migrations")]
async fn manual_accounts_from_the_app(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let today = a.state.cfg.today().to_string();
    let form = |name: &str, t: &str, bal: &str| vec![("name", name.to_string()), ("institution", "Loan Servicer".into()), ("account_type", t.into()), ("balance", bal.into()), ("date", today.clone())];
    for (f, why) in [(form("", "loan", "100"), "name"), (form("Loan", "spaceship", "100"), "type"), (form("Loan", "loan", "lots"), "balance")] {
        let r = a.post_api("/accounts", &f).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "bad {why}");
        assert!(r.json()["error"].is_string());
    }
    let r = a.post_api("/accounts", &form("Direct Loan", "loan", "12500")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let location = r.json()["location"].as_str().unwrap().to_string();
    let id = location.trim_start_matches("/accounts/").to_string();
    let v = a.get_api("/api/v1/accounts").await;
    let loans = v["groups"].as_array().unwrap().iter().find(|g| g["key"] == "loans").expect("a Loans group").clone();
    assert_eq!(loans["total_cents"], 1_250_000);
    assert_eq!(a.get_api("/api/v1/loans").await["owed_cents"], 1_250_000);

    let r = a.post_api(&format!("/accounts/{id}/balances"), &[("balance", "12000".into()), ("date", today.clone())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let one = a.get_api(&format!("/api/v1/accounts/{id}")).await;
    assert_eq!(one["account"]["balance_cents"], 1_200_000);
    assert_eq!(one["account"]["is_manual"], true);

    let r = a.post_api(&format!("/accounts/{id}"), &[("display_name", "Student loan".into()), ("account_type", "loan".into()), ("hidden", "1".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = a.get_api("/api/v1/accounts").await;
    assert!(v["hidden"].as_array().unwrap().iter().any(|h| h["name"] == "Student loan"), "hidden accounts move to the hidden list");
    assert!(!v["groups"].as_array().unwrap().iter().any(|g| g["key"] == "loans"));

    let synced: Uuid = a.scalar("SELECT id FROM accounts WHERE NOT is_manual LIMIT 1").await;
    let r = a.post_api(&format!("/accounts/{synced}/balances"), &[("balance", "1".into()), ("date", today)]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "synced balances come from the bank");
    let r = a.post_api(&format!("/accounts/{synced}"), &[("display_name", "x".into()), ("account_type", "spaceship".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn categories_can_be_added_renamed_and_archived_from_the_app(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let r = a.post_api("/settings/categories", &[("name", "Pets".into()), ("kind", "expense".into()), ("color", "#4f9cf0".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for (f, why) in [
        (vec![("name", "pets".to_string()), ("kind", "expense".into()), ("color", "#4f9cf0".into())], "duplicate (any case)"),
        (vec![("name", "Bad color".into()), ("kind", "expense".into()), ("color", "red".into())], "color"),
        (vec![("name", "Odd".into()), ("kind", "weird".into()), ("color", "#4f9cf0".into())], "kind"),
        (vec![("name", "x".repeat(41)), ("kind", "expense".into()), ("color", "#4f9cf0".into())], "long name"),
    ] {
        assert_eq!(a.post_api("/settings/categories", &f).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
    }
    let pets = a.category_id("Pets").await;
    a.post_api(&format!("/settings/categories/{pets}"), &[("name", "Pet care".into()), ("color", "#22aa66".into())]).await;
    let all = a.get_api("/api/v1/categories").await;
    let c = all["categories"].as_array().unwrap().iter().find(|c| c["id"] == pets).unwrap().clone();
    assert_eq!((c["name"].as_str(), c["color"].as_str()), (Some("Pet care"), Some("#22aa66")));

    a.post_api(&format!("/settings/categories/{pets}/archive"), &[("archived", "1".into())]).await;
    let o = a.get_api("/api/v1/overview").await;
    let listed = o["categories"].as_array().unwrap().iter().find(|c| c["id"] == pets).expect("still named on past transactions");
    assert_eq!(listed["archived"], true);
    a.post_api(&format!("/settings/categories/{pets}/archive"), &[("archived", "0".into())]).await;
    assert!(a.get_api("/api/v1/overview").await["categories"].as_array().unwrap().iter().any(|c| c["id"] == pets));

}

#[sqlx::test(migrations = "./migrations")]
async fn investments_report_value_gain_and_holdings(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let v = a.get_api("/api/v1/investments?p=ALL").await;
    assert_eq!(v["empty"], false);
    assert_eq!(v["period"]["key"], "ALL");
    let perf = &v["perf"];
    let (start, end, contrib, gain) = (perf["start_value_cents"].as_i64().unwrap(), perf["end_value_cents"].as_i64().unwrap(), perf["contributions_cents"].as_i64().unwrap(), perf["gain_cents"].as_i64().unwrap());
    assert_eq!(end - start, contrib + gain, "value change is what you added plus the market");
    let holdings: i64 = v["holdings"].as_array().unwrap().iter().map(|h| h["value_cents"].as_i64().unwrap()).sum();
    assert!(holdings > 0 && holdings <= end, "holdings are part of the value");
    let accounts: i64 = v["accounts"].as_array().unwrap().iter().filter_map(|x| x["value_cents"].as_i64()).sum();
    assert_eq!(accounts, end, "the accounts add up to the total");

    let one = v["accounts"][0]["id"].as_str().unwrap().to_string();
    let only = a.get_api(&format!("/api/v1/investments?p=ALL&account={one}")).await;
    assert_eq!(only["selected"], json!([one]));
    assert_eq!(only["perf"]["end_value_cents"], v["accounts"][0]["value_cents"]);
    assert_eq!(only["accounts"].as_array().unwrap().len(), v["accounts"].as_array().unwrap().len(), "the account list stays whole");
    assert_eq!(a.get_api("/api/v1/hsa").await["empty"], true, "the fake bank has no HSA");
}

#[sqlx::test(migrations = "./migrations")]
async fn investments_can_cover_some_accounts_and_keep_targets_for_them(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    // A third account, so two of them are only some.
    sqlx::query("INSERT INTO accounts (source_account_id, institution, source_name, account_type, is_manual) VALUES ('m-1', 'Mine', 'Old plan', 'retirement', true)").execute(&a.state.db).await.unwrap();
    let v = a.get_api("/api/v1/investments?p=ALL").await;
    let ids: Vec<String> = v["accounts"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect();
    assert!(ids.len() >= 3, "{ids:?}");
    assert_eq!((&v["selected"], &v["rebalance"]), (&Value::Null, &Value::Null));
    let mut alone = 0;
    for id in &ids[..2] {
        alone += a.get_api(&format!("/api/v1/investments?p=ALL&account={id}")).await["holdings"].as_array().unwrap().iter().map(|h| h["value_cents"].as_i64().unwrap()).sum::<i64>();
    }
    let two = format!("/api/v1/investments?p=ALL&account={},{}", ids[1], ids[0]);
    let both = a.get_api(&two).await;
    assert_eq!(both["selected"], json!([ids[0], ids[1]]));
    assert_eq!(both["holdings"].as_array().unwrap().iter().map(|h| h["value_cents"].as_i64().unwrap()).sum::<i64>(), alone);
    assert_eq!(a.get_api(&format!("/api/v1/investments?account={}", ids.join(","))).await["selected"], Value::Null, "every account is all of them");

    let plan = |targets: Value| json!({ "targets": targets, "pay": "deposit", "from": null, "whole": false });
    let vti = || plan(json!([{ "key": "VTI", "percent": 12.5 }]));
    let r = a.post_json("/api/v1/rebalance", json!({ "accounts": [ids[0], ids[1]], "plan": vti() }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(a.get_api(&two).await["rebalance"]["targets"][0]["percent"], 12.5, "whatever order they're listed in");
    assert_eq!(a.get_api("/api/v1/investments").await["rebalance"], Value::Null, "all of them together have their own");
    for (accounts, wrong) in [
        (json!([]), plan(json!([{ "key": "A", "percent": 60 }, { "key": "B", "percent": 41 }]))),
        (json!([]), plan(json!([{ "key": "A", "percent": -1 }]))),
        (json!([]), plan(json!([{ "key": "A", "percent": 1 }, { "key": "A", "percent": 1 }]))),
        (json!([Uuid::nil()]), vti()),
    ] {
        let r = a.post_json("/api/v1/rebalance", json!({ "accounts": accounts, "plan": wrong }), None).await;
        assert!(r.status.is_client_error(), "{wrong}: {} {}", r.status, r.body);
    }
    assert_eq!(a.get_api("/api/v1/investments").await["rebalance"], Value::Null, "nothing wrong was kept");
    a.post_json("/api/v1/rebalance", json!({ "accounts": [ids[0], ids[1]], "plan": plan(json!([])) }), None).await;
    assert_eq!(a.get_api(&two).await["rebalance"], Value::Null, "no targets clears them");
}

#[sqlx::test(migrations = "./migrations")]
async fn new_endpoints_refuse_cross_site_posts(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    for uri in ["/api/v1/trips", "/api/v1/recurring", "/accounts", "/settings/categories", "/spending/limits"] {
        let r = a
            .send(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::COOKIE, a.cookie.clone().unwrap())
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("name=x"))
                    .unwrap(),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn exports_download_as_csv(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let r = a.get("/settings/export/transactions").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/csv"));
    assert!(r.body.starts_with('\u{feff}'), "Excel on Windows reads accents only with a byte order mark");
    assert!(r.body.lines().count() > 100);
    for kind in ["balances", "holdings", "daily_holdings"] {
        let r = a.get(&format!("/settings/export/{kind}?dates=all")).await;
        assert_eq!(r.status, StatusCode::OK, "{kind}");
        assert!(r.body.lines().count() > 1, "{kind}");
    }
    assert_eq!(a.get("/settings/export/secrets").await.status, StatusCode::NOT_FOUND);
    // The button knows its file came by the cookie sent with it, and only a plain ticket is sent back.
    let r = a.get("/settings/export/file?include=transactions&dates=all&ticket=abc123").await;
    assert!(r.headers.get_all(header::SET_COOKIE).iter().any(|c| c.to_str().unwrap().starts_with("lumaurel_export_abc123=1;")));
    let r = a.get("/settings/export/file?include=transactions&dates=all&ticket=a%3Bb").await;
    assert!(!r.headers.get_all(header::SET_COOKIE).iter().any(|c| c.to_str().unwrap().contains("lumaurel_export")));
}

#[sqlx::test(migrations = "./migrations")]
async fn the_spreadsheet_has_every_tab_and_survives_lambda(db: PgPool) {
    use base64::Engine;
    let a = signed_in_with_bank(db).await;
    let mut conn = a.state.db.acquire().await.unwrap();
    let (today, tz) = (a.state.cfg.today(), a.state.cfg.tz);
    let sheets = export::everything(&mut conn, Range::default(), today, tz).await.unwrap();
    let names: Vec<&str> = sheets.iter().map(|s| s.name).collect();
    for tab in ["Transactions", "By Month", "Accounts", "Balances", "Holdings"] {
        assert!(names.contains(&tab), "{tab}: {names:?}");
    }
    assert!(sheets.iter().all(|s| !s.rows.is_empty() && s.rows.iter().all(|r| r.len() == s.columns.len())));
    // The tabs say what the app says.
    let net = a.get_api("/api/v1/overview").await["totals"]["net_worth_cents"].as_i64().unwrap();
    assert_eq!(cell(&sheets, "Accounts", "Net worth", "Balance"), Cell::Cents(net));
    let listed = a.get_api("/api/v1/transactions").await["count"].as_i64().unwrap();
    assert_eq!(sheets[0].rows.len() as i64, listed);

    // Through Lambda's JSON the file arrives whole.
    let mut ask = home_event();
    ask["rawPath"] = json!("/settings/export/file");
    ask["requestContext"]["http"]["path"] = json!("/settings/export/file");
    ask["rawQueryString"] = json!("include=spreadsheet&dates=all");
    ask["cookies"] = json!([a.cookie.clone().unwrap()]);
    let r = lambda(&a, ask).await.unwrap();
    assert_eq!((&r["statusCode"], &r["isBase64Encoded"]), (&json!(200), &json!(true)), "{r}");
    let file = base64::engine::general_purpose::STANDARD.decode(r["body"].as_str().unwrap()).unwrap();
    assert!(file.starts_with(b"PK") && file[file.len() - 22..].starts_with(b"PK\x05\x06"), "a whole zip file");
    let last = format!("xl/worksheets/sheet{}.xml", sheets.len());
    assert!(file.windows(last.len()).any(|w| w == last.as_bytes()), "a sheet for each tab");
}

/// What a tab says under `column` in the first row that starts with `first`.
fn cell(sheets: &[Sheet], tab: &str, first: &str, column: &str) -> Cell {
    let s = sheets.iter().find(|s| s.name == tab).unwrap_or_else(|| panic!("no {tab} tab"));
    let c = s.columns.iter().position(|c| c.0 == column).unwrap_or_else(|| panic!("no {column} in {tab}"));
    s.rows.iter().find(|r| r[0] == Cell::Text(first.into())).unwrap_or_else(|| panic!("no {first} in {tab}"))[c].clone()
}

#[sqlx::test(migrations = "./migrations")]
async fn exported_debts_are_negative_and_a_quiet_day_gives_the_last_balance(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today();
    let day = |ago: i64| today - chrono::Duration::days(ago);
    let (cash, card) = (plain_account(&a, "Cash", "checking").await, plain_account(&a, "Card", "credit_card").await);
    balance_on(&a, cash, 20, 100_000).await;
    balance_on(&a, cash, 2, 300_000).await;
    balance_on(&a, card, 20, -25_000).await;
    let mut conn = a.state.db.acquire().await.unwrap();
    // Ten days ago nothing was recorded, so it's what was there ten days before that.
    let on = Range { from: Some(day(10)), to: Some(day(10)) };
    let sheets = export::everything(&mut conn, on, today, a.state.cfg.tz).await.unwrap();
    assert_eq!(cell(&sheets, "Accounts", "Cash", "Balance"), Cell::Cents(100_000));
    assert_eq!(cell(&sheets, "Accounts", "Cash", "As of"), Cell::Date(day(20)));
    assert_eq!(cell(&sheets, "Accounts", "Card", "Balance"), Cell::Cents(-25_000));
    assert_eq!(cell(&sheets, "Accounts", "Net worth", "Balance"), Cell::Cents(75_000));
    assert!(sheets.iter().all(|s| s.name != "By Month"), "empty tabs are left out");
    assert_eq!(sheets[0].rows, [[Cell::Text("No transactions in these dates".into())]]);
    let csv = a.get(&format!("/settings/export/balances?from={0}&to={0}", day(10))).await.body;
    assert_eq!(csv.lines().count(), 3, "{csv}");
    assert!(csv.contains("-250.00") && csv.contains(&day(20).to_string()), "{csv}");
}

#[sqlx::test(migrations = "./migrations")]
async fn exported_split_parts_are_what_their_categories_are(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let acct = plain_account(&a, "Cash", "checking").await;
    let pay = plain_txn(&a, acct, 3, 90_000, "ACME PAYROLL", "income").await;
    let (salary, health) = (a.category_id("Paycheck").await, a.category_id("Health").await);
    sqlx::query("INSERT INTO transaction_splits (transaction_id, amount_cents, position, category_id) VALUES ($1, 100000, 0, $2), ($1, -10000, 1, $3)")
        .bind(pay).bind(salary).bind(health).execute(&a.state.db).await.unwrap();
    let trip: i64 = a.scalar("INSERT INTO trips (name) VALUES ('Coast') RETURNING id").await;
    let meal = plain_txn(&a, acct, 2, -4_000, "ZORBLAT CAFÉ", "expense").await;
    sqlx::query("UPDATE transactions SET trip_id = $1 WHERE id = $2").bind(trip).bind(meal).execute(&a.state.db).await.unwrap();

    let all = a.get("/settings/export/transactions").await.body;
    let line = |text: &str| all.lines().find(|l| l.contains(text)).unwrap_or_else(|| panic!("no {text}: {all}")).to_string();
    assert!(line(",1000.00,").contains("Paycheck,Income,Income"), "{all}");
    assert!(line(",-100.00,").contains("Health,Expense,Spending"), "{all}");
    assert!(line("ZORBLAT").contains("Uncategorized,Expense,Spending,Coast") && line("ZORBLAT").contains('É'), "{all}");

    // The Transactions page's filters, as its Export button sends them.
    let found = a.get(&format!("/settings/export/transactions?category={health}")).await.body;
    assert_eq!(found.lines().count(), 2, "only that part: {found}");
    assert_eq!(a.get("/settings/export/transactions?q=zorblat").await.body.lines().count(), 2);
    // Also in a category: listed there, but its money is counted in its own.
    let dining = a.category_id("Dining").await;
    sqlx::query("UPDATE transactions SET category_id = $1, also_category_ids = ARRAY[$2] WHERE id = $3").bind(dining).bind(health).bind(meal).execute(&a.state.db).await.unwrap();
    let found = a.get(&format!("/settings/export/transactions?category={health}")).await.body;
    assert!(found.lines().any(|l| l.contains("ZORBLAT") && l.contains("Counted in Dining")), "{found}");
    // An account whose purchases you leave out of spending says so.
    sqlx::query("UPDATE accounts SET include_in_spending = false").execute(&a.state.db).await.unwrap();
    assert!(a.get("/settings/export/transactions?q=zorblat").await.body.contains("Dining,Expense,Not counted"));
    // Opened in the app again, the file's columns are found.
    let header: Vec<String> = all.trim_start_matches('\u{feff}').lines().next().unwrap().split(',').map(String::from).collect();
    let m = lumaurel::imports::mappings::guess_txn(&header);
    assert_eq!((m.date.as_deref(), m.payee.as_deref(), m.amount.as_deref(), m.description.as_deref()), (Some("Date"), Some("Merchant"), Some("Amount"), Some("Bank description")));
}

#[sqlx::test(migrations = "./migrations")]
async fn exported_holdings_have_typed_costs_and_go_back_in_time(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today();
    let acct = plain_account(&a, "Broker", "brokerage").await;
    let coin: i64 = a.scalar("INSERT INTO securities (source_key, symbol, name, security_type) VALUES ('t:eth', 'ETH', 'Ethereum', 'crypto') RETURNING id").await;
    for (ago, shares, cents) in [(40, 1, 5_000i64), (1, 2, 20_000)] {
        let day = today - chrono::Duration::days(ago);
        sqlx::query("INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, market_value_cents, source) VALUES ($1, $2, $3, $4, $5, 'plaid')")
            .bind(acct).bind(coin).bind(day).bind(shares).bind(cents).execute(&a.state.db).await.unwrap();
        balance_on(&a, acct, ago, cents).await;
    }
    assert_eq!(a.post_api(&format!("/accounts/{acct}/cost"), &[("security_id", coin.to_string()), ("cost", "150".into())]).await.status, StatusCode::OK);
    let now = a.get("/settings/export/holdings").await.body;
    assert!(now.contains(",200.00,75.00,150.00,You,50.00,"), "{now}");
    let before = (today - chrono::Duration::days(30)).to_string();
    let then = a.get(&format!("/settings/export/holdings?to={before}")).await.body;
    assert_eq!(then.lines().count(), 2);
    assert!(then.contains(",50.00,") && !then.contains(",200.00,"), "{then}");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_export_that_gives_nothing_says_why_and_keeps_the_dates(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    for (asked, why, says) in [
        ("from=2026-05-02&to=2026-05-01", "order", "From must be before To"),
        ("from=soon&to=", "dates", "Check the dates"),
        ("from=&to=", "none", "Choose a date"),
        ("from=1990-01-01&to=1990-01-31", "empty", "nothing from those dates"),
    ] {
        for include in ["spreadsheet", "transactions"] {
            let r = a.get(&format!("/settings/export/file?include={include}&dates=custom&{asked}")).await;
            assert_eq!(r.status, StatusCode::SEE_OTHER, "{include} {asked}");
            let back = r.location().to_string();
            assert!(back.contains(&format!("include={include}&dates=custom&{asked}&problem={why}")), "{back}");
            assert!(a.get(&back).await.body.replace("&#39;", "'").contains(says), "{back}");
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn rules_can_be_added_and_reapplied(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let travel = a.category_id("Travel").await;
    let r = a
        .post_form(
            "/settings/rules",
            &[("field", "payee".into()), ("match", "contains".into()), ("pattern", "uber".into()), ("set_category_id", travel.to_string()), ("enabled", "1".into())],
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let cats: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT DISTINCT category_id FROM transactions WHERE description_raw LIKE 'UBER%'").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(cats, vec![Some(travel)]);
    let bad = a.post_form("/settings/rules", &[("field", "payee".into()), ("match", "regex".into()), ("pattern", "(".into()), ("set_category_id", travel.to_string())]).await;
    assert_eq!(bad.status, StatusCode::SEE_OTHER, "a plain form post goes back with the error");
    let n: i64 = a.scalar("SELECT count(*) FROM category_rules WHERE pattern = '('").await;
    assert_eq!(n, 0);
}

// ---- Trips, names, recurring, rules (the React app) -------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn trips_group_transactions_and_total_them(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE amount_cents < 0 AND kind = 'expense' ORDER BY posted_date DESC LIMIT 3")
        .fetch_all(&a.state.db)
        .await
        .unwrap();
    let spent: i64 = sqlx::query_scalar("SELECT -sum(amount_cents)::bigint FROM transactions WHERE id = ANY($1)").bind(&ids).fetch_one(&a.state.db).await.unwrap();
    let mut form = vec![("name", "Austin".to_string()), ("start_date", "2026-01-10".into()), ("end_date", "2026-01-12".into())];
    form.extend(ids.iter().map(|i| ("ids", i.to_string())));
    let r = a.post_api("/api/v1/trips", &form).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["id"].as_i64().unwrap();
    let list = a.get_api("/api/v1/trips").await;
    assert_eq!(list["trips"][0]["total_cents"], spent);
    assert_eq!(list["trips"][0]["count"], 3);
    let one = a.get_api(&format!("/api/v1/trips/{id}")).await;
    assert_eq!(one["rows"].as_array().unwrap().len(), 3);
    assert_eq!(one["rows"][0]["trip_name"], "Austin");

    a.post_api("/api/v1/trips/remove", &[("ids", ids[0].to_string())]).await;
    assert_eq!(a.get_api(&format!("/api/v1/trips/{id}")).await["trip"]["count"], 2);

    let bad = a.post_api("/api/v1/trips", &[("name", "Backwards".into()), ("start_date", "2026-02-02".into()), ("end_date", "2026-02-01".into())]).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);

    a.post_api(&format!("/api/v1/trips/{id}/delete"), &[]).await;
    let left: i64 = a.scalar("SELECT count(*) FROM transactions WHERE trip_id IS NOT NULL").await;
    assert_eq!(left, 0, "deleting a trip keeps its transactions, ungrouped");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE id = ANY($1)").bind(&ids).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(kept, 3);
}

#[sqlx::test(migrations = "./migrations")]
async fn renaming_one_or_every_transaction_from_a_merchant(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE description_raw = 'VERIZON WIRELESS' ORDER BY posted_date").fetch_all(&a.state.db).await.unwrap();
    assert!(ids.len() >= 2);
    let titles = |v: &Value| v["rows"].as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();

    let r = a.post_api(&format!("/api/v1/transactions/{}/rename", ids[0]), &[("name", "March phone".into()), ("scope", "one".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let found = titles(&a.get_api("/api/v1/transactions?q=march+phone").await);
    assert_eq!(found, vec!["March phone"], "your names are searchable");

    a.post_api(&format!("/api/v1/transactions/{}/rename", ids[1]), &[("name", "Phone bill".into()), ("scope", "merchant".into())]).await;
    let all = titles(&a.get_api("/api/v1/transactions?q=verizon").await);
    assert_eq!(all.len(), ids.len());
    assert!(all.iter().all(|t| t == "Phone bill"), "renaming the merchant replaces one-off names too: {all:?}");

    a.post_api(&format!("/api/v1/transactions/{}/rename", ids[1]), &[("name", "".into()), ("scope", "merchant".into())]).await;
    assert!(titles(&a.get_api("/api/v1/transactions?q=verizon").await).iter().all(|t| t != "Phone bill"));

    let long = a.post_api(&format!("/api/v1/transactions/{}/rename", ids[0]), &[("name", "x".repeat(101)), ("scope", "one".into())]).await;
    assert_eq!(long.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn recurring_bills_drive_upcoming_and_suggestions_can_be_dismissed(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let today = a.state.cfg.today();
    let next = (today + chrono::Duration::days(3)).to_string();
    let r = a
        .post_api(
            "/api/v1/recurring",
            &[("name", "Gym".into()), ("amount", "45".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", next.clone())],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let o = a.get_api("/api/v1/overview").await;
    let gym = o["upcoming"].as_array().unwrap().iter().find(|u| u["name"] == "Gym").expect("confirmed items show in Upcoming");
    assert_eq!((gym["amount_cents"].as_i64(), gym["confirmed"].as_bool(), gym["date"].as_str()), (Some(-4500), Some(true), Some(next.as_str())));

    let page = a.get_api("/api/v1/recurring").await;
    let s = page["suggestions"].as_array().unwrap().iter().find(|s| s["payee"].as_str().unwrap().contains("ACME")).expect("payroll is suggested").clone();
    assert_eq!(s["cadence"], "semimonthly");
    a.post_api("/api/v1/recurring/dismiss", &[("payee", s["payee"].as_str().unwrap().into()), ("name", "Payroll".into())]).await;
    let page = a.get_api("/api/v1/recurring").await;
    assert!(!page["suggestions"].as_array().unwrap().iter().any(|x| x["payee"] == s["payee"]), "dismissed for good");
    assert!(!page["items"].as_array().unwrap().iter().any(|x| x["payee"] == s["payee"]), "and not moved up to Tracking");
    let o = a.get_api("/api/v1/overview").await;
    assert!(!o["upcoming"].as_array().unwrap().iter().any(|u| u["name"].as_str().unwrap().contains("Acme")), "and gone from Upcoming");

    let bad = a.post_api("/api/v1/recurring", &[("name", "X".into()), ("amount", "1".into()), ("cadence", "hourly".into()), ("next_date", next)]).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn rules_answer_the_react_app_in_json(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let travel = a.category_id("Travel").await;
    let r = a
        .post_api("/settings/rules", &[("field", "payee".into()), ("match", "contains".into()), ("pattern", "uber".into()), ("set_category_id", travel.to_string()), ("enabled", "1".into())])
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json()["message"].as_str().unwrap().contains("recategorized"));
    let rules = a.get_api("/api/v1/rules").await;
    let rule = rules["rules"].as_array().unwrap().iter().find(|r| r["pattern"] == "UBER").unwrap().clone();
    assert!(rule["match_count"].as_i64().unwrap() > 0);

    a.post_api(&format!("/api/v1/rules/{}/toggle", rule["id"]), &[]).await;
    let off = a.get_api("/api/v1/rules").await;
    assert_eq!(off["rules"].as_array().unwrap().iter().find(|r| r["id"] == rule["id"]).unwrap()["enabled"], false);

    let bad = a.post_api("/settings/rules", &[("field", "payee".into()), ("match", "regex".into()), ("pattern", "(".into()), ("set_category_id", travel.to_string())]).await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(bad.json()["error"].is_string());
}

#[sqlx::test(migrations = "./migrations")]
async fn demo_mode_shows_only_made_up_data(db: PgPool) {
    let mut a = signed_in_with_bank(db.clone()).await;
    // A run that failed leaves its demo database behind; don't let this one reuse it.
    let name: String = a.scalar("SELECT left(current_database()::text, 58) || '_demo'").await;
    let drop_demo = format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)");
    sqlx::query(&drop_demo).execute(&db).await.unwrap();
    // Something only the real data has, in every place a name can live.
    for sql in [
        "UPDATE accounts SET display_name = 'Zebra Secret Account'",
        "UPDATE transactions SET display_name = 'Zebra Secret Merchant'",
        "INSERT INTO trips (name) VALUES ('Zebra Secret Trip')",
    ] {
        sqlx::query(sql).execute(&db).await.unwrap();
    }
    let pages = ["/api/v1/overview", "/api/v1/transactions", "/api/v1/accounts", "/api/v1/trips", "/api/v1/investments?p=1Y", "/api/v1/sidebar", "/settings/connections", "/settings/export/transactions"];
    assert!(a.get("/api/v1/transactions").await.body.contains("Zebra Secret"));
    let real = a.cookie.clone().unwrap();
    a.cookie = Some(format!("{real}; lumaurel_demo=1"));
    for page in pages {
        let r = a.get(page).await;
        if r.status != StatusCode::OK {
            let demo = lumaurel::demo::Demo::new(&a.state).prepare().await;
            panic!("{page}: {:?}", demo.err().map(|e| format!("{e:#}")));
        }
        assert!(!r.body.contains("Zebra Secret"), "{page} shows real data");
    }
    let accounts = a.get("/api/v1/accounts").await.body;
    assert!(accounts.contains("Northwind") && accounts.contains("Harbor") && !accounts.contains("Chase"), "{accounts}");
    let o = a.get("/api/v1/overview").await.json();
    assert!(o["uncategorized"].is_number() && !o["accounts"].as_array().unwrap().is_empty());
    assert!(a.get("/settings/connections").await.body.contains("Demo mode: everything here is made up"));
    assert!(!a.get("/settings/connections").await.body.contains(r#"pill warn">"#), "demo balances are current");
    assert!(a.get("/settings/security").await.body.contains("Turn off demo mode"));
    // Changes made while in the demo stay there.
    assert_eq!(a.post_form("/settings/coverage/watch", &[("name", "Demo Only Bank".to_string())]).await.status, StatusCode::SEE_OTHER);
    a.cookie = Some(real);
    assert!(!a.get("/settings/connections").await.body.contains("Demo Only Bank"));
    assert!(a.get("/api/v1/transactions").await.body.contains("Zebra Secret"));
    // Everything the pretend bank made is there, so it doesn't depend on the build day.
    let tz = a.state.cfg.tz;
    let date = lumaurel::demo::data_date(a.state.cfg.today());
    let bank = FakeSimpleFin::new(date, lumaurel::demo::HISTORY_DAYS, tz);
    let url = fake_simplefin::ACCESS_URL.replace("user:pass@", "") + "/accounts?pending=1";
    let auth = vec![("Authorization".into(), "Basic dXNlcjpwYXNz".into())];
    let body = bank.call("GET", &url, auth, None, std::time::Duration::from_secs(1)).await.unwrap().body;
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    let made: usize = json["accounts"].as_array().unwrap().iter().map(|x| x["transactions"].as_array().unwrap().len()).sum();
    let demo = lumaurel::demo::Demo::new(&a.state);
    demo.prepare().await.unwrap();
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions").fetch_one(&demo.state().db).await.unwrap();
    assert_eq!(stored, made as i64);
    // Old demo data is rebuilt from scratch.
    let demo = lumaurel::demo::Demo::new(&a.state);
    demo.prepare().await.unwrap();
    let demo_db = demo.state().db;
    sqlx::query("UPDATE app_settings SET value = to_jsonb('2000-01-01'::text) WHERE key = 'demo_built'").execute(&demo_db).await.unwrap();
    let again = lumaurel::demo::Demo::new(&a.state);
    again.prepare().await.unwrap();
    let watched: i64 = sqlx::query_scalar("SELECT count(*) FROM watched_institutions").fetch_one(&again.state().db).await.unwrap();
    assert_eq!(watched, 0, "rebuilt");
    // The test database is dropped by sqlx; the demo one beside it is ours to remove.
    sqlx::query(&drop_demo).execute(&db).await.unwrap();
}

// ---- CSV import -----------------------------------------------------------------------

async fn manual_account(a: &App, kind: &str, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO accounts (source_account_id, institution, source_name, account_type, type_locked, is_manual, include_in_spending, display_order)
         VALUES ($1, 'Manual', $2, $3, true, true, false, 1) RETURNING id",
    )
    .bind(format!("manual:{}", Uuid::new_v4()))
    .bind(name)
    .bind(kind)
    .fetch_one(&a.state.db)
    .await
    .unwrap()
}

async fn display_balance(a: &App, id: Uuid) -> Option<i64> {
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::models::Account::find(&mut conn, id).await.unwrap().unwrap().display_cents()
}

fn import_req(account_id: Uuid, kind: &str, csv: &str) -> ImportRequest {
    ImportRequest {
        account_id,
        kind: kind.into(),
        csv: csv.into(),
        mapping: None,
        as_of_date: None,
        balance: None,
        balance_from_holdings: false,
        dry_run: false,
        save_mapping: false,
        file_name: None,
    }
}


#[sqlx::test(migrations = "./migrations")]
async fn csv_imports_transactions_without_duplicates(db: PgPool) {
    let a = app(db);
    let loan = manual_account(&a, "loan", "Student loan").await;
    let csv = "Date,Description,Amount\n2026-10-05,Payment - Thank you,350.00\n2026-11-01,Interest,-42.18\n";
    let mut req = import_req(loan, "transactions", csv);
    req.balance = Some(1_845_022);
    req.as_of_date = Some(chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap());
    let r = importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    assert_eq!(r.added, 2);
    let r = importer::run(&a.state.db, &a.state.cfg, import_req(loan, "transactions", csv)).await.unwrap();
    assert_eq!(r.added, 0);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(loan).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(n, 2);
    assert_eq!(display_balance(&a, loan).await, Some(1_845_022));
}

#[sqlx::test(migrations = "./migrations")]
async fn csv_imports_hsa_holdings_and_their_total_as_the_balance(db: PgPool) {
    let a = app(db);
    let hsa = manual_account(&a, "hsa", "HSA").await;
    let csv = "Symbol,Description,Shares,Price,Market Value,Cost Basis\nVTI,Vanguard Total Stock Market,12.5,290.10,3626.25,3000\n";
    let mut req = import_req(hsa, "holdings", csv);
    req.as_of_date = Some(chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap());
    req.balance_from_holdings = true;
    let r = importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    assert_eq!(r.holdings, 1);
    assert_eq!(display_balance(&a, hsa).await, Some(362_625));
}

#[sqlx::test(migrations = "./migrations")]
async fn dry_run_changes_nothing(db: PgPool) {
    let a = app(db);
    let loan = manual_account(&a, "loan", "Student loan").await;
    let mut req = import_req(loan, "transactions", "Date,Description,Amount\n2026-10-05,Payment,350.00\n");
    req.dry_run = true;
    importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(loan).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(n, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn csv_upload_in_the_app_checks_columns_then_imports(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let loan = manual_account(&a, "loan", "Student loan").await;
    let boundary = "XBOUNDARY";
    let csv = "Date,Description,Amount\n11/21/2026,Payment,350.00\n";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"account_id\"\r\n\r\n{loan}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"kind\"\r\n\r\ntransactions\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.csv\"\r\nContent-Type: text/csv\r\n\r\n{csv}\r\n--{boundary}--\r\n"
    );
    let r = a
        .send(a.req("POST", "/settings/import/inspect").header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}")).body(Body::from(body)).unwrap())
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("Check columns"));
    let pairs = [
        ("account_id", loan.to_string()),
        ("kind", "transactions".into()),
        ("csv", csv.into()),
        ("mapping[date]", "Date".into()),
        ("mapping[description]", "Description".into()),
        ("mapping[amount]", "Amount".into()),
        ("mapping[date_order]", "MDY".into()),
        ("mapping[negate]", "0".into()),
        ("commit_action", "import".into()),
    ];
    let body = pairs.iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&");
    let r = a.send(a.req("POST", "/settings/import").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(body)).unwrap()).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(loan).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(n, 1);
}

// ---- Home screen app -------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn kept_signed_in_sessions_last_90_days_but_recovery_sessions_never_do(db: PgPool) {
    let a = app(db);
    let mut conn = a.state.db.acquire().await.unwrap();
    sessions::start(&mut conn, &a.state.keys.sessions, None, false, true, None).await.unwrap();
    sessions::start(&mut conn, &a.state.keys.sessions, None, true, true, None).await.unwrap();
    let rows: Vec<(bool, bool, i64)> = sqlx::query_as(
        "SELECT restricted, trusted, round(extract(epoch FROM expires_at - created_at) / 86400)::bigint FROM owner_sessions ORDER BY restricted",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    // Restricted sessions (recovery code / one-time link) last 15 minutes.
    assert_eq!(rows, vec![(false, true, 90), (true, false, 0)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_app_shell_is_served_for_the_home_screen(db: PgPool) {
    let a = app(db);
    let sw = a.get("/sw.js").await;
    assert_eq!(sw.status, StatusCode::OK);
    assert!(sw.body.contains("clear-pages"));
    assert_eq!(sw.headers.get(header::CACHE_CONTROL).unwrap(), "no-store", "a new service worker is picked up right away");
    assert_eq!(a.get("/offline.html").await.status, StatusCode::OK);
    assert!(a.get("/manifest.webmanifest").await.body.contains("standalone"));
    has_a_passkey(&a).await;
    let login = a.get("/login").await;
    assert!(login.body.contains("apple-touch-startup-image"));
    assert!(login.body.contains("data-passkey-remember"));
    for path in ["/splash/1179x2556-light.png", "/splash/1179x2556-dark.png", "/icons/icon-512.png"] {
        assert_eq!(a.get(path).await.status, StatusCode::OK, "{path}");
    }
}

async fn has_a_passkey(a: &App) {
    sqlx::query("INSERT INTO passkeys (credential_id, passkey, device_label) VALUES ('test', '{}', 'Test')").execute(&a.state.db).await.unwrap();
}

// ---- Added in the Expense_Tracker build: data retention, coverage, device enrollment ----

#[sqlx::test(migrations = "./migrations")]
async fn a_vanished_pending_charge_is_archived_not_lost(db: PgPool) {
    let a = app(db);
    a.load_fake_bank().await;
    // A pending charge the bank later stops reporting (voided), with a split on it.
    let account: Uuid = a.scalar("SELECT id FROM accounts WHERE account_type = 'checking' ORDER BY created_at LIMIT 1").await;
    let txn: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, pending, kind, source)
         VALUES ($1, 'PENDING-GONE', current_date - 1, -4200, 'HOLD AT GAS STATION', true, 'expense', 'simplefin') RETURNING id",
    )
    .bind(account)
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    let before: i64 = a.scalar("SELECT count(*) FROM transactions").await;
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Cron).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions").await, before - 1, "no longer counted in totals");
    let (reason, amount): (String, i64) = sqlx::query_as(
        "SELECT reason, (row_data->>'amount_cents')::bigint FROM archived_transactions WHERE transaction_id = $1",
    )
    .bind(txn)
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    assert_eq!(reason, "voided_by_provider");
    assert_eq!(amount, -4200, "the full row is kept");
}

#[sqlx::test(migrations = "./migrations")]
async fn coverage_lists_what_arrived_and_watched_institutions(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    // With nothing watched, every institution that synced is listed on its own.
    let r = a.get("/settings/connections").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("Wealthfront"), "synced institutions show without being listed");
    assert!(r.body.contains(" up to date</span>"));
    const NOT_LINKED: &str = r#"pill danger">Not linked"#;
    assert!(!r.body.contains(NOT_LINKED));
    let accounts: i64 = a.scalar("SELECT count(*) FROM accounts WHERE NOT hidden").await;
    assert!(accounts > 0);
    assert!(r.body.matches("SimpleFIN").count() >= accounts as usize, "each account appears with its source");

    // Watching one that never linked shows it as missing; duplicates are ignored.
    let r = a.post_form("/settings/coverage/watch", &[("name", "Nelnet Student Loans".to_string())]).await;
    assert_eq!(r.location(), "/settings/connections");
    a.post_form("/settings/coverage/watch", &[("name", " nelnet student loans ".to_string())]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM watched_institutions").await, 1);
    let r = a.post_form("/settings/coverage/watch", &[("name", "  ".to_string())]).await;
    assert_eq!(r.location(), "/settings/connections");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM watched_institutions").await, 1, "a blank name is refused");
    let body = a.get("/settings/connections").await.body;
    assert!(body.contains("Nelnet Student Loans") && body.contains(NOT_LINKED));

    // Watching one that did sync groups its accounts under the watched name.
    a.post_form("/settings/coverage/watch", &[("name", "wealth front".to_string())]).await;
    let body = a.get("/settings/connections").await.body;
    assert!(body.contains("Stop watching") && body.matches("<b>wealth front</b>").count() == 1 && !body.contains("<b>Wealthfront</b>"));

    let id: i64 = a.scalar("SELECT id FROM watched_institutions WHERE name = 'Nelnet Student Loans'").await;
    a.post_form(&format!("/settings/coverage/watch/{id}/remove"), &[]).await;
    assert!(!a.get("/settings/connections").await.body.contains(NOT_LINKED), "removed from the list");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_one_time_link_lets_a_second_device_add_its_own_passkey(db: PgPool) {
    let mut a = app(db);
    // Only a signed-in owner can make a link.
    let r = a.send(a.req("POST", "/settings/security/enroll_link").body(Body::empty()).unwrap()).await;
    assert_eq!(r.location(), "/login");
    a.sign_in().await;
    let r = a.send(a.req("POST", "/settings/security/enroll_link").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("<svg"), "shows a QR code");
    let token = r.body.split("/enroll?token=").nth(1).unwrap().split(['"', '<', '&']).next().unwrap().to_string();

    // The phone (no cookie) opens the link: GET only shows a button and uses nothing up.
    a.cookie = None;
    let r = a.get(&format!("/enroll?token={token}")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Continue"));
    let r = a.post_form("/enroll", &[("token", token.clone())]).await;
    assert_eq!(r.location(), "/recover/passkey");
    a.cookie = r.set_cookie("lumaurel_session");
    assert_eq!(a.get("/").await.location(), "/recover/passkey", "the link only allows adding a passkey");
    let r = a.post_json("/settings/security/passkeys/options", json!({}), None).await;
    assert_eq!(r.status, StatusCode::OK, "it can start passkey registration: {}", r.body);

    // Single use.
    a.cookie = None;
    let r = a.post_form("/enroll", &[("token", token)]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_machine_can_sync_with_the_x_sync_secret_header(db: PgPool) {
    let fake = Arc::new(FakeSimpleFin::new(Config::for_tests().today(), 30, Config::for_tests().tz));
    let a = app_with(db, fake.clone());
    lumaurel::sync::connections::connect_simplefin(&a.state.db, &a.state.cfg, fake.as_ref(), &fake_simplefin::setup_token()).await.unwrap();
    let send = |secret: String| {
        a.send(
            Request::builder()
                .method("POST")
                .uri("/api/sync")
                .header("x-sync-secret", secret)
                .header(header::ACCEPT, "application/json")
                .body(Body::empty())
                .unwrap(),
        )
    };
    assert_eq!(send("wrong".into()).await.status, StatusCode::UNAUTHORIZED);
    let r = send(a.state.cfg.sync_secret.clone().unwrap()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "ok");
}

// ---- AWS Lambda (src/lambda.rs) --------------------------------------------------

async fn lambda(a: &App, event: Value) -> Result<Value, lambda_runtime::Error> {
    let event = lambda_runtime::LambdaEvent::new(event, lambda_runtime::Context::default());
    lumaurel::lambda::handle(a.state.clone(), a.router.clone(), event).await
}

/// The events deploy/deploy.sh sends to a new version before giving it traffic.
fn home_event() -> Value {
    serde_json::from_str(include_str!("../deploy/smoke/home.json")).unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn lambda_web_requests_need_sign_in(db: PgPool) {
    let a = app(db);
    let r = lambda(&a, home_event()).await.unwrap();
    assert_eq!(r["statusCode"], 303, "{r}");
    assert!(r["headers"]["location"].as_str().unwrap().starts_with("/login"), "{r}");
    let r = lambda(&a, serde_json::from_str(include_str!("../deploy/smoke/overview.json")).unwrap()).await.unwrap();
    assert_eq!(r["statusCode"], 401, "{r}");

    // Images survive the trip through Lambda's JSON.
    let mut icon = home_event();
    icon["rawPath"] = json!("/apple-touch-icon.png");
    icon["requestContext"]["http"]["path"] = json!("/apple-touch-icon.png");
    let r = lambda(&a, icon).await.unwrap();
    assert_eq!((&r["statusCode"], &r["isBase64Encoded"]), (&json!(200), &json!(true)));
}

#[sqlx::test(migrations = "./migrations")]
async fn lambda_rate_limits_cannot_be_dodged_with_a_forged_address(db: PgPool) {
    let a = app(db);
    let attempt = |aws_saw: &str, claimed: String| {
        let mut e = home_event();
        e["rawPath"] = json!("/api/sync");
        e["requestContext"]["http"]["path"] = json!("/api/sync");
        e["requestContext"]["http"]["method"] = json!("POST");
        e["requestContext"]["http"]["sourceIp"] = json!(aws_saw);
        e["headers"]["x-forwarded-for"] = json!(claimed);
        e["headers"]["x-sync-secret"] = json!("wrong");
        e
    };
    for i in 0..5 {
        let r = lambda(&a, attempt("192.0.2.1", format!("198.51.100.{i}"))).await.unwrap();
        assert_eq!(r["statusCode"], 401, "{r}");
    }
    let r = lambda(&a, attempt("192.0.2.1", "198.51.100.99".into())).await.unwrap();
    assert_eq!(r["statusCode"], 429, "{r}");
    // Someone else isn't blocked, even when the visitor above is named in their header.
    let r = lambda(&a, attempt("2001:db8::7", "192.0.2.1".into())).await.unwrap();
    assert_eq!(r["statusCode"], 401, "{r}");
}

#[sqlx::test(migrations = "./migrations")]
async fn lambda_runs_the_scheduled_sync_but_not_for_web_visitors(db: PgPool) {
    let fake = Arc::new(FakeSimpleFin::new(Config::for_tests().today(), 30, Config::for_tests().tz));
    let a = app_with(db, fake.clone());
    lumaurel::sync::connections::connect_simplefin(&a.state.db, &a.state.cfg, fake.as_ref(), &fake_simplefin::setup_token()).await.unwrap();
    let runs = async || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sync_runs WHERE trigger = 'cron'").fetch_one(&a.state.db).await.unwrap();

    let mut web = home_event();
    web["task"] = json!("sync");
    web["body"] = json!(r#"{"task":"sync"}"#);
    assert_eq!(lambda(&a, web).await.unwrap()["statusCode"], 303);
    assert!(lambda(&a, json!({ "task": "other" })).await.is_err());
    assert_eq!(runs().await, 0);

    let r = lambda(&a, json!({ "task": "sync" })).await.unwrap();
    assert_eq!(r["status"], "ok", "{r}");
    assert_eq!(runs().await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn accounts_can_be_renamed_retyped_and_reordered_at_once(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let rows: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, source_name, account_type FROM accounts WHERE NOT hidden ORDER BY display_order, created_at").fetch_all(&a.state.db).await.unwrap();
    assert!(rows.len() >= 3);
    // Reverse the order, rename the (new) first one, and turn the last one into a loan.
    let mut list: Vec<Value> = rows.iter().rev().map(|(id, name, t)| json!({ "id": id, "name": name, "account_type": t })).collect();
    list[0]["name"] = json!("  My renamed account  ");
    let last = list.len() - 1;
    list[last]["account_type"] = json!("loan");
    let r = a.post_json("/api/v1/accounts/arrange", json!({ "accounts": list }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    let after: Vec<(Uuid, Option<String>, String, bool)> =
        sqlx::query_as("SELECT id, display_name, account_type, type_locked FROM accounts WHERE NOT hidden ORDER BY display_order, created_at").fetch_all(&a.state.db).await.unwrap();
    let want: Vec<Uuid> = rows.iter().rev().map(|r| r.0).collect();
    assert_eq!(after.iter().map(|r| r.0).collect::<Vec<_>>(), want, "saved in the new order");
    assert_eq!(after[0].1.as_deref(), Some("My renamed account"), "trimmed and saved");
    assert_eq!(after[1].1, None, "an unchanged name stays the institution's");
    assert_eq!((after[last].2.as_str(), after[last].3), ("loan", true), "the new type is kept through syncs");

    // A sync keeps all of it.
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Cron).await.unwrap();
    let synced: Vec<(Uuid, Option<String>, String)> =
        sqlx::query_as("SELECT id, display_name, account_type FROM accounts WHERE NOT hidden ORDER BY display_order, created_at").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(synced.iter().map(|r| r.0).collect::<Vec<_>>(), want);
    assert_eq!(synced[0].1.as_deref(), Some("My renamed account"));
    assert_eq!(synced[last].2, "loan");

    // Bad input changes nothing.
    let mut bad = list.clone();
    bad[0]["account_type"] = json!("piggy_bank");
    assert_eq!(a.post_json("/api/v1/accounts/arrange", json!({ "accounts": bad }), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut twice = list.clone();
    twice[1] = twice[0].clone();
    assert_eq!(a.post_json("/api/v1/accounts/arrange", json!({ "accounts": twice }), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let mut gone = list.clone();
    gone[0]["id"] = json!(Uuid::new_v4());
    assert_eq!(a.post_json("/api/v1/accounts/arrange", json!({ "accounts": gone }), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let still: Option<String> = sqlx::query_scalar("SELECT display_name FROM accounts WHERE id = $1").bind(want[0]).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(still.as_deref(), Some("My renamed account"), "a rejected save is all or nothing");

    // The API lists accounts in the saved order, with each type's group.
    let page = a.get_api("/api/v1/accounts").await;
    assert_eq!(page["types"].as_array().unwrap().iter().find(|t| t["key"] == "credit_card").unwrap()["group"], "credit");
    for g in page["groups"].as_array().unwrap() {
        let pos: Vec<usize> = g["accounts"].as_array().unwrap().iter().filter_map(|x| want.iter().position(|w| json!(w) == x["id"])).collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "each group lists its accounts in the saved order");
    }
}

/// Copies an account (with its balances, transactions and holdings) into another connection,
/// the way a second source would bring in the same real account. Returns the copy's id.
async fn copy_account_into(db: &PgPool, from: Uuid, connection: Uuid, name: &str) -> Uuid {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO accounts (connection_id, source_account_id, institution, source_name, account_type, include_in_spending, currency, display_order)
         SELECT $2, 'copy-' || id, institution, $3, account_type, include_in_spending, currency, display_order + 1000 FROM accounts WHERE id = $1 RETURNING id",
    )
    .bind(from)
    .bind(connection)
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap();
    for table in ["balance_snapshots", "transactions", "holding_snapshots"] {
        let cols: String = sqlx::query_scalar(
            "SELECT string_agg(quote_ident(column_name), ',') FROM information_schema.columns
             WHERE table_name = $1 AND column_name NOT IN ('id', 'account_id') AND is_generated = 'NEVER'",
        )
        .bind(table)
        .fetch_one(db)
        .await
        .unwrap();
        sqlx::query(&format!("INSERT INTO {table} (account_id, {cols}) SELECT $1, {cols} FROM {table} WHERE account_id = $2"))
            .bind(id)
            .bind(from)
            .execute(db)
            .await
            .unwrap();
    }
    id
}

/// Net worth (and its parts), this month's spending, and every transaction's count and sum.
async fn totals(a: &App) -> (Value, Value, Value, Value, Value) {
    let o = a.get_api("/api/v1/overview").await;
    // Last month: on the 1st this one is still empty.
    let last = lumaurel::util::add_months(a.state.cfg.today(), -1);
    let s = a.get_api(&format!("/api/v1/spending?month={}", last.format("%Y-%m"))).await;
    let t = a.get_api("/api/v1/transactions").await;
    (o["totals"].clone(), s["total_cents"].clone(), t["count"].clone(), t["inflow_cents"].clone(), t["outflow_cents"].clone())
}

#[sqlx::test(migrations = "./migrations")]
async fn an_account_seen_through_two_sources_is_counted_once(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let before = totals(&a).await;

    // A second source brings the same card (with every transaction) and brokerage account.
    let (card, card_inst, card_name): (Uuid, String, String) = sqlx::query_as(
        "SELECT a.id, a.institution, a.source_name FROM accounts a WHERE account_type = 'credit_card'
         AND EXISTS (SELECT 1 FROM transactions t WHERE t.account_id = a.id) ORDER BY display_order LIMIT 1",
    )
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    let (broker, broker_inst, broker_name): (Uuid, String, String) = sqlx::query_as(
        "SELECT a.id, a.institution, a.source_name FROM accounts a WHERE account_type = 'brokerage'
         AND EXISTS (SELECT 1 FROM holding_snapshots h WHERE h.account_id = a.id) ORDER BY display_order LIMIT 1",
    )
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    let plaid: Uuid = sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ('plaid', 'Second source', 'x') RETURNING id")
        .fetch_one(&a.state.db)
        .await
        .unwrap();
    // Plaid-style names: the institution in front, no digits.
    let card_copy = copy_account_into(&a.state.db, card, plaid, &format!("{card_inst} {card_name}")).await;
    let broker_copy = copy_account_into(&a.state.db, broker, plaid, &format!("{broker_inst} {broker_name}")).await;
    assert_ne!(totals(&a).await, before, "before the check runs, the copies would be counted twice");

    // The next sync spots them; every total is back to counting each account once.
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    let run = Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake.clone()).run(Trigger::Cron).await.unwrap();
    assert!(run.note.unwrap_or_default().contains("count once"), "the sync says what it did");
    let linked: Vec<(Uuid, Option<Uuid>, bool)> =
        sqlx::query_as("SELECT id, duplicate_of, hidden FROM accounts WHERE id = ANY($1) ORDER BY source_name").bind(vec![card_copy, broker_copy]).fetch_all(&a.state.db).await.unwrap();
    for (id, of, hidden) in &linked {
        assert!(*hidden, "a duplicate is hidden");
        assert_eq!(*of, Some(if *id == card_copy { card } else { broker }), "the older copy with as much data is kept");
    }
    assert_eq!(totals(&a).await, before, "net worth, spending and transaction totals count each account once");
    let page = a.get_api("/api/v1/accounts").await;
    assert_eq!(page["duplicates"].as_array().unwrap().len(), 2);
    assert!(page["hidden"].as_array().unwrap().iter().all(|h| h["duplicate_of"].is_null()), "duplicates aren't mixed in with hidden accounts");

    // A duplicate can't be un-hidden by accident, and the database itself refuses it.
    let r = a.post_api(&format!("/accounts/{card_copy}"), &[("display_name", String::new()), ("account_type", "credit_card".into()), ("hidden", "0".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(sqlx::query("UPDATE accounts SET hidden = false WHERE id = $1").bind(card_copy).execute(&a.state.db).await.is_err());

    // Count the other copy instead: still once.
    let r = a.post_api(&format!("/accounts/{card_copy}/duplicate/swap"), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let swapped: (Option<Uuid>, bool, Option<Uuid>, bool) = sqlx::query_as(
        "SELECT c.duplicate_of, c.hidden, o.duplicate_of, o.hidden FROM accounts c, accounts o WHERE c.id = $1 AND o.id = $2",
    )
    .bind(card_copy)
    .bind(card)
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    assert_eq!(swapped, (None, false, Some(card_copy), true));
    assert_eq!(totals(&a).await, before);

    // "Not a duplicate": shown again, counted separately, and never matched again.
    let r = a.post_api(&format!("/accounts/{broker_copy}/duplicate/separate"), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Cron).await.unwrap();
    let (of, hidden): (Option<Uuid>, bool) = sqlx::query_as("SELECT duplicate_of, hidden FROM accounts WHERE id = $1").bind(broker_copy).fetch_one(&a.state.db).await.unwrap();
    assert_eq!((of, hidden), (None, false), "your choice sticks through syncs");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_hidden_account_counts_toward_nothing_until_shown(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let before = totals(&a).await;
    let rows: Vec<(Uuid, String, String)> =
        sqlx::query_as("SELECT id, source_name, account_type FROM accounts WHERE NOT hidden ORDER BY display_order, created_at").fetch_all(&a.state.db).await.unwrap();
    let card: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM accounts a WHERE account_type = 'credit_card' AND EXISTS (SELECT 1 FROM transactions t WHERE t.account_id = a.id) ORDER BY display_order LIMIT 1",
    )
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    let card_txns: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(card).fetch_one(&a.state.db).await.unwrap();

    // Hide it from Accounts → Edit.
    let list: Vec<Value> = rows.iter().map(|(id, name, t)| json!({ "id": id, "name": name, "account_type": t, "hidden": *id == card })).collect();
    let r = a.post_json("/api/v1/accounts/arrange", json!({ "accounts": list }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let page = a.get_api("/api/v1/accounts").await;
    assert!(page["hidden"].as_array().unwrap().iter().any(|h| h["id"] == json!(card)), "listed with the hidden accounts");
    let hidden = totals(&a).await;
    assert_ne!(hidden.0, before.0, "left out of net worth");
    assert_ne!(hidden.1, before.1, "left out of spending");
    assert_eq!(hidden.2.as_i64().unwrap(), before.2.as_i64().unwrap() - card_txns, "its transactions are left out");

    // A sync doesn't bring it back.
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Cron).await.unwrap();
    assert!(sqlx::query_scalar::<_, bool>("SELECT hidden FROM accounts WHERE id = $1").bind(card).fetch_one(&a.state.db).await.unwrap());

    // Show brings everything back.
    let r = a.post_api(&format!("/accounts/{card}/show"), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(totals(&a).await, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn settings_pages_use_the_apps_sidebar_and_a_back_arrow(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    for page in ["/settings/connections", "/settings/import", "/settings/export", "/settings/security"] {
        let r = a.get(page).await;
        assert_eq!(r.status, StatusCode::OK, "{page}");
        assert!(r.body.contains(r#"<div id="side-root" data-page="settings"></div>"#), "{page}: the React sidebar mounts here");
        assert!(r.body.contains(r#"src="/app/shell.js?v="#), "{page}");
        assert!(!r.body.contains(r#"<nav class="nav""#), "{page}: no second, different sidebar");
        assert!(r.body.contains(r#"href="/app/#/settings" aria-label="Back to settings""#), "{page}: back arrow to Settings");
        assert!(!r.body.contains("‹"), "{page}: the arrow has no text");
    }
    // The sidebar's own small endpoint matches what the Overview gives it.
    let side = a.get_api("/api/v1/sidebar").await;
    let o = a.get_api("/api/v1/overview").await;
    assert_eq!(side["accounts"], o["accounts"]);
    assert_eq!(side["uncategorized"], o["uncategorized"]);
    assert_eq!(side["last_sync_label"], o["last_sync_label"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn archived_categories_can_be_deleted_and_transfer_is_built_in(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let cat = |key: &'static str| {
        let db = a.state.db.clone();
        async move { sqlx::query_scalar::<_, i64>("SELECT id FROM categories WHERE key = $1").bind(key).fetch_one(&db).await.unwrap() }
    };
    let (dining, gifts, transfer) = (cat("dining").await, cat("gifts").await, cat("transfer").await);
    // Re-runs categorization (archiving and restoring another category does that).
    let reclassify = || async {
        a.post_api(&format!("/settings/categories/{gifts}/archive"), &[("archived", "1".into())]).await;
        a.post_api(&format!("/settings/categories/{gifts}/archive"), &[("archived", "0".into())]).await;
    };
    let txn_cat = |id: Uuid| {
        let db = a.state.db.clone();
        async move { sqlx::query_as::<_, (Option<i64>, String)>("SELECT category_id, kind FROM transactions WHERE id = $1").bind(id).fetch_one(&db).await.unwrap() }
    };
    let coffee: Uuid =
        sqlx::query_scalar("SELECT id FROM transactions WHERE category_id = $1 AND NOT category_locked LIMIT 1").bind(dining).fetch_one(&a.state.db).await.unwrap();
    let (pay, card): (Uuid, Uuid) = sqlx::query_as(
        "SELECT x.id, y.id FROM transactions x JOIN transactions y ON y.transfer_group_id = x.transfer_group_id AND y.id <> x.id
         WHERE x.category_id = $1 AND NOT x.category_locked AND NOT y.category_locked LIMIT 1",
    )
    .bind(transfer)
    .fetch_one(&a.state.db)
    .await
    .unwrap();

    // Only archived categories can be deleted.
    assert_eq!(a.post_api(&format!("/settings/categories/{dining}/delete"), &[]).await.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Archived: past transactions keep it, new ones don't get it.
    a.post_api(&format!("/settings/categories/{dining}/archive"), &[("archived", "1".into())]).await;
    assert_eq!(txn_cat(coffee).await.0, Some(dining), "past transactions keep an archived category");
    sqlx::query("UPDATE transactions SET category_id = NULL WHERE id = $1").bind(coffee).execute(&a.state.db).await.unwrap();
    reclassify().await;
    assert_ne!(txn_cat(coffee).await.0, Some(dining), "a new transaction isn't filed into an archived category");

    // Deleting it: gone, its transactions re-filed.
    sqlx::query("UPDATE transactions SET category_id = $2, category_locked = true WHERE id = $1").bind(coffee).bind(dining).execute(&a.state.db).await.unwrap();
    let r = a.post_api(&format!("/settings/categories/{dining}/delete"), &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(sqlx::query("SELECT 1 FROM categories WHERE id = $1").bind(dining).fetch_optional(&a.state.db).await.unwrap().is_none());
    let unlocked: bool = sqlx::query_scalar("SELECT NOT category_locked FROM transactions WHERE id = $1").bind(coffee).fetch_one(&a.state.db).await.unwrap();
    assert!(unlocked && txn_cat(coffee).await.0 != Some(dining));

    // Transfer is built in: it can't be archived or deleted, and categories can't be transfers.
    for path in [format!("/settings/categories/{transfer}/archive"), format!("/settings/categories/{transfer}/delete")] {
        assert_eq!(a.post_api(&path, &[("archived", "1".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
    }
    assert_eq!(txn_cat(pay).await, (Some(transfer), "transfer".into()));
    // Filing one half of a transfer under a category changes the other too, and it says so.
    let r = a.post_api(&format!("/transactions/{pay}/category"), &[("category_id", gifts.to_string())]).await;
    assert!(r.body.contains("other half isn't a transfer now either"), "{}", r.body);
    assert_ne!(txn_cat(card).await.1, "transfer");
    let r = a.post_api(&format!("/transactions/{coffee}/category"), &[("category_id", gifts.to_string())]).await;
    assert!(r.status == StatusCode::OK && !r.body.contains("other half"), "{}", r.body);
    sqlx::query("UPDATE transactions SET category_locked = false WHERE id = ANY($1)").bind(vec![pay, card, coffee]).execute(&a.state.db).await.unwrap();
    let r = a.post_api("/settings/categories", &[("name", "Moves".into()), ("kind", "transfer".into()), ("color", "#94a3b8".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    // Transfers are still found automatically.
    sqlx::query("UPDATE transactions SET category_id = NULL, kind = 'expense', transfer_group_id = NULL WHERE id = ANY($1)").bind(vec![pay, card]).execute(&a.state.db).await.unwrap();
    reclassify().await;
    assert_eq!(txn_cat(pay).await, (Some(transfer), "transfer".into()));
    assert_eq!(txn_cat(card).await, (Some(transfer), "transfer".into()));
}

#[sqlx::test(migrations = "./migrations")]
async fn categories_can_have_an_emoji(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let r = a.post_api("/settings/categories", &[("name", "Pets".into()), ("kind", "expense".into()), ("color", "#22aa66".into()), ("icon", " 🐶 ".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let pets = a.category_id("Pets").await;
    let icon = |a: &App| {
        let db = a.state.db.clone();
        async move { sqlx::query_scalar::<_, Option<String>>("SELECT icon FROM categories WHERE id = $1").bind(pets).fetch_one(&db).await.unwrap() }
    };
    assert_eq!(icon(&a).await.as_deref(), Some("🐶"), "trimmed and saved");
    let o = a.get_api("/api/v1/overview").await;
    assert_eq!(o["categories"].as_array().unwrap().iter().find(|c| c["id"] == pets).unwrap()["icon"], "🐶", "sent to the app");

    // Joined emoji (family, flags) fit; words and long text don't.
    let save = |icon: &'static str| {
        let a = &a;
        async move { a.post_api(&format!("/settings/categories/{pets}"), &[("name", "Pets".into()), ("color", "#22aa66".into()), ("icon", icon.into())]).await }
    };
    assert_eq!(save("👨‍👩‍👧").await.status, StatusCode::OK);
    assert_eq!(icon(&a).await.as_deref(), Some("👨‍👩‍👧"));
    assert_eq!(save("my dog").await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save("abcdefghijklmnop").await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(icon(&a).await.as_deref(), Some("👨‍👩‍👧"), "a bad icon changes nothing");
    // Blank clears it; leaving the field out keeps it.
    save("🐱").await;
    a.post_api(&format!("/settings/categories/{pets}"), &[("name", "Pets".into()), ("color", "#22aa66".into())]).await;
    assert_eq!(icon(&a).await.as_deref(), Some("🐱"));
    save("").await;
    assert_eq!(icon(&a).await, None);
}

// ---- Found by the QA run ---------------------------------------------------------

async fn month_income(a: &App, month: &str) -> i64 {
    a.get_api(&format!("/api/v1/income?month={month}")).await["months"].as_array().unwrap().last().unwrap()["total_cents"].as_i64().unwrap()
}

/// The month's spending, checking the page's total is the sum of the categories it shows.
async fn month_spending(a: &App, month: &str) -> i64 {
    let s = a.get_api(&format!("/api/v1/spending?month={month}")).await;
    let rows: i64 = s["rows"].as_array().unwrap().iter().map(|r| r["spent_cents"].as_i64().unwrap()).sum();
    assert_eq!(s["total_cents"].as_i64().unwrap(), rows, "the total is the sum of the categories shown");
    rows
}

#[sqlx::test(migrations = "./migrations")]
async fn a_split_counts_each_line_where_it_belongs(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let (pay_id, pay, pay_date): (Uuid, i64, chrono::NaiveDate) =
        sqlx::query_as("SELECT id, amount_cents, posted_date FROM transactions WHERE kind = 'income' AND amount_cents > 10000 ORDER BY posted_date DESC LIMIT 1")
            .fetch_one(&a.state.db)
            .await
            .unwrap();
    let month = pay_date.format("%Y-%m").to_string();
    let (income0, spent0) = (month_income(&a, &month).await, month_spending(&a, &month).await);
    let (paycheck, groceries, transfer) = (a.category_id("Paycheck").await, a.category_id("Groceries").await, a.category_id("Transfer").await);
    let dollars = |c: i64| format!("{:.2}", c as f64 / 100.0);

    // A paycheck that was partly a refund: the pay stays income, the refund comes off spending.
    let lines = [
        ("lines[0][category_id]", paycheck.to_string()),
        ("lines[0][amount]", dollars(pay - 1000)),
        ("lines[1][category_id]", groceries.to_string()),
        ("lines[1][amount]", "10.00".into()),
    ];
    let r = a.post_api(&format!("/transactions/{pay_id}/splits"), &lines).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(month_income(&a, &month).await, income0 - 1000);
    assert_eq!(month_spending(&a, &month).await, spent0 - 1000);
    let kind: String = sqlx::query_scalar("SELECT kind FROM transactions WHERE id = $1").bind(pay_id).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(kind, "income");

    // A purchase that was partly a transfer: only the goods are spending, and the category's
    // own list shows the part counted there.
    let (buy_id, buy): (Uuid, i64) = sqlx::query_as(
        "SELECT id, amount_cents FROM transactions WHERE kind = 'expense' AND amount_cents < -3000 AND to_char(posted_date, 'YYYY-MM') = $1 LIMIT 1",
    )
    .bind(&month)
    .fetch_one(&a.state.db)
    .await
    .unwrap();
    let before = month_spending(&a, &month).await;
    let lines = [
        ("lines[0][category_id]", transfer.to_string()),
        ("lines[0][amount]", dollars(-buy - 1500)),
        ("lines[1][category_id]", groceries.to_string()),
        ("lines[1][amount]", "15.00".into()),
    ];
    assert_eq!(a.post_api(&format!("/transactions/{buy_id}/splits"), &lines).await.status, StatusCode::OK);
    assert_eq!(month_spending(&a, &month).await, before + buy + 1500, "only the $15 of groceries is still spending");
    let g = a.get_api(&format!("/api/v1/spending/{groceries}?month={month}")).await;
    let row = g["rows"].as_array().unwrap().iter().find(|r| r["id"] == buy_id.to_string()).expect("the split is listed under Groceries");
    assert_eq!(row["in_category_cents"], -1500);
    let listed: i64 = g["rows"].as_array().unwrap().iter().map(|r| r["in_category_cents"].as_i64().unwrap()).sum();
    assert_eq!(-listed, g["spent_cents"].as_i64().unwrap(), "the list adds up to the category's total");
}

#[sqlx::test(migrations = "./migrations")]
async fn overview_totals_match_the_chart_and_leave_the_period_alone(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let house = manual_account(&a, "other", "House").await;
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 30000000, 'manual')")
        .bind(house)
        .bind(a.state.cfg.today())
        .execute(&a.state.db)
        .await
        .unwrap();
    let o = a.get_api("/api/v1/overview").await;
    let last = o["net_worth"].as_array().unwrap().last().unwrap()[1].as_i64().unwrap();
    assert_eq!(o["totals"]["net_worth_cents"].as_i64().unwrap(), last, "the headline and the chart agree, house included");

    assert_eq!(a.get_api("/api/v1/investments?p=1M").await["period"]["key"], "1M");
    a.get_api("/api/v1/overview").await;
    assert_eq!(a.get_api("/api/v1/investments").await["period"]["key"], "1M", "looking at Home doesn't reset the period");
}

#[sqlx::test(migrations = "./migrations")]
async fn odd_input_gets_a_message_instead_of_an_error_page(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    for (fields, why) in [
        (vec![("name", "Far trip".to_string()), ("start_date", "+262142-12-30".into()), ("end_date", "+262142-12-31".into())], "a far-future date"),
        (vec![("name", "Old trip".to_string()), ("start_date", "-4714-11-23".into())], "a date before Postgres's range"),
        (vec![("name", "a\0b".to_string())], "a NUL character"),
    ] {
        let r = a.post_api("/api/v1/trips", &fields).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{why}: {}", r.body);
        assert!(r.json()["error"].is_string(), "{why}: JSON for the app, not an HTML page");
    }
    let r = a.post_api("/settings/rules", &[("field", "payee".into()), ("match", "contains".into()), ("pattern", "a\0b".into()), ("set_category_id", a.category_id("Groceries").await.to_string()), ("enabled", "1".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.body);
    let paycheck = a.category_id("Paycheck").await;
    let r = a.post_api("/spending/limits", &[("category_id", paycheck.to_string()), ("limit", "500".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "no spending limit on an income category: {}", r.body);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_default_categories_are_trimmed_and_have_icons(db: PgPool) {
    let a = app(db);
    let names: Vec<(String, Option<String>)> = sqlx::query_as("SELECT name, icon FROM categories ORDER BY sort_order").fetch_all(&a.state.db).await.unwrap();
    let just: Vec<&str> = names.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        just,
        vec![
            "Housing & Utilities", "Groceries", "Dining", "Transportation", "Clothing & Accessories", "Subscriptions", "Health", "Travel",
            "Entertainment", "Personal Care", "Gifts", "Other", "Paycheck", "Interest", "Dividends", "Transfer"
        ]
    );
    assert!(names.iter().all(|(_, icon)| icon.is_some()), "every default has an icon: {names:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_new_accounts_opening_balance_is_not_market_gain(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let hsa = manual_account(&a, "hsa", "My HSA").await;
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 432109, 'manual')")
        .bind(hsa)
        .bind(a.state.cfg.today() - chrono::Duration::days(10))
        .execute(&a.state.db)
        .await
        .unwrap();
    for p in ["1M", "1Y", "ALL"] {
        let v = a.get_api(&format!("/api/v1/investments?p={p}")).await;
        let mine = v["accounts"].as_array().unwrap().iter().find(|x| x["id"] == hsa.to_string()).expect("the HSA is listed").clone();
        assert_eq!(mine["gain_cents"], 0, "{p}: its first balance is money arriving, not gain");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_positions_cost_comes_from_its_other_copy_but_nothing_counts_twice(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    // Fidelity through SimpleFIN (no cost basis) is the copy that counts; through Plaid it's the duplicate.
    let kept = manual_account(&a, "brokerage", "Individual - TOD (6106)").await;
    let dup = manual_account(&a, "brokerage", "Individual (6106)").await;
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE id = $2").bind(kept).bind(dup).execute(&a.state.db).await.unwrap();
    let today = a.state.cfg.today();
    for (acct, cost, source) in [(kept, None::<i64>, "simplefin"), (dup, Some(700_000), "plaid")] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 1000000, $3)")
            .bind(acct)
            .bind(today)
            .bind(source)
            .execute(&a.state.db)
            .await
            .unwrap();
        for (sym, qty, value, c) in [("AMD", "17", 850_000i64, cost), ("NVDA", "27", 150_000, None)] {
            let sec: i64 = sqlx::query_scalar(
                "INSERT INTO securities (source_key, symbol, name) VALUES ($1, $1, $1) ON CONFLICT (source_key) DO UPDATE SET name = excluded.name RETURNING id",
            )
            .bind(sym)
            .fetch_one(&a.state.db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, market_value_cents, cost_basis_cents, source)
                 VALUES ($1, $2, $3, $4::numeric, $5, $6, $7)",
            )
            .bind(acct)
            .bind(sec)
            .bind(today)
            .bind(qty)
            .bind(value)
            .bind(c)
            .bind(source)
            .execute(&a.state.db)
            .await
            .unwrap();
        }
    }
    let v = a.get_api("/api/v1/investments").await;
    let holdings = v["holdings"].as_array().unwrap();
    let amd = holdings.iter().find(|h| h["symbol"] == "AMD").unwrap();
    assert_eq!(amd["cost_basis_cents"], 700_000, "the cost comes from the Plaid copy");
    assert_eq!(amd["value_cents"], 850_000, "the value is counted once");
    assert_eq!(amd["quantity"], "17");
    let nvda = holdings.iter().find(|h| h["symbol"] == "NVDA").unwrap();
    assert!(nvda["cost_basis_cents"].is_null(), "unknown on both copies stays unknown");
    let total: i64 = holdings.iter().map(|h| h["value_cents"].as_i64().unwrap()).sum();
    assert_eq!(total, 1_000_000);

}

#[sqlx::test(migrations = "./migrations")]
async fn an_import_can_be_undone_and_a_manual_account_deleted(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let loan = manual_account(&a, "loan", "Loan").await;
    let csv = "Date,Description,Amount,Balance\n01/05/2026,Payment,200.00,900.00\n01/06/2026,Interest,-4.00,904.00\n";
    let mut req = import_req(loan, "transactions", csv);
    req.dry_run = false;
    importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    let count = "SELECT count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE a.is_manual";
    assert_eq!(a.scalar::<i64>(count).await, 2);
    let id: i64 = a.scalar("SELECT id FROM csv_imports").await;
    assert!(a.get("/settings/import").await.body.contains("Recent imports"));
    a.post_form(&format!("/settings/import/{id}/undo"), &[]).await;
    assert_eq!(a.scalar::<i64>(count).await, 0);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM balance_snapshots WHERE source = 'csv'").await, 0);

    // Day-first dates read as month-first are refused, not imported wrong.
    let european = "Date,Description,Amount\n03/12/2026,A,1.00\n25/12/2026,B,1.00\n";
    let mut req = import_req(loan, "transactions", european);
    req.mapping = Some([("date", "Date"), ("description", "Description"), ("amount", "Amount"), ("date_order", "MDY")].map(|(k, v)| (k.to_string(), v.to_string())).into());
    let err = importer::run(&a.state.db, &a.state.cfg, req).await.unwrap_err().to_string();
    assert!(err.contains("Day/month/year"), "{err}");

    let synced: Uuid = a.scalar("SELECT id FROM accounts WHERE NOT is_manual LIMIT 1").await;
    assert_eq!(a.post_api(&format!("/accounts/{synced}/delete"), &[]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(a.post_api(&format!("/accounts/{loan}/delete"), &[]).await.status, StatusCode::OK);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE is_manual").await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn overview_shows_the_categories_you_feature(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let featured = async || a.get_api("/api/v1/overview").await["featured"].clone();
    assert_eq!(featured().await, json!([]), "the biggest until you pick");
    let (dining, travel, paycheck) = (a.category_id("Dining").await, a.category_id("Travel").await, a.scalar::<i64>("SELECT id FROM categories WHERE kind = 'income' LIMIT 1").await);
    let save = async |ids: String| a.post_api("/spending/featured", &[("categories", ids)]).await.status;
    assert_eq!(save(format!("{travel},none,{dining},{travel}")).await, StatusCode::OK);
    assert_eq!(featured().await, json!([travel, null, dining]));
    for bad in [paycheck.to_string(), "0".into(), "x".into()] {
        assert_eq!(save(bad).await, StatusCode::UNPROCESSABLE_ENTITY);
    }
    // One you archive goes; the rest stay.
    a.post_api(&format!("/settings/categories/{travel}/archive"), &[("archived", "1".into())]).await;
    assert_eq!(featured().await, json!([null, dining]));
    assert_eq!(save(String::new()).await, StatusCode::OK);
    assert_eq!(featured().await, json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn budget_rule_preview_amount_search_and_type_changes(db: PgPool) {
    let a = signed_in_with_bank(db).await;

    assert_eq!(a.post_api("/spending/budget", &[("limit", "0".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    a.post_api("/spending/budget", &[("limit", "3000".into())]).await;
    let s = a.get_api("/api/v1/spending").await;
    assert_eq!(s["budget_cents"], 300_000);
    assert!(s["previous_same_days_cents"].is_i64());

    // A preview counts the changes and saves nothing.
    let dining = a.category_id("Dining").await;
    let rule = [("field", "description".to_string()), ("match", "contains".into()), ("pattern", "NETFLIX".into()), ("set_category_id", dining.to_string()), ("enabled", "1".into()), ("preview", "1".into())];
    let r = a.post_api("/settings/rules", &rule).await;
    assert!(r.json()["message"].as_str().unwrap().parse::<i64>().unwrap() > 0, "{}", r.body);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM category_rules").await, 0);

    let found = a.get_api("/api/v1/transactions?q=1850").await;
    assert!(!found["rows"].as_array().unwrap().is_empty());
    assert!(found["rows"].as_array().unwrap().iter().all(|t| t["amount_cents"].as_i64().unwrap().abs() / 100 == 1850));

    // Changing a hand-kept loan to checking keeps the number you typed.
    let today = a.state.cfg.today().to_string();
    a.post_api("/accounts", &[("name", "Jar".into()), ("institution", "Home".into()), ("account_type", "loan".into()), ("balance", "2000".into()), ("date", today)]).await;
    let jar: Uuid = a.scalar("SELECT id FROM accounts WHERE source_name = 'Jar'").await;
    a.post_api(&format!("/accounts/{jar}"), &[("display_name", "Jar".into()), ("account_type", "checking".into())]).await;
    assert_eq!(a.get_api(&format!("/api/v1/accounts/{jar}")).await["account"]["balance_cents"], 200_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn overlapping_imports_cash_rows_archived_splits_and_recurring_dates(db: PgPool) {
    let a = signed_in_with_bank(db).await;

    // Undoing one of two overlapping files keeps what the other also has.
    let loan = manual_account(&a, "loan", "Loan").await;
    for csv in [
        "Date,Description,Amount\n01/05/2026,A,1.00\n01/06/2026,B,2.00\n",
        "Date,Description,Amount\n01/06/2026,B,2.00\n01/07/2026,C,3.00\n",
    ] {
        let mut req = import_req(loan, "transactions", csv);
        req.dry_run = false;
        importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    }
    let count = "SELECT count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE a.is_manual";
    let first: i64 = a.scalar("SELECT min(id) FROM csv_imports").await;
    let second: i64 = a.scalar("SELECT max(id) FROM csv_imports").await;
    a.post_form(&format!("/settings/import/{first}/undo"), &[]).await;
    assert_eq!(a.scalar::<i64>(count).await, 2);
    a.post_form(&format!("/settings/import/{second}/undo"), &[]).await;
    assert_eq!(a.scalar::<i64>(count).await, 0);

    // A money market line with a value and no share count is still a holding.
    let ira = manual_account(&a, "brokerage", "IRA").await;
    let mut req = import_req(ira, "holdings", "Symbol,Description,Quantity,Current Value\nSPAXX**,FIDELITY GOVERNMENT MONEY MARKET,,$250.50\n");
    req.dry_run = false;
    assert_eq!(importer::run(&a.state.db, &a.state.cfg, req).await.unwrap().holdings, 1);

    // A transaction in an archived category can still be split, keeping that category.
    let dining = a.category_id("Dining").await;
    let groceries = a.category_id("Groceries").await;
    let txn: Uuid = a.scalar(&format!("SELECT id FROM transactions WHERE category_id = {dining} AND amount_cents < -100 LIMIT 1")).await;
    let amount: i64 = a.scalar(&format!("SELECT amount_cents FROM transactions WHERE id = '{txn}'")).await;
    sqlx::query("UPDATE categories SET archived = true WHERE id = $1").bind(dining).execute(&a.state.db).await.unwrap();
    let mut tx = a.state.db.begin().await.unwrap();
    let lines = [(dining, amount + 100), (groceries, -100)].map(|(category_id, amount_cents)| edits::SplitLine { category_id, amount_cents, note: None });
    edits::save_splits(&mut tx, txn, &lines).await.unwrap();
    tx.commit().await.unwrap();

    // Saving the date the list showed leaves a month-end bill on the month end.
    let f = |next: String| {
        [("name", "Rent".to_string()), ("amount", "10".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", next)]
    };
    a.post_api("/api/v1/recurring", &f("2026-01-31".into())).await;
    let id: i64 = a.scalar("SELECT id FROM recurring WHERE name = 'Rent'").await;
    let shown = a.get_api("/api/v1/recurring").await["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap()["next_date"].as_str().unwrap().to_string();
    a.post_api(&format!("/api/v1/recurring/{id}"), &f(shown)).await;
    assert_eq!(a.scalar::<chrono::NaiveDate>("SELECT next_date FROM recurring WHERE name = 'Rent'").await.to_string(), "2026-01-31");
}

// ---- Import history, loans, trips, previews and undo -------------------------------

async fn import(a: &App, account: Uuid, kind: &str, csv: &str, balance: Option<i64>) -> importer::ImportResult {
    let mut req = import_req(account, kind, csv);
    req.dry_run = false;
    req.balance = balance;
    req.file_name = Some("bank.csv".into());
    importer::run(&a.state.db, &a.state.cfg, req).await.unwrap()
}

async fn undo(a: &App, id: i64) {
    a.post_form(&format!("/settings/import/{id}/undo"), &[]).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn import_preview_reports_and_saves_nothing(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let card = manual_account(&a, "credit_card", "Card").await;
    let csv = "Date,Description,Amount\n01/02/2026,Coffee,4.00\n02/01/2026,AUTOPAY PAYMENT,100.00\nnot a date,Broken,1.00\n";
    let mut req = import_req(card, "transactions", csv);
    req.dry_run = true;
    req.balance = Some(5_000);
    let r = importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    assert_eq!((r.added, r.errors.len()), (2, 1));
    assert_eq!(r.resulting_balance.unwrap().cents, 5_000);
    assert!(r.warnings.iter().any(|w| w.contains("money in")), "{:?}", r.warnings);
    assert!(r.warnings.iter().any(|w| w.contains("day/month")), "{:?}", r.warnings);
    assert_eq!(a.scalar::<i64>(&format!("SELECT count(*) FROM transactions WHERE account_id = '{card}'")).await, 0);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM csv_imports").await, 0);
    assert_eq!(a.scalar::<i64>(&format!("SELECT count(*) FROM balance_snapshots WHERE account_id = '{card}'")).await, 0);

    import(&a, card, "transactions", "Date,Description,Amount\n01/25/2026,Coffee,-4.00\n", None).await;
    let page = a.get("/settings/import").await.body;
    assert!(page.contains("bank.csv") && page.contains("Jan 25, 2026"), "{page}");
}

#[sqlx::test(migrations = "./migrations")]
async fn balance_and_holdings_imports_can_be_undone_in_any_order(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let loan = manual_account(&a, "loan", "Loan").await;
    let balance = format!("SELECT coalesce(max(balance_cents), 0) FROM balance_snapshots WHERE account_id = '{loan}'");
    let csv = "Date,Description,Amount\n01/15/2026,Payment,10.00\n";
    import(&a, loan, "transactions", csv, Some(90_000)).await;
    // The same file again with a different balance is worth undoing too.
    import(&a, loan, "transactions", csv, Some(80_000)).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM csv_imports").await, 2);
    let (first, second): (i64, i64) = (a.scalar("SELECT min(id) FROM csv_imports").await, a.scalar("SELECT max(id) FROM csv_imports").await);
    // Undoing the older one leaves the newer balance alone.
    undo(&a, first).await;
    assert_eq!(a.scalar::<i64>(&balance).await, -80_000);
    undo(&a, second).await;
    assert_eq!(a.scalar::<i64>(&balance).await, 0);

    let ira = manual_account(&a, "brokerage", "IRA").await;
    let shares = format!("SELECT coalesce(sum(quantity), 0)::bigint FROM holding_snapshots WHERE account_id = '{ira}'");
    let file = |n: u32| format!("Symbol,Description,Quantity,Current Value\nVTI,Index fund,{n},${n}00\n");
    import(&a, ira, "holdings", &file(1), None).await;
    import(&a, ira, "holdings", &file(3), None).await;
    let (first, second): (i64, i64) = (a.scalar("SELECT min(id) FROM csv_imports").await, a.scalar("SELECT max(id) FROM csv_imports").await);
    undo(&a, second).await;
    assert_eq!(a.scalar::<i64>(&shares).await, 1);
    import(&a, ira, "holdings", &file(5), None).await;
    let third: i64 = a.scalar("SELECT max(id) FROM csv_imports").await;
    undo(&a, first).await;
    assert_eq!(a.scalar::<i64>(&shares).await, 5);
    undo(&a, third).await;
    assert_eq!(a.scalar::<i64>(&shares).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn import_keeps_date_order_and_refuses_future_dates(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let loan = manual_account(&a, "loan", "Loan").await;
    let mut req = import_req(loan, "transactions", "Date,Description,Amount\n25/01/2026,A,1.00\n");
    req.dry_run = false;
    req.save_mapping = true;
    req.mapping = Some([("date", "Date"), ("description", "Description"), ("amount", "Amount"), ("date_order", "DMY")].map(|(k, v)| (k.to_string(), v.to_string())).into());
    importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    let next = importer::inspect_file(&a.state.db, loan, "transactions", "When,What,Amount\n03/04/2026,A,1.00\n").await.unwrap();
    assert_eq!(next.guess["date_order"], "DMY");

    // An older running balance doesn't replace a newer one, and the result says so.
    import(&a, loan, "transactions", "Date,Description,Amount\n30/01/2026,B,1.00\n", Some(100)).await;
    let ira = manual_account(&a, "brokerage", "IRA").await;
    let tomorrow = a.state.cfg.today() + chrono::Duration::days(1);
    let mut req = import_req(ira, "holdings", "Symbol,Description,Quantity,Current Value\nVTI,Total,1,$1\n");
    req.as_of_date = Some(tomorrow);
    assert!(importer::run(&a.state.db, &a.state.cfg, req).await.is_err());
    let r = a.post_api(&format!("/accounts/{loan}/balances"), &[("balance", "5".into()), ("date", tomorrow.to_string())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = a.post_api("/accounts", &[("name", "Jar".into()), ("institution", "Home".into()), ("account_type", "savings".into()), ("balance", "1".into()), ("date", tomorrow.to_string())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn loan_terms_and_holdings_show_on_the_account(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let loan = manual_account(&a, "loan", "Loan").await;
    let url = format!("/accounts/{loan}/loan");
    for (rate, payment) in [("abc", ""), ("101", ""), ("5", "-2")] {
        assert_eq!(a.post_api(&url, &[("rate", rate.into()), ("payment", payment.into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{rate} {payment}");
    }
    assert_eq!(a.post_api(&url, &[("rate", "6.5%".into()), ("payment", "350".into())]).await.status, StatusCode::OK);
    let d = a.get_api(&format!("/api/v1/accounts/{loan}")).await;
    assert_eq!((d["loan"]["rate_bps"].as_i64(), d["loan"]["payment_cents"].as_i64()), (Some(650), Some(35_000)));
    assert_eq!(a.get_api("/api/v1/loans").await["loans"].as_array().unwrap().iter().find(|l| l["name"] == "Loan").unwrap()["rate_bps"], 650);

    let broker: Uuid = a.scalar("SELECT account_id FROM holding_snapshots LIMIT 1").await;
    let d = a.get_api(&format!("/api/v1/accounts/{broker}")).await;
    assert!(!d["holdings"].as_array().unwrap().is_empty());
    assert!(d["loan"].is_null());
    assert_eq!(a.post_api(&format!("/accounts/{broker}/loan"), &[("rate", "1".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_high_yield_savings_account_shows_its_apy(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let h = manual_account(&a, "hysa", "Rainy day").await;
    let url = format!("/accounts/{h}/apy");
    for bad in ["abc", "0", "40"] {
        assert_eq!(a.post_api(&url, &[("rate", bad.into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert!(a.get_api(&format!("/api/v1/accounts/{h}")).await["apy"].is_null());
    assert_eq!(a.post_api(&url, &[("rate", "3.85%".into())]).await.status, StatusCode::OK);
    let d = a.get_api(&format!("/api/v1/accounts/{h}")).await;
    assert_eq!((d["apy"]["percent"].as_f64(), d["apy"]["source"].as_str()), (Some(3.85), Some("yours")));
    assert_eq!(a.post_api(&url, &[("rate", "".into())]).await.status, StatusCode::OK);
    assert!(a.get_api(&format!("/api/v1/accounts/{h}")).await["apy"].is_null());
    let list = a.get_api("/api/v1/accounts").await;
    assert!(list["types"].as_array().unwrap().iter().any(|t| t["key"] == "hysa"));
    let loan = manual_account(&a, "loan", "Car").await;
    assert_eq!(a.post_api(&format!("/accounts/{loan}/apy"), &[("rate", "29.5".into())]).await.status, StatusCode::OK);
    assert_eq!(a.get_api("/api/v1/accounts").await["groups"].as_array().unwrap().iter().flat_map(|g| g["accounts"].as_array().unwrap().clone()).find(|x| x["name"] == "Car").unwrap()["typed_rate"], 29.5);
    // Any savings account can have one; a card can't.
    let other = manual_account(&a, "savings", "Plain").await;
    assert_eq!(a.post_api(&format!("/accounts/{other}/apy"), &[("rate", "1".into())]).await.status, StatusCode::OK);
    let other = manual_account(&a, "credit_card", "Card").await;
    assert_eq!(a.post_api(&format!("/accounts/{other}/apy"), &[("rate", "1".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn linked_duplicates_pool_their_history_and_unlink_cleanly(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let keep = manual_account(&a, "checking", "Main A").await;
    let dup = manual_account(&a, "checking", "Main B").await;
    let add = |acct: Uuid, id: &'static str, date: &'static str, cents: i64| {
        let db = a.state.db.clone();
        async move {
            sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, kind, source) VALUES ($1, $2, $3::date, $4, 'x', 'expense', 'test')")
                .bind(acct).bind(id).bind(date).bind(cents).execute(&db).await.unwrap();
        }
    };
    add(keep, "k1", "2026-03-01", -500).await;
    add(dup, "d1", "2026-03-01", -500).await; // the same purchase
    add(dup, "d2", "2026-02-01", -1200).await; // only the other copy has it
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, '2026-02-01', 900, 'test')").bind(dup).execute(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, '2026-03-01', 800, 'test')").bind(keep).execute(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, '2026-04-01', 700, 'test')").bind(dup).execute(&a.state.db).await.unwrap();
    let count = |acct: Uuid| {
        let db = a.state.db.clone();
        async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM transactions WHERE account_id = $1").bind(acct).fetch_one(&db).await.unwrap() }
    };
    assert_eq!(a.post_api("/accounts/duplicate/add", &[("keep", keep.to_string()), ("duplicate", keep.to_string())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(a.post_api("/accounts/duplicate/add", &[("keep", keep.to_string()), ("duplicate", dup.to_string())]).await.status, StatusCode::OK);
    assert_eq!(count(keep).await, 2, "one shared purchase plus the one it lacked");
    let snaps: i64 = sqlx::query_scalar("SELECT count(*) FROM balance_snapshots WHERE account_id = $1 AND as_of_date = '2026-02-01'").bind(keep).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(snaps, 1);
    let latest: i64 = sqlx::query_scalar("SELECT balance_cents FROM balance_snapshots WHERE account_id = $1 ORDER BY as_of_date DESC LIMIT 1").bind(keep).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(latest, 800, "the counted copy's own latest balance still wins");
    // Running it again adds nothing.
    lumaurel::sync::dedupe::merge(&mut a.state.db.acquire().await.unwrap()).await.unwrap();
    assert_eq!(count(keep).await, 2);
    let list = a.get_api("/api/v1/accounts").await;
    assert_eq!(list["duplicates"].as_array().unwrap().len(), 1);
    // Not a duplicate: the lent rows go back, and both are shown.
    assert_eq!(a.post_api(&format!("/accounts/{dup}/duplicate/separate"), &[]).await.status, StatusCode::OK);
    assert_eq!(count(keep).await, 1);
    assert_eq!(count(dup).await, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn savings_interest_is_worked_out_from_the_balance_and_apy(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let h = manual_account(&a, "hysa", "Rainy day").await;
    let today = a.state.cfg.today();
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 1000000, 'test')").bind(h).bind(today).execute(&a.state.db).await.unwrap();
    let id = h.to_string();
    // No rate anywhere yet.
    assert_eq!(a.post_api("/api/v1/recurring/interest", &[("account_id", id.clone())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    // A loan or credit card isn't an interest earner; any other kind of account can be.
    let loan = manual_account(&a, "loan", "Car loan").await;
    assert_eq!(a.post_api("/api/v1/recurring/interest", &[("account_id", loan.to_string()), ("apy", "3".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let listed: Vec<String> = a.get_api("/api/v1/recurring").await["hysa"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap().to_string()).collect();
    assert!(listed.contains(&id) && !listed.contains(&loan.to_string()));
    assert_eq!(a.post_api("/api/v1/recurring/interest", &[("account_id", id.clone()), ("apy", "4.00".into())]).await.status, StatusCode::OK);
    let item = |l: &serde_json::Value| l["items"].as_array().unwrap().iter().find(|i| i["interest"].is_object()).unwrap().clone();
    let list = a.get_api("/api/v1/recurring").await;
    // $10,000 at 4% APY pays about $32.74 a month.
    assert_eq!(item(&list)["amount_cents"], 3274);
    assert_eq!(list["hysa"][0]["tracked"], true);
    assert_eq!(a.post_api("/api/v1/recurring/interest", &[("account_id", id.clone()), ("apy", "4".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    // A new rate changes the amount without touching the item.
    assert_eq!(a.post_api(&format!("/accounts/{h}/apy"), &[("rate", "2".into())]).await.status, StatusCode::OK);
    assert_eq!(item(&a.get_api("/api/v1/recurring").await)["amount_cents"], 1652);
    // A bigger balance does too (what a sync would bring).
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 2000000, 'test')").bind(h).bind(today + chrono::Duration::days(1)).execute(&a.state.db).await.unwrap();
    assert_eq!(item(&a.get_api("/api/v1/recurring").await)["amount_cents"], 3303);
    // Editing the item never lets an amount in.
    let rid = item(&a.get_api("/api/v1/recurring").await)["id"].as_i64().unwrap();
    let r = a.post_api(&format!("/api/v1/recurring/{rid}"), &[("name", "Interest".into()), ("amount", "999".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", today.to_string())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(item(&a.get_api("/api/v1/recurring").await)["amount_cents"], 3303);
    // Nor a new cadence or date: it stays monthly on its own day. The name does change.
    let before = item(&a.get_api("/api/v1/recurring").await);
    let r = a.post_api(&format!("/api/v1/recurring/{rid}"), &[("name", "Renamed".into()), ("cadence", "weekly".into()), ("next_date", (today + chrono::Duration::days(3)).to_string())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after = item(&a.get_api("/api/v1/recurring").await);
    assert_eq!((after["name"].as_str(), after["cadence"].as_str(), &after["next_date"]), (Some("Renamed"), Some("monthly"), &before["next_date"]));
    // A plain checking account can earn tracked interest too.
    let checking = manual_account(&a, "checking", "Everyday").await;
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 500000, 'test')").bind(checking).bind(today).execute(&a.state.db).await.unwrap();
    assert_eq!(a.post_api("/api/v1/recurring/interest", &[("account_id", checking.to_string()), ("apy", "1".into())]).await.status, StatusCode::OK);
    let n = a.get_api("/api/v1/recurring").await["items"].as_array().unwrap().iter().filter(|i| i["interest"].is_object()).count();
    assert_eq!(n, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_posted_charge_replaces_the_recurring_amount(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let acct = manual_account(&a, "checking", "Main").await;
    let today = a.state.cfg.today();
    let add = |id: &'static str, days: i64, cents: i64| {
        let db = a.state.db.clone();
        async move {
            sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind, source) VALUES ($1, $2, $3, $4, 'UTILITY CO', 'utility co', 'expense', 'test')")
                .bind(acct).bind(id).bind(today - chrono::Duration::days(days)).bind(cents).execute(&db).await.unwrap();
        }
    };
    add("u1", 40, -8000).await;
    let r = a.post_api("/api/v1/recurring", &[("name", "Utility".into()), ("amount", "80".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", (today + chrono::Duration::days(5)).to_string()), ("payee", "utility co".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let amount = |l: &serde_json::Value| l["items"].as_array().unwrap().iter().find(|i| i["name"] == "Utility").unwrap()["amount_cents"].as_i64().unwrap();
    // The newest posted charge is what it costs now, not the $80 typed.
    assert_eq!(amount(&a.get_api("/api/v1/recurring").await), -8000);
    add("u2", 10, -8412).await;
    assert_eq!(amount(&a.get_api("/api/v1/recurring").await), -8412);
    // A refund (the other sign) doesn't rewrite it.
    add("u3", 2, 500).await;
    assert_eq!(amount(&a.get_api("/api/v1/recurring").await), -8412);
}

#[sqlx::test(migrations = "./migrations")]
async fn savings_with_a_known_rate_is_tracked_by_itself(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let named = manual_account(&a, "hysa", "Online Saver 3.75% APY").await;
    let bare = manual_account(&a, "hysa", "Plain Saver").await;
    let guessed = manual_account(&a, "hysa", "Guessed Saver").await;
    let today = a.state.cfg.today();
    for acct in [named, bare, guessed] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 1000000, 'test')").bind(acct).bind(today).execute(&a.state.db).await.unwrap();
    }
    // The guessed one has paid interest twice lately, enough to estimate a rate from, but that is only a guess.
    for (i, days) in [(1, 60), (2, 30)] {
        sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, kind, source) VALUES ($1, $2, $3, 3000, 'INTEREST PAYMENT', 'income', 'test')")
            .bind(guessed).bind(format!("i{i}")).bind(today - chrono::Duration::days(days)).execute(&a.state.db).await.unwrap();
    }
    let tracked = |l: &serde_json::Value| -> Vec<String> {
        l["items"].as_array().unwrap().iter().filter(|i| i["interest"].is_object()).map(|i| i["name"].as_str().unwrap().to_string()).collect()
    };
    let list = a.get_api("/api/v1/recurring").await;
    assert_eq!(tracked(&list), vec!["Online Saver 3.75% APY interest".to_string()], "only the account with a stated rate");
    // Typing a rate starts it too.
    assert_eq!(a.post_api(&format!("/accounts/{bare}/apy"), &[("rate", "4.1".into())]).await.status, StatusCode::OK);
    assert_eq!(tracked(&a.get_api("/api/v1/recurring").await).len(), 2);
    // Stopping one keeps it stopped.
    let id = a.get_api("/api/v1/recurring").await["items"].as_array().unwrap().iter().find(|i| i["name"] == "Plain Saver interest").unwrap()["id"].as_i64().unwrap();
    assert_eq!(a.post_api(&format!("/api/v1/recurring/{id}/delete"), &[]).await.status, StatusCode::OK);
    assert_eq!(tracked(&a.get_api("/api/v1/recurring").await).len(), 1);
    assert_eq!(tracked(&a.get_api("/api/v1/recurring").await).len(), 1);
    // Asking for it again brings it back.
    assert_eq!(a.post_api("/api/v1/recurring/interest", &[("account_id", bare.to_string())]).await.status, StatusCode::OK);
    assert_eq!(tracked(&a.get_api("/api/v1/recurring").await).len(), 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_steady_loan_payment_is_tracked_by_itself(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let steady = manual_account(&a, "loan", "Car loan").await;
    let uneven = manual_account(&a, "loan", "Other loan").await;
    let today = a.state.cfg.today();
    let pay = |acct: Uuid, id: &'static str, days: i64, cents: i64| {
        let db = a.state.db.clone();
        async move {
            sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, kind, source) VALUES ($1, $2, $3, $4, 'PAYMENT', 'transfer', 'test')")
                .bind(acct).bind(id).bind(today - chrono::Duration::days(days)).bind(cents).execute(&db).await.unwrap();
        }
    };
    pay(steady, "s1", 66, 35_000).await;
    pay(steady, "s2", 36, 35_000).await;
    pay(steady, "s3", 6, 35_000).await;
    pay(uneven, "u1", 36, 20_000).await;
    pay(uneven, "u2", 6, 25_000).await;
    let loans = |l: &serde_json::Value| -> Vec<(String, i64)> {
        l["items"].as_array().unwrap().iter().filter(|i| i["loan"] == true).map(|i| (i["name"].as_str().unwrap().to_string(), i["amount_cents"].as_i64().unwrap())).collect()
    };
    // Only the loan with repeated identical payments, as a bill, whatever its interest rate.
    assert_eq!(loans(&a.get_api("/api/v1/recurring").await), vec![("Car loan payment".to_string(), -35_000)]);
    // The next real payment is what it costs now.
    pay(steady, "s4", 1, 36_000).await;
    assert_eq!(loans(&a.get_api("/api/v1/recurring").await), vec![("Car loan payment".to_string(), -36_000)]);
    // Servicer payments made from another account count too (most loans never show their own payments).
    let checking = manual_account(&a, "checking", "Main").await;
    for (id, days) in [("m1", 62), ("m2", 32), ("m3", 2)] {
        sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind, source) VALUES ($1, $2, $3, -6210, 'EDFINANCIAL SVC PAYMENT', 'edfinancial svc payment', 'transfer', 'test')")
            .bind(checking).bind(id).bind(today - chrono::Duration::days(days)).execute(&a.state.db).await.unwrap();
    }
    sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind, source) VALUES ($1, 'g1', $2, -999, 'COFFEE', 'coffee', 'expense', 'test'), ($1, 'g2', $3, -999, 'COFFEE', 'coffee', 'expense', 'test')")
        .bind(checking).bind(today - chrono::Duration::days(30)).bind(today - chrono::Duration::days(1)).execute(&a.state.db).await.unwrap();
    let all = a.get_api("/api/v1/recurring").await;
    let names: Vec<&str> = all["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert!(names.iter().any(|n| n.to_lowercase().contains("edfinancial")), "{names:?}");
    assert!(!names.iter().any(|n| n.to_lowercase().contains("coffee")), "only loan servicers: {names:?}");
    // Stopping it keeps it stopped.
    let id = a.get_api("/api/v1/recurring").await["items"].as_array().unwrap().iter().find(|i| i["loan"] == true).unwrap()["id"].as_i64().unwrap();
    assert_eq!(a.post_api(&format!("/api/v1/recurring/{id}/delete"), &[]).await.status, StatusCode::OK);
    assert!(loans(&a.get_api("/api/v1/recurring").await).is_empty());
    assert!(loans(&a.get_api("/api/v1/recurring").await).is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn one_loan_payment_can_be_split_between_loans(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let l1 = manual_account(&a, "loan", "Loan 103").await;
    let l2 = manual_account(&a, "loan", "Loan 104").await;
    let today = a.state.cfg.today();
    for (acct, bal) in [(l1, -300_075i64), (l2, -125_050)] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, $3, 'test')").bind(acct).bind(today).bind(bal).execute(&a.state.db).await.unwrap();
    }
    // The servicer's own row for loan 103 (dated with the payoff date) carries its payment.
    sqlx::query("INSERT INTO archived_transactions (transaction_id, account_id, reason, row_data) VALUES (gen_random_uuid(), $1, 'loan_junk', '{\"amount_cents\": 4299, \"description_raw\": \"09/19/2033\"}'::jsonb)")
        .bind(l1).execute(&a.state.db).await.unwrap();
    let r = a.post_api("/api/v1/recurring", &[("name", "Student loan".into()), ("amount", "62.10".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", (today + chrono::Duration::days(5)).to_string())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let list = a.get_api("/api/v1/recurring").await;
    let item = list["items"].as_array().unwrap().iter().find(|i| i["name"] == "Student loan").unwrap().clone();
    assert_eq!(item["splittable"], true);
    let due = list["loans"].as_array().unwrap().iter().find(|l| l["name"] == "Loan 103").unwrap()["due_cents"].as_i64();
    assert_eq!(due, Some(4299));
    let url = format!("/api/v1/recurring/{}/split", item["id"]);
    // The parts must add up, name two different loans, and be positive.
    assert_eq!(a.post_api(&url, &[("account_id", l1.to_string()), ("amount", "42.99".into()), ("account_id", l2.to_string()), ("amount", "20".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(a.post_api(&url, &[("account_id", l1.to_string()), ("amount", "62.10".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(a.post_api(&url, &[("account_id", l1.to_string()), ("amount", "42.99".into()), ("account_id", l1.to_string()), ("amount", "19.11".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let r = a.post_api(&url, &[("account_id", l1.to_string()), ("amount", "42.99".into()), ("account_id", l2.to_string()), ("amount", "19.11".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let after = a.get_api("/api/v1/recurring").await;
    let mut got: Vec<(String, i64)> = after["items"].as_array().unwrap().iter().map(|i| (i["name"].as_str().unwrap().to_string(), i["amount_cents"].as_i64().unwrap())).collect();
    got.sort();
    assert_eq!(got, vec![("Loan 103 payment".to_string(), -4299), ("Loan 104 payment".to_string(), -1911)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_file_neither_renames_a_security_nor_invents_a_gain(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let (symbol, name): (String, String) =
        sqlx::query_as("SELECT s.symbol, s.name FROM securities s JOIN holding_snapshots h ON h.security_id = s.id WHERE s.symbol IS NOT NULL LIMIT 1")
            .fetch_one(&a.state.db)
            .await
            .unwrap();
    // Give the synced accounts a history, so the period has a real start.
    let earlier = a.state.cfg.today() - chrono::Duration::days(40);
    for sql in [
        "INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, price_cents, market_value_cents, cost_basis_cents, source)
         SELECT account_id, security_id, $1, quantity, price_cents, market_value_cents, cost_basis_cents, source FROM holding_snapshots",
        "INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) SELECT account_id, $1, balance_cents, source FROM balance_snapshots ON CONFLICT DO NOTHING",
    ] {
        sqlx::query(sql).bind(earlier).execute(&a.state.db).await.unwrap();
    }
    let change = async || {
        let d = a.get_api("/api/v1/investments?p=1M").await;
        d["holdings"].as_array().unwrap().iter().find(|h| h["symbol"] == symbol.as_str()).unwrap()["period_change_cents"].clone()
    };
    assert!(change().await.is_i64());
    let ira = manual_account(&a, "brokerage", "IRA").await;
    import(&a, ira, "holdings", &format!("Symbol,Description,Quantity,Current Value\n{symbol},Some Other Words,1,$100\n"), None).await;
    assert_eq!(a.scalar::<String>(&format!("SELECT name FROM securities WHERE symbol = '{symbol}'")).await, name);
    // The new account wasn't recorded at the start of the period, so there's no change to report.
    assert!(change().await.is_null());
}

#[sqlx::test(migrations = "./migrations")]
async fn trips_have_budgets_currencies_and_suggest_early_bookings(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let from = a.state.cfg.today() - chrono::Duration::days(20);
    let base = |extra: &[(&'static str, &str)]| {
        let mut f = vec![("name", "Rome".to_string()), ("start_date", from.to_string()), ("end_date", (from + chrono::Duration::days(4)).to_string())];
        f.extend(extra.iter().map(|(k, v)| (*k, v.to_string())));
        f
    };
    for bad in [&[("budget", "-5")][..], &[("currency", "EURO"), ("fx_rate", "1")], &[("currency", "EUR")], &[("currency", "EUR"), ("fx_rate", "0")]] {
        assert_eq!(a.post_api("/api/v1/trips", &base(bad)).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
    }
    // A flight booked a month ahead, and a bill that repeats during the trip.
    let travel = a.category_id("Travel").await;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE amount_cents < 0 AND kind = 'expense' AND payee_normalized <> '' ORDER BY id LIMIT 2")
        .fetch_all(&a.state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE transactions SET category_id = $2, posted_date = $3, payee_normalized = 'TEST AIRLINE' WHERE id = $1")
        .bind(ids[0]).bind(travel).bind(from - chrono::Duration::days(30)).execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE transactions SET posted_date = $2, payee_normalized = 'TEST RENT' WHERE id = $1").bind(ids[1]).bind(from).execute(&a.state.db).await.unwrap();
    a.post_api("/api/v1/recurring", &[("name", "Rent".into()), ("payee", "TEST RENT".into()), ("amount", "10".into()), ("cadence", "monthly".into()), ("next_date", from.to_string())]).await;

    let r = a.post_api("/api/v1/trips", &base(&[("budget", "1500"), ("currency", "eur"), ("fx_rate", "0.92")])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let d = a.get_api(&format!("/api/v1/trips/{}", r.json()["id"])).await;
    assert_eq!((d["trip"]["budget_cents"].as_i64(), d["trip"]["currency"].as_str(), d["trip"]["fx_rate"].as_f64()), (Some(150_000), Some("EUR"), Some(0.92)));
    let has = |key: &str, id: Uuid| d[key].as_array().unwrap().iter().any(|t| t["id"] == id.to_string());
    assert!(has("bookings", ids[0]));
    assert!(!has("candidates", ids[1]));
}

#[sqlx::test(migrations = "./migrations")]
async fn rule_previews_list_rows_and_bulk_changes_can_be_undone(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let dining = a.category_id("Dining").await;
    let groceries = a.category_id("Groceries").await;
    let rule = [("field", "description".to_string()), ("match", "contains".into()), ("pattern", "NETFLIX".into()), ("set_category_id", dining.to_string()), ("enabled", "1".into()), ("preview", "1".into())];
    let preview = a.post_api("/settings/rules", &rule).await.json();
    let changes = preview["changes"].as_array().unwrap();
    assert!(!changes.is_empty() && changes.len() <= 8);
    assert!(changes.iter().all(|c| c["category"] == "Dining"), "{preview}");

    assert_eq!(a.post_api("/transactions/bulk_undo", &[]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    // One plain row and one split row come back exactly as they were.
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE amount_cents < -200 ORDER BY id LIMIT 2").fetch_all(&a.state.db).await.unwrap();
    let amount: i64 = a.scalar(&format!("SELECT amount_cents FROM transactions WHERE id = '{}'", ids[1])).await;
    let mut tx = a.state.db.begin().await.unwrap();
    let lines = [(dining, amount + 100), (groceries, -100)].map(|(category_id, amount_cents)| edits::SplitLine { category_id, amount_cents, note: None });
    edits::save_splits(&mut tx, ids[1], &lines).await.unwrap();
    tx.commit().await.unwrap();
    let state = "SELECT string_agg(concat_ws(':', id, category_id, category_locked, kind), ',' ORDER BY id) || (SELECT count(*) FROM transaction_splits)::text FROM transactions";
    let before: String = a.scalar(state).await;
    let pairs: Vec<(&str, String)> = ids.iter().map(|i| ("ids", i.to_string())).chain([("category_id", groceries.to_string())]).collect();
    assert_eq!(a.post_api("/transactions/bulk_category", &pairs).await.status, StatusCode::OK);
    assert_ne!(a.scalar::<String>(state).await, before);
    assert_eq!(a.post_api("/transactions/bulk_undo", &[]).await.status, StatusCode::OK);
    assert_eq!(a.scalar::<String>(state).await, before);
    assert_eq!(a.post_api("/transactions/bulk_undo", &[]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn budgets_apply_from_their_month_and_bills_are_set_aside(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let today = a.state.cfg.today();
    let month = |back: i32| lumaurel::util::add_months(lumaurel::util::month_start(today), -back).format("%Y-%m").to_string();
    a.post_api("/spending/budget", &[("month", month(1)), ("limit", "2000".into())]).await;
    a.post_api("/spending/budget", &[("month", month(0)), ("limit", "3000".into())]).await;
    let budget = async |m: String| a.get_api(&format!("/api/v1/spending?month={m}")).await["budget_cents"].as_i64();
    assert_eq!((budget(month(2)).await, budget(month(1)).await, budget(month(0)).await), (None, Some(200_000), Some(300_000)));

    a.post_api("/api/v1/recurring", &[("name", "Gym".into()), ("amount", "40".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", today.to_string())]).await;
    assert!(a.get_api("/api/v1/spending").await["bills_due_cents"].as_i64().unwrap() >= 4_000);

    // A limit set earlier says when the later one takes over.
    let dining = a.category_id("Dining").await;
    let limit = |m: String, v: &str| vec![("category_id", dining.to_string()), ("month", m), ("limit", v.to_string())];
    a.post_api("/spending/limits", &limit(month(0), "100")).await;
    let r = a.post_api("/spending/limits", &limit(month(2), "50")).await;
    assert!(r.json()["message"].as_str().unwrap().contains("until"), "{}", r.body);
}

#[sqlx::test(migrations = "./migrations")]
async fn net_worth_starts_where_the_records_do(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today().to_string();
    a.post_api("/accounts", &[("name", "Jar".into()), ("institution", "Home".into()), ("account_type", "savings".into()), ("balance", "10".into()), ("date", today)]).await;
    let d = a.get_api("/api/v1/overview").await;
    assert_eq!(d["net_worth"].as_array().unwrap().len(), 2, "{}", d["net_worth"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_new_install_has_no_dead_ends(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let page = a.get("/settings/connections").await.body;
    assert!(!page.contains("Recent syncs") && !page.contains("Sync now</button>"), "{page}");
    assert!(page.contains("Connect SimpleFIN"));
    let r = a.post_api("/settings/connections", &[("setup_token", "nonsense".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!r.json()["error"].as_str().unwrap().is_empty());
    for uri in ["/api/v1/overview", "/api/v1/spending", "/api/v1/income", "/api/v1/investments", "/api/v1/hsa", "/api/v1/loans", "/api/v1/accounts", "/api/v1/recurring"] {
        a.get_api(uri).await;
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn card_files_guess_the_sign_and_trips_skip_unconfirmed_bills(db: PgPool) {
    let a = signed_in_with_bank(db).await;

    // A card export that lists purchases as positive starts with "flip signs" ticked.
    let card = manual_account(&a, "credit_card", "Card").await;
    let csv = "Date,Description,Amount\n11/01/2026,Coffee,4.00\n11/02/2026,Books,20.00\n11/03/2026,AUTOPAY PAYMENT,-24.00\n";
    let seen = importer::inspect_file(&a.state.db, card, "transactions", csv).await.unwrap();
    assert_eq!(seen.guess.get("negate").map(String::as_str), Some("true"));
    let normal = "Date,Description,Amount\n11/01/2026,Coffee,-4.00\n11/02/2026,Books,-20.00\n";
    let seen = importer::inspect_file(&a.state.db, card, "transactions", normal).await.unwrap();
    assert_ne!(seen.guess.get("negate").map(String::as_str), Some("true"));
    let page = a.get(&format!("/settings/import?account={card}")).await.body;
    assert!(page.contains(&format!(r#"value="{card}" required checked"#)), "{page}");

    // Rent that repeats but hasn't been confirmed still isn't suggested for a trip.
    let today = a.state.cfg.today();
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM transactions WHERE amount_cents < 0 AND kind = 'expense' AND NOT pending ORDER BY id LIMIT 3")
        .fetch_all(&a.state.db)
        .await
        .unwrap();
    for (i, id) in ids.iter().enumerate() {
        sqlx::query("UPDATE transactions SET payee_normalized = 'TEST LANDLORD', amount_cents = -150000, posted_date = $2 WHERE id = $1")
            .bind(id)
            .bind(today - chrono::Duration::days(5 + 30 * i as i64))
            .execute(&a.state.db)
            .await
            .unwrap();
    }
    let trip = [("name", "Rome".to_string()), ("start_date", (today - chrono::Duration::days(6)).to_string()), ("end_date", today.to_string())];
    let r = a.post_api("/api/v1/trips", &trip).await;
    let d = a.get_api(&format!("/api/v1/trips/{}", r.json()["id"])).await;
    let suggested = d["candidates"].as_array().unwrap();
    assert!(!suggested.iter().any(|t| ids.iter().any(|id| t["id"] == id.to_string())), "{suggested:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn files_are_sent_compressed_and_hashed_ones_are_kept(db: PgPool) {
    let a = app(db);
    let r = a.send(a.req("GET", "/app.css").header(header::ACCEPT_ENCODING, "gzip").body(Body::empty()).unwrap()).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_ENCODING], "gzip");
    assert_eq!(r.headers[header::CACHE_CONTROL], "public, max-age=3600");
    let r = a.get("/app/assets/no-such-file.js").await;
    assert_ne!(r.headers.get(header::CACHE_CONTROL).map(|v| v.to_str().unwrap()), Some("public, max-age=31536000, immutable"));
}

#[sqlx::test(migrations = "./migrations")]
async fn deleting_a_tracked_bill_does_not_bring_back_the_suggestion(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let page = a.get_api("/api/v1/recurring").await;
    let s = page["suggestions"].as_array().unwrap().iter().find(|s| s["payee"].as_str().unwrap().contains("ACME")).expect("payroll is suggested").clone();
    let payee = s["payee"].as_str().unwrap().to_string();
    let next = a.state.cfg.today().to_string();
    a.post_api("/api/v1/recurring", &[("name", "Payroll".into()), ("payee", payee.clone()), ("amount", "100".into()), ("direction", "in".into()), ("cadence", "monthly".into()), ("next_date", next.clone())]).await;
    let page = a.get_api("/api/v1/recurring").await;
    let item = page["items"].as_array().unwrap().iter().find(|x| x["payee"] == payee.as_str()).expect("tracked").clone();
    assert!(!page["suggestions"].as_array().unwrap().iter().any(|x| x["payee"] == payee.as_str()));

    a.post_api(&format!("/api/v1/recurring/{}/delete", item["id"]), &[]).await;
    let page = a.get_api("/api/v1/recurring").await;
    assert!(!page["items"].as_array().unwrap().iter().any(|x| x["payee"] == payee.as_str()), "gone from Tracking");
    assert!(!page["suggestions"].as_array().unwrap().iter().any(|x| x["payee"] == payee.as_str()), "and not back under Looks recurring");

    // Tracking it again by hand works.
    a.post_api("/api/v1/recurring", &[("name", "Payroll".into()), ("payee", payee.clone()), ("amount", "100".into()), ("direction", "in".into()), ("cadence", "monthly".into()), ("next_date", next)]).await;
    let page = a.get_api("/api/v1/recurring").await;
    assert!(page["items"].as_array().unwrap().iter().any(|x| x["payee"] == payee.as_str()));
}

#[sqlx::test(migrations = "./migrations")]
async fn naming_a_tracked_bill_renames_its_merchant_everywhere(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let page = a.get_api("/api/v1/recurring").await;
    let s = page["suggestions"].as_array().unwrap().iter().find(|s| s["payee"].as_str().unwrap().contains("ACME")).expect("payroll is suggested").clone();
    let payee = s["payee"].as_str().unwrap().to_string();
    let next = a.state.cfg.today().to_string();
    let track = |name: &str| [("name", name.to_string()), ("payee", payee.clone()), ("amount", "100".into()), ("direction", "in".into()), ("cadence", "monthly".into()), ("next_date", next.clone())];
    a.post_api("/api/v1/recurring", &track("Day job")).await;
    let shown = |q: &str| format!("SELECT count(*) FROM transactions t LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized WHERE t.payee_normalized = '{payee}' AND coalesce(t.display_name, al.display_name) = '{q}'");
    assert!(a.scalar::<i64>(&shown("Day job")).await > 0, "tracking under a new name renames the merchant");

    // Renaming the tracked item later does the same.
    let page = a.get_api("/api/v1/recurring").await;
    let id = page["items"].as_array().unwrap().iter().find(|x| x["payee"] == payee.as_str()).unwrap()["id"].clone();
    let r = a.post_api(&format!("/api/v1/recurring/{id}"), &track("Paycheck")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(a.scalar::<i64>(&shown("Paycheck")).await > 0);
    assert_eq!(a.scalar::<i64>(&shown("Day job")).await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn recurring_summary_counts_yearly_bills_once_and_leaves_out_far_off_ones(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let today = a.state.cfg.today();
    let add = |name: &str, amount: &str, dir: &str, cadence: &str, days: i64| [
        ("name", name.to_string()), ("amount", amount.to_string()), ("direction", dir.to_string()), ("cadence", cadence.to_string()),
        ("next_date", (today + chrono::Duration::days(days)).to_string()),
    ];
    a.post_api("/api/v1/recurring", &add("Gym", "45", "out", "monthly", 3)).await;
    a.post_api("/api/v1/recurring", &add("Domain", "120", "out", "yearly", 200)).await;
    a.post_api("/api/v1/recurring", &add("Side job", "1000", "in", "monthly", 10)).await;
    let s = a.get_api("/api/v1/recurring").await["summary"].clone();
    assert_eq!(s["due_out_cents"], 4500, "only the gym falls in the next 30 days: {s}");
    assert_eq!(s["due_in_cents"], 100_000);
    assert_eq!(s["year_out_cents"], 45 * 100 * 12 + 12_000, "monthly twelve times, yearly once");
    assert_eq!(s["year_in_cents"], 1_200_000);
    assert_eq!((s["next"]["name"].as_str(), s["next"]["amount_cents"].as_i64()), (Some("Gym"), Some(4500)));
}

#[sqlx::test(migrations = "./migrations")]
async fn connections_group_plaid_links_and_transactions_name_their_institution(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    // Two Plaid links, each at its own institution, one account each.
    for (label, inst) in [("Chase", "Chase"), ("Fidelity", "Fidelity")] {
        let id: Uuid = sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ('plaid', $1, 'x') RETURNING id").bind(label).fetch_one(&a.state.db).await.unwrap();
        sqlx::query("INSERT INTO accounts (connection_id, institution, source_name, account_type, source_account_id) VALUES ($1, $2, 'Checking', 'checking', $3)")
            .bind(id).bind(inst).bind(format!("ext-{label}")).execute(&a.state.db).await.unwrap();
    }
    let page = a.get("/settings/connections").await.body;
    assert!(page.contains("<b>Fidelity</b>") && page.contains("2 banks"), "{page}");
    assert_eq!(page.matches("data-plaid-open>Add accounts").count(), 2, "each link has its own button");

    // A copy another link already brings in is labelled, not silently counted.
    sqlx::query("UPDATE accounts SET hidden = true, duplicate_of = (SELECT id FROM accounts WHERE institution <> 'Chase' LIMIT 1) WHERE institution = 'Chase'").execute(&a.state.db).await.unwrap();
    let page = a.get("/settings/connections").await.body;
    assert!(page.contains("SimpleFIN + Plaid") && page.contains("Counted once"), "{page}");
    assert!(!page.contains("90-day"), "history is described by date, not by windows");

    let t = a.get_api("/api/v1/transactions").await;
    let first = &t["rows"][0];
    assert!(first["institution"].as_str().is_some_and(|s| !s.is_empty()), "{first}");
}

#[sqlx::test(migrations = "./migrations")]
async fn finished_plaid_history_can_be_extended_to_two_years_and_simplefin_gets_no_such_option(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let now = chrono::Utc::now();
    let saved = serde_json::json!({ "status": "done", "nextEnd": now - chrono::Duration::days(400), "emptyStreak": 0, "windowsFetched": 5, "txnsSeen": 9, "startedAt": now - chrono::Duration::days(1), "finishedAt": now });
    let simple: Uuid = sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ('simplefin', 'Test SimpleFIN', 'x') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO app_settings (key, value) VALUES ($1, $2)").bind(format!("backfill:{simple}")).bind(&saved).execute(&a.state.db).await.unwrap();
    let page = a.get("/settings/connections").await.body;
    assert!(!page.contains("Load 2 years") && !page.contains(r#"name="years""#), "SimpleFIN has nothing older to give, so no option");
    assert!(page.contains("Oldest transaction received") || page.contains("No transactions received"));
    // Asking for years anyway changes nothing for SimpleFIN.
    a.post_form(&format!("/settings/connections/{simple}/backfill"), &[("years", "10".into())]).await;
    let target: i64 = a.scalar(&format!("SELECT coalesce((value->>'targetDays')::bigint, 0) FROM app_settings WHERE key = 'backfill:{simple}'")).await;
    assert_ne!(target, 3650);

    let id: Uuid = sqlx::query_scalar("INSERT INTO connections (provider, label, secret_encrypted) VALUES ('plaid', 'Test bank', 'x') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO app_settings (key, value) VALUES ($1, $2)").bind(format!("backfill:{id}")).bind(&saved).execute(&a.state.db).await.unwrap();
    // The bank sent everything that was asked for (a year back), so more could be there.
    sqlx::query(
        "WITH acc AS (INSERT INTO accounts (connection_id, institution, source_name, account_type, source_account_id) VALUES ($1, 'Test bank', 'Checking', 'checking', 'tb-1') RETURNING id)
         INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, kind, source) SELECT id, 'old', current_date - 395, -100, 'x', 'expense', 'plaid' FROM acc",
    )
    .bind(id)
    .execute(&a.state.db)
    .await
    .unwrap();
    let page = a.get("/settings/connections").await.body;
    assert!(page.contains("Load 2 years"), "Plaid can go to two years");
    // Even a bigger ask is capped at two years.
    a.post_form(&format!("/settings/connections/{id}/backfill"), &[("years", "10".into())]).await;
    let target: i64 = a.scalar(&format!("SELECT (value->>'targetDays')::bigint FROM app_settings WHERE key = 'backfill:{id}'")).await;
    assert_eq!(target, 730);
    let status: String = a.scalar(&format!("SELECT value->>'status' FROM app_settings WHERE key = 'backfill:{id}'")).await;
    assert_eq!(status, "running");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_sync_that_left_a_connection_out_is_partly_synced_and_recent_syncs_read_plainly(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    // A second connection that was told to slow down isn't fetched, so the run isn't a plain success.
    sqlx::query("INSERT INTO connections (provider, label, secret_encrypted, backoff_until) VALUES ('plaid', 'Slow bank', 'x', now() + interval '1 day')").execute(&a.state.db).await.unwrap();
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    let r = Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Cron).await.unwrap();
    assert_eq!(r.status, "partial", "{r:?}");

    let page = a.get("/settings/connections").await.body;
    for text in ["Manual sync", "Automatic sync", "Partly synced"] {
        assert!(page.contains(text), "{text}");
    }
    assert!(!page.contains(">cron<") && !page.contains(">manual<") && !page.contains(">ok<") && !page.contains("simplefin<"), "no raw lowercase values");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_missing_check_can_be_skipped_and_undone(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let id: Uuid = sqlx::query_scalar("INSERT INTO accounts (institution, source_name, account_type, source_account_id) VALUES ('Old Card Co', 'Student Loan Student Loan', 'credit_card', 'old-1') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    let page = a.get("/settings/connections").await.body;
    assert!(page.contains(">Skip</button>"), "a missing check offers to skip");
    assert!(!page.contains("Student Loan Student Loan"), "doubled bank names are tidied");

    a.post_form(&format!("/settings/coverage/account/{id}/skip"), &[("check", "transactions".into()), ("action", "skip".into())]).await;
    let page = a.get("/settings/connections").await.body;
    assert!(page.contains("Skipped"), "it still shows as skipped");
    assert!(page.contains(">Undo</button>"));

    a.post_form(&format!("/settings/coverage/account/{id}/skip"), &[("check", "transactions".into()), ("action", "undo".into())]).await;
    assert!(a.get("/settings/connections").await.body.contains(">Skip</button>"));
}

#[sqlx::test(migrations = "./migrations")]
async fn paid_off_loans_and_payoff_dates_are_not_transactions(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let loan: Uuid = sqlx::query_scalar("INSERT INTO accounts (institution, source_name, account_type, source_account_id) VALUES ('Servicer', 'Direct Loan', 'loan', 'l-1') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    for (n, desc) in [("a", "Payment"), ("b", "09/19/2033")] {
        sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, kind, source) VALUES ($1, $2, '2026-07-19', -6210, $3, 'expense', 'simplefin')")
            .bind(loan).bind(n).bind(desc).execute(&a.state.db).await.unwrap();
    }
    let mut conn = a.state.db.acquire().await.unwrap();
    assert_eq!(lumaurel::sync::txn_ingest::remove_loan_junk(&mut conn, loan, "simplefin", false).await.unwrap(), 1, "only the date row while money is still owed");
    assert_eq!(lumaurel::sync::txn_ingest::remove_loan_junk(&mut conn, loan, "simplefin", true).await.unwrap(), 1, "everything once it is paid off");
    let left: i64 = a.scalar(&format!("SELECT count(*) FROM transactions WHERE account_id = '{loan}'")).await;
    let kept: i64 = a.scalar("SELECT count(*) FROM archived_transactions WHERE reason = 'loan_junk'").await;
    assert_eq!((left, kept), (0, 2), "removed rows are archived, not lost");
}

async fn upload(a: &App, fields: &[(&str, &str)], csv: &str) -> Reply {
    let boundary = "XBOUNDARY";
    let mut body = String::new();
    for (k, v) in fields {
        body.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"));
    }
    body.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.csv\"\r\nContent-Type: text/csv\r\n\r\n{csv}\r\n--{boundary}--\r\n"));
    a.send(a.req("POST", "/settings/import/inspect").header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}")).body(Body::from(body)).unwrap()).await
}

#[sqlx::test(migrations = "./migrations")]
async fn an_import_can_make_its_own_account_and_works_out_what_the_file_holds(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let page = a.get("/settings/import").await.body;
    assert!(page.contains("New manual account") && !page.contains(r#"name="kind""#), "no kind dropdown: {page}");

    // Activity is read as transactions, in a brand-new account.
    let new = [("account_id", "new"), ("new_name", "Direct Loan"), ("new_institution", "Servicer"), ("new_type", "loan")];
    let r = upload(&a, &new, "Date,Description,Amount\n11/01/2026,Payment,350.00\n").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("We read this as a <strong>transactions</strong> file"), "{}", r.body);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE is_manual AND source_name = 'Direct Loan' AND account_type = 'loan'").await, 1);

    // The same new account named again is reused, and a list of positions is read as holdings.
    let r = upload(&a, &new, "Symbol,Description,Quantity,Price,Market Value\nVTI,Total Market,10,250,2500\n").await;
    assert!(r.body.contains("<strong>holdings</strong>"), "{}", r.body);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE source_name = 'Direct Loan'").await, 1);

    // Incomplete or unreadable: no account is left behind.
    let r = upload(&a, &[("account_id", "new"), ("new_name", "Half"), ("new_institution", ""), ("new_type", "loan")], "Date,Description,Amount\n11/01/2026,A,1\n").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let r = upload(&a, &[("account_id", "new"), ("new_name", "Junk"), ("new_institution", "X"), ("new_type", "loan")], "not a table").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE source_name IN ('Half', 'Junk')").await, 0);

    // Not right? Read it the other way.
    let id: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE source_name = 'Direct Loan'").fetch_one(&a.state.db).await.unwrap();
    let r = a
        .post_form("/settings/import", &[("account_id", id.to_string()), ("kind", "transactions".into()), ("csv", "Date,Description,Amount\n11/01/2026,Payment,350.00\n".into()), ("commit_action", "as_holdings".into())])
        .await;
    assert!(r.body.contains("<strong>holdings</strong>"), "{}", r.body);

    // An account made by hand and never imported into doesn't claim a "last import".
    assert!(!a.get("/settings/import").await.body.contains("Last import never"));
}

#[sqlx::test(migrations = "./migrations")]
async fn export_covers_everything_by_default_and_leaves_out_duplicate_accounts(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let page = a.get("/settings/export").await.body;
    assert!(page.contains("Download a backup") && page.contains("Everything (Excel)"), "{page}");

    let all = a.get("/settings/export/transactions").await.body;
    let before = all.lines().count();
    // Make the account that has the most transactions a copy of another one.
    sqlx::query(
        "UPDATE accounts SET hidden = true, duplicate_of = (SELECT id FROM accounts o WHERE o.id <> accounts.id LIMIT 1)
         WHERE id = (SELECT account_id FROM transactions GROUP BY account_id ORDER BY count(*) DESC, account_id LIMIT 1)",
    )
    .execute(&a.state.db)
    .await
    .unwrap();
    let after = a.get("/settings/export/transactions").await.body.lines().count();
    assert!(after < before, "a duplicate account's rows are left out ({after} vs {before})");
}

#[sqlx::test(migrations = "./migrations")]
async fn cancelling_check_columns_removes_the_account_made_for_the_file(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let new = [("account_id", "new"), ("new_name", "Temp"), ("new_institution", "Somewhere"), ("new_type", "checking")];
    upload(&a, &new, "Date,Description,Amount\n2026-11-01,Coffee,-4\n").await;
    let id: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE source_name = 'Temp'").fetch_one(&a.state.db).await.unwrap();
    // Dates written year-first are guessed as such, and Cancel leaves nothing behind.
    let page = upload(&a, &new, "Date,Description,Amount\n2026-11-01,Coffee,-4\n").await.body;
    assert!(page.contains(r#"value="YMD" checked"#), "{page}");
    a.post_form(&format!("/settings/import/{id}/discard"), &[]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE source_name = 'Temp'").await, 0);

    // An account that already has data is never removed by it.
    let kept = manual_account(&a, "loan", "Has data").await;
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, '2026-11-01', -100, 'manual')").bind(kept).execute(&a.state.db).await.unwrap();
    a.post_form(&format!("/settings/import/{kept}/discard"), &[]).await;
    assert_eq!(a.scalar::<i64>(&format!("SELECT count(*) FROM accounts WHERE id = '{kept}'")).await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn repeat_imports_say_what_would_go_wrong_and_do_not_pile_up(db: PgPool) {
    let a = app(db);
    let card = manual_account(&a, "credit_card", "Blue Card").await;
    let file = "Date,Description,Amount\n11/01/2026,Coffee,4.00\n11/02/2026,Books,20.00\n";
    import(&a, card, "transactions", file, None).await;
    // The same file again with the signs flipped would double every row: warn about it.
    let mut req = import_req(card, "transactions", file);
    req.dry_run = true;
    req.mapping = Some(lumaurel::imports::mappings::RawMapping::from([("date".into(), "Date".into()), ("description".into(), "Description".into()), ("amount".into(), "Amount".into()), ("negate".into(), "true".into())]));
    let r = importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("opposite sign")), "{:?}", r.warnings);

    // The same positions again aren't another entry in the history.
    let brokerage = manual_account(&a, "brokerage", "Brokerage").await;
    let positions = "Symbol,Description,Quantity,Price,Market Value\nVTI,Vanguard ETF,10,250,2500\n";
    import(&a, brokerage, "holdings", positions, None).await;
    import(&a, brokerage, "holdings", positions, None).await;
    let n: i64 = a.scalar(&format!("SELECT count(*) FROM csv_imports WHERE account_id = '{brokerage}' AND kind = 'holdings'")).await;
    assert_eq!(n, 1);

    // A new account with the name of one you have, but another kind, is refused rather than guessed.
    let mut a = a;
    a.sign_in().await;
    let r = upload(&a, &[("account_id", "new"), ("new_name", "Blue Card"), ("new_institution", "Manual"), ("new_type", "savings")], file).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE source_name = 'Blue Card'").await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_locked_demo_stays_demo_until_a_passkey_is_used(db: PgPool) {
    let mut a = signed_in_with_bank(db.clone()).await;
    let name: String = a.scalar("SELECT left(current_database()::text, 58) || '_demo'").await;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)")).execute(&db).await.unwrap();
    sqlx::query("UPDATE accounts SET display_name = 'Zebra Secret Account'").execute(&db).await.unwrap();
    let real = a.cookie.clone().unwrap();

    // Off by default: demo mode is only a cookie, and starting it locks nothing.
    let s = a.get_api("/api/v1/demo/lock").await;
    assert_eq!((s["required"].as_bool(), s["locked"].as_bool()), (Some(false), Some(false)));
    assert_eq!(a.post_json("/api/v1/demo/lock/start", serde_json::json!({}), None).await.json()["locked"], false);

    // Turn the setting on, then start demo mode the way the screen does: the demo cookie first, then the lock request.
    assert_eq!(a.post_json("/api/v1/demo/lock", serde_json::json!({ "required": true }), None).await.status, StatusCode::OK);
    a.cookie = Some(format!("{real}; lumaurel_demo=1"));
    assert_eq!(a.post_json("/api/v1/demo/lock/start", serde_json::json!({}), None).await.json()["locked"], true);
    assert!(a.get_api("/api/v1/demo/lock").await["locked"].as_bool().unwrap(), "status is readable from inside demo");

    // Clearing the demo cookie doesn't bring the real numbers back: the server still answers with demo data.
    a.cookie = Some(real.clone());
    let accounts = a.get("/api/v1/accounts").await;
    assert!(!accounts.body.contains("Zebra Secret") && accounts.body.contains("Northwind"), "{}", accounts.body);

    // Nothing else lets the person at the keyboard out: not the setting, not a made-up passkey, not adding their own.
    assert_eq!(a.post_json("/api/v1/demo/lock", serde_json::json!({ "required": false }), None).await.status, StatusCode::FORBIDDEN);
    let r = a.post_json("/api/v1/demo/leave", serde_json::json!({ "credential": {} }), None).await;
    assert!(r.status.is_client_error(), "{}", r.body);
    assert_eq!(a.post_json("/settings/security/passkeys/options", serde_json::json!({}), None).await.status, StatusCode::FORBIDDEN);
    assert!(!a.get("/api/v1/accounts").await.body.contains("Zebra Secret"), "still demo");

    // Security, connections, imports, exports and syncing are all shut while locked.
    for page in ["/settings/security", "/settings/connections", "/settings/import", "/settings/export", "/settings/coverage"] {
        let r = a.get(page).await;
        assert!(r.body.contains("demo mode") && !r.body.contains("Add a passkey") && !r.body.contains("Download"), "{page}: {}", r.body);
    }
    for post in ["/settings/security/recovery_codes", "/settings/connections", "/settings/import/inspect", "/sync", "/settings/security/sessions/revoke_others"] {
        let r = a.post_api(post, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{post}");
    }
    assert!(a.get("/settings/export/transactions").await.body.contains("demo mode"), "no exports while locked");

    // With the passkey accepted (simulated here), the session is free again.
    sqlx::query("UPDATE owner_sessions SET demo_locked = false").execute(&db).await.unwrap();
    a.cookie = Some(real);

    // Even unlocked, turning the protection off takes a passkey: none, or a made-up one, changes nothing.
    for body in [serde_json::json!({ "required": false }), serde_json::json!({ "required": false, "credential": {} })] {
        let r = a.post_json("/api/v1/demo/lock", body, None).await;
        assert!(r.status.is_client_error(), "{}", r.body);
    }
    assert!(a.get_api("/api/v1/demo/lock").await["required"].as_bool().unwrap(), "still on");
    // Turning it on needs nothing, and doing so again is harmless.
    assert_eq!(a.post_json("/api/v1/demo/lock", serde_json::json!({ "required": true }), None).await.status, StatusCode::OK);
    assert!(a.get("/api/v1/transactions").await.body.contains("Zebra Secret"));
}

#[sqlx::test(migrations = "./migrations")]
async fn an_account_page_follows_the_month_you_pick(db: PgPool) {
    use chrono::Datelike;
    let a = signed_in_with_bank(db).await;
    let acct = manual_account(&a, "checking", "Main").await;
    let today = a.state.cfg.today();
    let this = today.with_day(1).unwrap();
    let last_end = this - chrono::Duration::days(1);
    let last_start = last_end.with_day(1).unwrap();
    for (d, cents) in [(last_start - chrono::Duration::days(1), 100_000), (last_end, 130_000), (today, 150_000), (this, 130_000)] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, $3, 'test') ON CONFLICT DO NOTHING").bind(acct).bind(d).bind(cents).execute(&a.state.db).await.unwrap();
    }
    for (i, d) in [last_start, last_end, last_end, this].into_iter().enumerate() {
        sqlx::query("INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind, source) VALUES ($1, $2, $3, -500, 'SHOP', 'shop', 'expense', 'test')")
            .bind(acct).bind(format!("m{i}")).bind(d).execute(&a.state.db).await.unwrap();
    }
    let now = a.get_api(&format!("/api/v1/accounts/{acct}")).await;
    assert_eq!(now["month_count"], 1);
    assert_eq!(now["recent"].as_array().unwrap().len(), 1);
    // Balance at the end of the month so far, against the end of last month.
    assert_eq!(now["month_change_cents"], 20_000);
    assert_eq!(now["month"]["current"], true);
    let key = last_start.format("%Y-%m").to_string();
    let before = a.get_api(&format!("/api/v1/accounts/{acct}?month={key}")).await;
    assert_eq!(before["month_count"], 3);
    assert_eq!(before["month_change_cents"], 30_000);
    assert_eq!(before["month"]["current"], false);
    // Before the first balance it's worked out from the transactions: the month before last has the opening balance.
    assert_eq!(before["month_balance"]["cents"], 130_000);
    assert!(now["estimated_until"].is_string() || now["estimated_until"].is_null());
    // A month with no balances has no change; a future month falls back to this one.
    let old = a.get_api(&format!("/api/v1/accounts/{acct}?month=2001-01")).await;
    assert_eq!((old["month_count"].as_i64(), old["month_change_cents"].is_null()), (Some(0), true));
    let future = a.get_api(&format!("/api/v1/accounts/{acct}?month=2099-01")).await;
    assert_eq!(future["month"]["current"], true);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_later_successful_download_clears_an_old_could_not_reach_error(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    sqlx::query(r#"UPDATE connections SET last_messages = '[{"code":"error.network","message":"Could not reach SimpleFIN: timed out"},{"code":"warn.other","message":"Something to keep"}]'::jsonb"#)
        .execute(&a.state.db)
        .await
        .unwrap();
    let page = a.get("/settings/connections").await.body;
    assert!(page.contains("Could not reach SimpleFIN: timed out") && page.contains("Will retry"));
    let fake = Arc::new(FakeSimpleFin::new(a.state.cfg.today(), 120, a.state.cfg.tz));
    let r = Runner::new(a.state.db.clone(), a.state.cfg.clone(), fake).run(Trigger::Backfill).await.unwrap();
    assert_ne!(r.status, "error", "{r:?}");
    let page = a.get("/settings/connections").await.body;
    assert!(!page.contains("Could not reach SimpleFIN: timed out"), "the old error is gone once the provider answered");
    assert!(page.contains("Something to keep"), "other notes stay");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_duplicate_lends_the_counted_copy_its_cost_basis(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let keep = manual_account(&a, "brokerage", "Fidelity from SimpleFIN").await;
    let dup = manual_account(&a, "brokerage", "Fidelity from Plaid").await;
    let sec: i64 = sqlx::query_scalar("INSERT INTO securities (source_key, symbol, name, security_type) VALUES ('t1', 'ZZTEST', 'Test fund', 'etf') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    let other: i64 = sqlx::query_scalar("INSERT INTO securities (source_key, symbol, name, security_type) VALUES ('t2', 'YYTEST', 'Other fund', 'etf') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    let day = a.state.cfg.today();
    for (acct, security, qty, cost) in [(keep, sec, 10, None), (keep, other, 5, None), (dup, sec, 10, Some(150_000i64)), (dup, other, 50, Some(99_000))] {
        sqlx::query("INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, market_value_cents, cost_basis_cents, source) VALUES ($1, $2, $3, $4, 200000, $5, 'test')")
            .bind(acct).bind(security).bind(day).bind(qty).bind(cost).execute(&a.state.db).await.unwrap();
    }
    assert_eq!(a.post_api("/accounts/duplicate/add", &[("keep", keep.to_string()), ("duplicate", dup.to_string())]).await.status, StatusCode::OK);
    let cost = |security: i64| {
        let db = a.state.db.clone();
        async move { sqlx::query_scalar::<_, Option<i64>>("SELECT cost_basis_cents FROM holding_snapshots WHERE security_id = $1 AND account_id = $2").bind(security).bind(keep).fetch_one(&db).await.unwrap() }
    };
    assert_eq!(cost(sec).await, Some(150_000), "same position and share count: the cost comes across");
    assert_eq!(cost(other).await, None, "a different share count is not the same position");
}

#[sqlx::test(migrations = "./migrations")]
async fn you_can_enter_what_a_holding_cost_when_no_source_says(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let (account, coin): (Uuid, i64) = {
        let id: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE account_type = 'brokerage' LIMIT 1").fetch_one(&a.state.db).await.unwrap();
        let mut ids = vec![];
        for (key, name, kind) in [("t:eth", "Ethereum", "crypto"), ("t:usd", "U S Dollar", "cash"), ("t:known", "Known", "stock")] {
            ids.push(sqlx::query_scalar::<_, i64>("INSERT INTO securities (source_key, name, security_type) VALUES ($1, $2, $3) RETURNING id").bind(key).bind(name).bind(kind).fetch_one(&a.state.db).await.unwrap());
        }
        sqlx::query("DELETE FROM holding_snapshots WHERE account_id = $1").bind(id).execute(&a.state.db).await.unwrap();
        for (sec, cost) in [(ids[0], None), (ids[1], None), (ids[2], Some(900i64))] {
            sqlx::query("INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, market_value_cents, cost_basis_cents, source) VALUES ($1, $2, current_date, 2, 10000, $3, 'plaid')")
                .bind(id).bind(sec).bind(cost).execute(&a.state.db).await.unwrap();
        }
        for other in [ids[1], ids[2]] {
            let r = a.post_api(&format!("/accounts/{id}/cost"), &[("security_id", other.to_string()), ("cost", "5".into())]).await;
            assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "cash, or a cost the institution sends");
        }
        (id, ids[0])
    };
    let url = format!("/accounts/{account}/cost");
    let page = || async {
        let d = a.get_api(&format!("/api/v1/accounts/{account}")).await;
        let h = d["holdings"].as_array().unwrap().iter().find(|h| h["id"] == coin).unwrap().clone();
        (h["cost_basis_cents"].as_i64(), h["cost_from"].as_str().map(String::from))
    };
    assert_eq!(a.post_api(&url, &[("security_id", coin.to_string()), ("cost", "lots".into())]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(page().await, (None, None));
    assert_eq!(a.post_api(&url, &[("security_id", coin.to_string()), ("cost", "$75.50".into())]).await.status, StatusCode::OK);
    assert_eq!(page().await, (Some(7_550), Some("yours".into())));
    // Half of it sold: half the cost.
    sqlx::query("UPDATE holding_snapshots SET quantity = 1 WHERE security_id = $1").bind(coin).execute(&a.state.db).await.unwrap();
    assert_eq!(page().await.0, Some(3_775));
    assert_eq!(a.post_api(&url, &[("security_id", coin.to_string()), ("cost", "".into())]).await.status, StatusCode::OK);
    assert_eq!(page().await, (None, None));

    let inv = a.get_api("/api/v1/investments?p=1M").await;
    let row = inv["accounts"].as_array().unwrap().iter().find(|x| x["id"] == account.to_string()).unwrap().clone();
    assert_eq!(row["cash_cents"], 10_000, "cash sitting in the account");
}

// ---- Reviewing by merchant, trades, dates, trip ideas --------------------------

/// An account and a way to add transactions to it.
async fn plain_account(a: &App, name: &str, kind: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO accounts (source_account_id, institution, source_name, account_type, include_in_spending) VALUES ($1, 'Test', $1, $2, $2 NOT IN ('brokerage', 'retirement', 'loan')) RETURNING id")
        .bind(name)
        .bind(kind)
        .fetch_one(&a.state.db)
        .await
        .unwrap()
}

async fn plain_txn(a: &App, account: Uuid, days_ago: i64, cents: i64, payee: &str, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO transactions (account_id, source, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind)
         VALUES ($1, 'manual', gen_random_uuid()::text, $2, $3, $4, $4, $5) RETURNING id",
    )
    .bind(account)
    .bind(a.state.cfg.today() - chrono::Duration::days(days_ago))
    .bind(cents)
    .bind(payee)
    .bind(kind)
    .fetch_one(&a.state.db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn review_groups_by_merchant_and_changes_nothing_until_you_save(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    for d in [1, 2, 3] {
        plain_txn(&a, card, d, -1_000, "CORNER SHOP", "expense").await;
    }
    plain_txn(&a, card, 4, -13_900, "ODD CHARGE", "expense").await;
    let subs = a.category_id("Subscriptions").await;
    let next = (a.state.cfg.today() + chrono::Duration::days(361)).to_string();
    a.post_api("/api/v1/recurring", &[("name", "Prime".into()), ("amount", "139.00".into()), ("direction", "out".into()), ("cadence", "yearly".into()), ("next_date", next), ("category_id", subs.to_string())]).await;

    let g = a.get_api("/api/v1/review").await["groups"].clone();
    assert_eq!((g[0]["payee"].as_str(), g[0]["count"].as_i64(), g[0]["total_cents"].as_i64()), (Some("CORNER SHOP"), Some(3), Some(-3_000)), "{g}");
    assert!(g[0]["suggestion"].is_null());
    assert_eq!(g[1]["suggestion"], json!({ "category_id": subs, "from": "Prime" }));
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE category_id IS NOT NULL").await, 0, "looking changes nothing");

    // Saved for two of the three, with a rule for new ones; undo takes back both.
    let groceries = a.category_id("Groceries").await;
    let mut pairs: Vec<(&str, String)> = g[0]["rows"].as_array().unwrap()[..2].iter().map(|r| ("ids", r["id"].as_str().unwrap().to_string())).collect();
    pairs.extend([("category_id", groceries.to_string()), ("always", "1".into())]);
    let rules = "SELECT count(*) FROM category_rules WHERE pattern = 'CORNER SHOP'";
    assert_eq!(a.post_api("/transactions/bulk_category", &pairs).await.status, StatusCode::OK);
    assert_eq!((a.scalar::<i64>("SELECT count(*) FROM transactions WHERE category_id IS NOT NULL").await, a.scalar::<i64>(rules).await), (2, 1), "the one left out stays as it was");
    assert_eq!(a.post_api("/transactions/bulk_undo", &[]).await.status, StatusCode::OK);
    assert_eq!((a.scalar::<i64>("SELECT count(*) FROM transactions WHERE category_id IS NOT NULL").await, a.scalar::<i64>(rules).await), (0, 0));
    // Without "Also new ones" there is no rule.
    pairs.pop();
    pairs.push(("always", "0".into()));
    a.post_api("/transactions/bulk_category", &pairs).await;
    assert_eq!(a.scalar::<i64>(rules).await, 0);
    // Nor does the next sync file the one left out.
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::categorize::classifier::classify_range(&mut conn, None, None).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE payee_normalized = 'CORNER SHOP' AND category_id IS NULL").await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn ignored_ones_leave_review_but_still_count(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let shop = plain_txn(&a, card, 1, -1_000, "CORNER SHOP", "expense").await;
    plain_txn(&a, card, 2, -2_000, "CORNER SHOP", "expense").await;
    let other = plain_txn(&a, card, 3, -500, "ODD CHARGE", "expense").await;
    let left = async || a.get_api("/api/v1/sidebar").await["uncategorized"].as_i64().unwrap();
    let count = async |c: &str| a.get_api(&format!("/api/v1/transactions?category={c}")).await["count"].as_i64().unwrap();
    assert_eq!(left().await, 3);

    // Just this one: the merchant's other one, and new ones, are still asked about.
    assert_eq!(a.post_api("/api/v1/review/ignore", &[("ids", other.to_string())]).await.status, StatusCode::OK);
    plain_txn(&a, card, 0, -500, "ODD CHARGE", "expense").await;
    assert_eq!((left().await, count("review").await, count("none").await), (3, 3, 4));

    // The merchant for good: all of it goes, and so does the next one.
    a.post_api("/api/v1/review/ignore", &[("ids", shop.to_string()), ("always", "1".into())]).await;
    plain_txn(&a, card, 0, -3_000, "CORNER SHOP", "expense").await;
    assert_eq!((left().await, count("review").await, count("none").await), (1, 1, 5));
    let g = a.get_api("/api/v1/review?ignored=1").await["groups"].clone();
    assert_eq!((g[0]["payee"].as_str(), g[0]["count"].as_i64(), g[0]["new_ones_too"].as_bool()), (Some("CORNER SHOP"), Some(3), Some(true)), "{g}");
    assert_eq!((g[1]["count"].as_i64(), g[1]["new_ones_too"].as_bool()), (Some(1), Some(false)), "{g}");
    assert_eq!(g[0]["rows"][0]["needs_review"], false);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE category_id IS NOT NULL OR kind <> 'expense'").await, 0, "nothing else about them changes");

    // Turned off later: the one that came in meanwhile stays ignored, the next is asked about. And on again.
    let new_ones = async |on: &str| a.post_api("/api/v1/review/new_ones", &[("payee", "CORNER SHOP".to_string()), ("on", on.into())]).await.status;
    assert_eq!((new_ones("0").await, left().await), (StatusCode::OK, 1));
    plain_txn(&a, card, 0, -4_000, "CORNER SHOP", "expense").await;
    assert_eq!(left().await, 2);
    assert_eq!((new_ones("1").await, left().await), (StatusCode::OK, 1));

    a.post_api("/api/v1/review/restore", &[("payee", "CORNER SHOP".to_string())]).await;
    assert_eq!(left().await, 5);
}

#[sqlx::test(migrations = "./migrations")]
async fn trades_can_be_hidden_and_dates_narrow_the_list(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let broker = plain_account(&a, "Broker", "brokerage").await;
    plain_txn(&a, card, 1, -500, "CAFE", "expense").await;
    plain_txn(&a, card, 40, -700, "OLD CAFE", "expense").await;
    plain_txn(&a, broker, 1, -9_000, "VERIZON", "investment").await;
    let names = async |q: &str| -> Vec<String> {
        a.get_api(&format!("/api/v1/transactions{q}")).await["rows"].as_array().unwrap().iter().map(|t| t["description"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(names("").await.len(), 3);
    assert_eq!(names("?trades=hide").await, ["CAFE", "OLD CAFE"]);
    assert_eq!(names(&format!("?account={card},{broker}")).await.len(), 3);
    assert_eq!(names(&format!("?account={broker},nonsense")).await, ["VERIZON"]);
    assert_eq!(names("?kind=investment").await, ["VERIZON"]);
    // Any types you leave out; ones that don't exist are ignored, and the totals follow.
    plain_txn(&a, card, 2, 2_000, "PAYMENT THANK YOU", "transfer").await;
    assert_eq!(names("?hide=transfer,investment").await, ["CAFE", "OLD CAFE"]);
    assert_eq!(names("?hide=expense,nonsense").await, ["VERIZON", "PAYMENT THANK YOU"]);
    let page = a.get_api("/api/v1/transactions?hide=transfer,investment").await;
    assert_eq!((page["count"].as_i64(), page["inflow_cents"].as_i64(), page["outflow_cents"].as_i64()), (Some(2), Some(0), Some(-1_200)));
    sqlx::query("DELETE FROM transactions WHERE kind = 'transfer'").execute(&a.state.db).await.unwrap();
    let from = a.state.cfg.today() - chrono::Duration::days(10);
    assert_eq!(names(&format!("?trades=hide&from={from}")).await, ["CAFE"]);
    assert_eq!(names(&format!("?to={from}")).await, ["OLD CAFE"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_retirement_account_counts_what_it_earns_but_not_a_match(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let bank = plain_account(&a, "Bank", "checking").await;
    let ira = plain_account(&a, "IRA", "retirement").await;
    plain_txn(&a, bank, 0, 200_000, "ACME PAYROLL", "income").await;
    plain_txn(&a, ira, 0, 323_756, "IRA MATCH", "income").await;
    let earned = plain_txn(&a, ira, 0, 4_000, "DIVIDEND RECEIVED", "income").await;
    sqlx::query("UPDATE transactions SET category_id = (SELECT id FROM categories WHERE key = 'dividends') WHERE id = $1").bind(earned).execute(&a.state.db).await.unwrap();
    plain_txn(&a, ira, 0, 1_500, "INTEREST EARNED", "interest").await;
    assert_eq!(month_income(&a, &a.state.cfg.today().format("%Y-%m").to_string()).await, 205_500);
    // The list behind that figure shows the same ones.
    let list = a.get_api("/api/v1/transactions?counts=income").await;
    assert_eq!((list["count"].as_i64(), list["inflow_cents"].as_i64()), (Some(3), Some(205_500)));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_stay_is_offered_as_a_trip_until_dismissed(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let first = plain_txn(&a, card, 20, -10_000, "HOLIDAY INN", "expense").await;
    plain_txn(&a, card, 18, -5_000, "HOLIDAY INN", "expense").await;
    let s = a.get_api("/api/v1/trips").await["suggestions"].clone();
    assert_eq!((s.as_array().unwrap().len(), s[0]["total_cents"].as_i64()), (1, Some(15_000)), "{s}");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM trips").await, 0);
    assert_eq!(a.post_api("/api/v1/trips/dismiss", &[("key", first.to_string())]).await.status, StatusCode::OK);
    assert_eq!(a.get_api("/api/v1/trips").await["suggestions"], json!([]));
}

#[sqlx::test(migrations = "./migrations")]
async fn stored_trades_transfers_and_savings_accounts_are_put_right_once(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let broker = plain_account(&a, "Broker", "brokerage").await;
    let bank = plain_account(&a, "Bank", "checking").await;
    let hysa = plain_account(&a, "Cash", "hysa").await;
    sqlx::query("UPDATE accounts SET type_locked = true, include_in_spending = false WHERE id = $1").bind(hysa).execute(&a.state.db).await.unwrap();
    let fuel = a.category_id("Transportation").await;
    let trade = plain_txn(&a, broker, 1, -65_025, "buy 1 shares of Vanguard S&P 500 ETF for $650.25 each", "expense").await;
    let mine = plain_txn(&a, broker, 1, -65_025, "buy 2 shares of Vanguard S&P 500 ETF for $650.25 each", "expense").await;
    let sent = plain_txn(&a, bank, 1, -5_000, "ROBINHOOD DEBITS", "expense").await;
    let coffee = plain_txn(&a, bank, 1, -500, "CAFE", "expense").await;
    sqlx::query("UPDATE transactions SET category_id = $1, category_locked = (id = $3) WHERE id IN ($2, $3)").bind(fuel).bind(trade).bind(mine).execute(&a.state.db).await.unwrap();
    sqlx::raw_sql(include_str!("../migrations/0025_trades_and_spending.sql")).execute(&a.state.db).await.unwrap();
    // A buy matched to an unrelated deposit of the same amount.
    let transfer = a.category_id("Transfer").await;
    let bought = plain_txn(&a, broker, 1, -100_000, "buy 2 shares of VTI for $500 each", "transfer").await;
    let paid = plain_txn(&a, bank, 2, 100_000, "Coinbase Inc.", "transfer").await;
    sqlx::query("UPDATE transactions SET category_id = $1, transfer_group_id = $2 WHERE id IN ($2, $3)").bind(transfer).bind(bought).bind(paid).execute(&a.state.db).await.unwrap();
    let sql = include_str!("../migrations/0026_review_saves_and_trade_pairs.sql");
    sqlx::raw_sql(&format!("BEGIN; {} COMMIT;", &sql[sql.find("-- A buy").unwrap()..])).execute(&a.state.db).await.unwrap();
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::categorize::classifier::classify_range(&mut conn, None, None).await.unwrap();
    let state = async |id: Uuid| -> (Option<i64>, String) { sqlx::query_as("SELECT category_id, kind FROM transactions WHERE id = $1").bind(id).fetch_one(&a.state.db).await.unwrap() };
    assert_eq!(state(trade).await, (None, "investment".into()));
    assert_eq!(state(mine).await, (Some(fuel), "expense".into()), "one you filed yourself");
    assert_eq!((state(bought).await, state(paid).await.1), ((None, "investment".into()), "transfer".into()));
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE transfer_group_id IS NOT NULL").await, 0);
    assert_eq!(state(sent).await.1, "transfer");
    assert_eq!(state(coffee).await.1, "expense");
    assert!(a.scalar::<bool>("SELECT include_in_spending FROM accounts WHERE source_name = 'Cash'").await);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_brokerage_changed_to_savings_starts_counting(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let id = plain_account(&a, "Wealthfront", "brokerage").await;
    let counts = "SELECT include_in_spending FROM accounts WHERE source_name = 'Wealthfront'";
    assert!(!a.scalar::<bool>(counts).await);
    let r = a.post_json("/api/v1/accounts/arrange", json!({ "accounts": [{ "id": id, "name": "Wealthfront", "account_type": "hysa" }] }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(a.scalar::<bool>(counts).await);
}

// ---- What the user testers found, and the wishes that came out of it ----

async fn balance_on(a: &App, account: Uuid, days_ago: i64, cents: i64) {
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, $3, 'manual')")
        .bind(account)
        .bind(a.state.cfg.today() - chrono::Duration::days(days_ago))
        .bind(cents)
        .execute(&a.state.db)
        .await
        .unwrap();
}

async fn category_of(a: &App, id: Uuid) -> Option<i64> {
    sqlx::query_scalar("SELECT category_id FROM transactions WHERE id = $1").bind(id).fetch_one(&a.state.db).await.unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn changing_one_purchase_leaves_the_merchants_others_alone(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, gifts) = (a.category_id("Dining").await, a.category_id("Groceries").await);
    let mut ids = vec![];
    for d in [3, 2, 1] {
        let id = plain_txn(&a, card, d, -1_000, "CORNER SHOP", "expense").await;
        sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1").bind(id).bind(dining).execute(&a.state.db).await.unwrap();
        ids.push(id);
    }
    a.post_form(&format!("/transactions/{}/category", ids[1]), &[("category_id", gifts.to_string())]).await;
    assert_eq!(category_of(&a, ids[1]).await, Some(gifts));
    assert_eq!([category_of(&a, ids[0]).await, category_of(&a, ids[2]).await], [Some(dining); 2]);
    // The next sync looks over the same days again: a new one is left for you to pick, the sorted ones stay.
    let new = plain_txn(&a, card, 0, -1_000, "CORNER SHOP", "expense").await;
    let mut conn = a.state.db.acquire().await.unwrap();
    let today = a.state.cfg.today();
    lumaurel::categorize::classifier::classify_range(&mut conn, Some(today - chrono::Duration::days(5)), Some(today)).await.unwrap();
    assert_eq!(category_of(&a, new).await, None);
    assert_eq!([category_of(&a, ids[0]).await, category_of(&a, ids[2]).await], [Some(dining); 2]);
}

#[sqlx::test(migrations = "./migrations")]
async fn picking_a_category_files_nothing_you_did_not_pick(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, gifts) = (a.category_id("Dining").await, a.category_id("Groceries").await);
    let mut ids = vec![];
    for d in [9, 3, 2, 1] {
        ids.push(plain_txn(&a, card, d, -1_000, "ZORBLAT", "expense").await);
    }
    // One filed by hand before picks stopped teaching: its merchant is remembered.
    sqlx::query("UPDATE transactions SET category_id = $2, category_locked = true WHERE id = $1").bind(ids[0]).bind(dining).execute(&a.state.db).await.unwrap();

    // Picking one, or a few, leaves the rest waiting for you, whatever is remembered.
    a.post_form(&format!("/transactions/{}/category", ids[1]), &[("category_id", gifts.to_string())]).await;
    a.post_form("/transactions/bulk_category", &[("ids", ids[2].to_string()), ("category_id", gifts.to_string())]).await;
    a.post_form("/settings/rules/rerun", &[]).await;
    assert_eq!([category_of(&a, ids[1]).await, category_of(&a, ids[2]).await, category_of(&a, ids[3]).await], [Some(gifts), Some(gifts), None]);

    // One that just arrived, in the same go as the sync, still follows what's remembered.
    let mut tx = a.state.db.begin().await.unwrap();
    let new: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (account_id, source, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind)
         SELECT account_id, source, 'just-arrived', posted_date, amount_cents, description_raw, payee_normalized, kind FROM transactions WHERE id = $1 RETURNING id",
    )
    .bind(ids[3])
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    lumaurel::categorize::classifier::classify_range(&mut tx, None, None).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!([category_of(&a, new).await, category_of(&a, ids[3]).await], [Some(dining), None]);
}

#[sqlx::test(migrations = "./migrations")]
async fn always_use_says_how_many_moved_and_can_be_undone(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, gifts) = (a.category_id("Dining").await, a.category_id("Groceries").await);
    let mut ids = vec![];
    for d in [3, 2, 1] {
        let id = plain_txn(&a, card, d, -1_000, "ZORBLAT", "expense").await;
        sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1").bind(id).bind(dining).execute(&a.state.db).await.unwrap();
        ids.push(id);
    }
    let r = a.post_api(&format!("/transactions/{}/category", ids[0]), &[("category_id", gifts.to_string()), ("always", "1".into())]).await;
    assert!(r.body.contains("2 other transactions changed too"), "{}", r.body);
    for id in &ids {
        assert_eq!(category_of(&a, *id).await, Some(gifts));
    }
    a.post_api("/transactions/bulk_undo", &[]).await;
    for id in &ids {
        assert_eq!(category_of(&a, *id).await, Some(dining));
    }
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM category_rules").await, 0);
    // One pick can be undone too.
    a.post_api(&format!("/transactions/{}/category", ids[1]), &[("category_id", gifts.to_string())]).await;
    a.post_api("/transactions/bulk_undo", &[]).await;
    assert_eq!(category_of(&a, ids[1]).await, Some(dining));
    // The panel can ask for one row, whatever the list is filtered to.
    let one = a.get_api(&format!("/api/v1/transactions?id={}&category=none", ids[1])).await;
    assert_eq!((one["count"].as_i64(), one["rows"][0]["id"].as_str()), (Some(1), Some(ids[1].to_string().as_str())));
}

#[sqlx::test(migrations = "./migrations")]
async fn ignoring_can_be_undone_without_touching_earlier_ones(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let old = plain_txn(&a, card, 3, -1_000, "ZORBLAT", "expense").await;
    let new = plain_txn(&a, card, 2, -1_000, "ZORBLAT", "expense").await;
    a.post_api("/api/v1/review/ignore", &[("ids", old.to_string())]).await;
    a.post_api("/api/v1/review/ignore", &[("ids", old.to_string()), ("ids", new.to_string()), ("always", "1".into())]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM review_ignored_payees").await, 1);
    let r = a.post_api("/api/v1/review/undo", &[]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM review_ignored_payees").await, 0);
    assert_eq!(a.scalar::<uuid::Uuid>("SELECT id FROM transactions WHERE review_ignored").await, old);
    // Each one can still be taken back on its own.
    assert_eq!(a.post_api("/api/v1/review/undo", &[]).await.status, StatusCode::OK);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE review_ignored").await, 0);
    assert_eq!(a.post_api("/api/v1/review/undo", &[]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn removing_a_split_puts_back_the_category_it_had(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, shopping) = (a.category_id("Dining").await, a.category_id("Groceries").await);
    let id = plain_txn(&a, card, 1, -3_000, "CORNER SHOP", "expense").await;
    a.post_form(&format!("/transactions/{id}/category"), &[("category_id", dining.to_string())]).await;
    let lines = [("lines[0][category_id]", dining.to_string()), ("lines[0][amount]", "10".into()), ("lines[1][category_id]", shopping.to_string()), ("lines[1][amount]", "20".into())];
    a.post_form(&format!("/transactions/{id}/splits"), &lines).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transaction_splits").await, 2);
    a.post_form(&format!("/transactions/{id}/splits/remove"), &[]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transaction_splits").await, 0);
    assert_eq!(category_of(&a, id).await, Some(dining));
}

#[sqlx::test(migrations = "./migrations")]
async fn net_worth_uses_recorded_balances_and_closed_accounts_keep_their_past(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let car = manual_account(&a, "other", "Car").await;
    balance_on(&a, car, 30, 2_000_000).await;
    balance_on(&a, car, 10, 1_800_000).await;
    let old = manual_account(&a, "savings", "Old savings").await;
    balance_on(&a, old, 30, 500_000).await;
    let at = |o: &Value, days: i64| {
        let day = (a.state.cfg.today() - chrono::Duration::days(days)).to_string();
        o["net_worth"].as_array().unwrap().iter().find(|p| p[0] == day).unwrap()[1].as_i64().unwrap()
    };
    let o = a.get_api("/api/v1/overview").await;
    assert_eq!([at(&o, 20), at(&o, 10), at(&o, 0)], [2_500_000, 2_300_000, 2_300_000]);

    // Closed five days ago: counted before that, not since, and out of today's lists.
    let day = (a.state.cfg.today() - chrono::Duration::days(5)).to_string();
    let r = a.post_api(&format!("/accounts/{old}/close"), &[("closed_on", day.clone())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let o = a.get_api("/api/v1/overview").await;
    assert_eq!([at(&o, 20), at(&o, 6), at(&o, 5), at(&o, 0)], [2_500_000, 2_300_000, 1_800_000, 1_800_000]);
    assert_eq!(o["totals"]["net_worth_cents"], 1_800_000);
    assert_eq!(o["accounts"].as_array().unwrap().len(), 1);
    let list = a.get_api("/api/v1/accounts").await;
    assert_eq!(list["closed"][0]["closed_on"], day.as_str());
    assert_eq!(list["groups"].as_array().unwrap().len(), 1);
    let future = (a.state.cfg.today() + chrono::Duration::days(1)).to_string();
    assert_eq!(a.post_api(&format!("/accounts/{old}/close"), &[("closed_on", future)]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    a.post_api(&format!("/accounts/{old}/close"), &[("closed_on", String::new())]).await;
    assert_eq!(a.get_api("/api/v1/overview").await["totals"]["net_worth_cents"], 2_300_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_out_of_date_tab_only_changes_what_you_changed_in_it(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let (one, two) = (manual_account(&a, "checking", "One").await, manual_account(&a, "savings", "Two").await);
    // Renamed and hidden elsewhere; then this tab, opened before that, drags the order around.
    a.post_form(&format!("/accounts/{one}"), &[("display_name", "Mine".into()), ("hidden", "1".into())]).await;
    let r = a.post_json("/api/v1/accounts/arrange", serde_json::json!({ "accounts": [{ "id": two }, { "id": one }] }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(a.scalar::<String>(&format!("SELECT display_name || ' ' || hidden || ' ' || display_order || ' ' || account_type FROM accounts WHERE id = '{one}'")).await, "Mine true 2 checking");

    let next = (a.state.cfg.today() + chrono::Duration::days(9)).to_string();
    a.post_api("/api/v1/recurring", &[("name", "Gym".into()), ("amount", "40".into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", next)]).await;
    let id: i64 = a.scalar("SELECT id FROM recurring").await;
    a.post_api(&format!("/api/v1/recurring/{id}"), &[("amount", "55".into())]).await;
    let r = a.post_api(&format!("/api/v1/recurring/{id}"), &[("active", "0".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(a.scalar::<String>("SELECT name || amount_cents || cadence || active FROM recurring").await, "Gym-5500monthlyfalse");

    let trip = a.post_api("/api/v1/trips", &[("name", "Lake".into()), ("budget", "500".into()), ("currency", "EUR".into()), ("fx_rate", "0.92".into())]).await.json()["id"].as_i64().unwrap();
    a.post_api(&format!("/api/v1/trips/{trip}"), &[("name", "Big lake".into())]).await;
    assert_eq!(a.scalar::<String>("SELECT name || budget_cents || currency || fx_rate FROM trips").await, "Big lake50000EUR0.92");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_trips_totals_agree_and_leave_out_money_that_only_moved(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let (card, hidden) = (plain_account(&a, "Card", "credit_card").await, plain_account(&a, "Old card", "credit_card").await);
    let (dining, shopping) = (a.category_id("Dining").await, a.category_id("Groceries").await);
    let hotel = plain_txn(&a, card, 5, -30_000, "HOTEL", "expense").await;
    let dinner = plain_txn(&a, card, 5, -6_000, "DINNER", "expense").await;
    let refund = plain_txn(&a, card, 4, 5_000, "HOTEL", "refund").await;
    let payment = plain_txn(&a, card, 4, 31_000, "PAYMENT THANK YOU", "transfer").await;
    let gone = plain_txn(&a, hidden, 4, -9_900, "TAXI", "expense").await;
    sqlx::query("UPDATE accounts SET hidden = true WHERE id = $1").bind(hidden).execute(&a.state.db).await.unwrap();
    let lines = [("lines[0][category_id]", dining.to_string()), ("lines[0][amount]", "40".into()), ("lines[1][category_id]", shopping.to_string()), ("lines[1][amount]", "20".into())];
    a.post_form(&format!("/transactions/{dinner}/splits"), &lines).await;
    let mut form = vec![("name", "Lake".to_string())];
    form.extend([hotel, dinner, refund, payment, gone].iter().map(|i| ("ids", i.to_string())));
    let id = a.post_api("/api/v1/trips", &form).await.json()["id"].as_i64().unwrap();
    let (list, one) = (a.get_api("/api/v1/trips").await, a.get_api(&format!("/api/v1/trips/{id}")).await);
    // 300 - 50 back + 60 for dinner.
    assert_eq!((&list["trips"][0]["total_cents"], &one["trip"]["total_cents"]), (&serde_json::json!(31_000), &serde_json::json!(31_000)));
    assert_eq!((&list["trips"][0]["count"], &one["trip"]["count"]), (&serde_json::json!(4), &serde_json::json!(4)));
    assert_eq!(list["trips"][0]["by_category"], one["by_category"]);
    assert_eq!(one["by_category"], serde_json::json!([{ "category_id": null, "spent_cents": 25_000 }, { "category_id": dining, "spent_cents": 4_000 }, { "category_id": shopping, "spent_cents": 2_000 }]));
}

#[sqlx::test(migrations = "./migrations")]
async fn hsa_deposits_this_year_do_not_follow_the_chart(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let hsa = manual_account(&a, "hsa", "Health").await;
    balance_on(&a, hsa, 3, 900_000).await;
    balance_on(&a, hsa, 0, 910_000).await;
    plain_txn(&a, hsa, 0, 10_000, "EMPLOYER CONTRIBUTION", "investment").await;
    for p in ["1D", "1M", "1Y", "ALL"] {
        assert_eq!(a.get_api(&format!("/api/v1/hsa?p={p}")).await["hsa"]["contributed_cents"], 10_000, "{p}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn an_account_opened_during_the_period_has_a_sane_return(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let (old, new) = (manual_account(&a, "brokerage", "Old").await, manual_account(&a, "brokerage", "New").await);
    balance_on(&a, old, 400, 100_000).await;
    balance_on(&a, old, 0, 100_000).await;
    balance_on(&a, new, 3, 1_000_000).await;
    balance_on(&a, new, 0, 1_010_000).await;
    let d = a.get_api("/api/v1/investments?p=1Y").await;
    let rate = |v: &Value| (v["return_rate"].as_f64().unwrap() * 10_000.0).round();
    let mine = d["accounts"].as_array().unwrap().iter().find(|x| x["name"] == "New").unwrap();
    assert_eq!((rate(mine), &mine["gain_cents"]), (100.0, &serde_json::json!(10_000)));
    assert_eq!(rate(&d["perf"]), 91.0, "100 on 11,000 together");
}

#[sqlx::test(migrations = "./migrations")]
async fn past_balances_can_be_changed_and_deleted(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let loan = manual_account(&a, "loan", "Car loan").await;
    let day = |n: i64| (a.state.cfg.today() - chrono::Duration::days(n)).to_string();
    let url = format!("/accounts/{loan}/balances");
    for (n, v) in [(20, "900"), (10, "800")] {
        a.post_api(&url, &[("date", day(n)), ("balance", v.into())]).await;
    }
    // Typed on the wrong day, and wrong.
    a.post_api(&url, &[("was", day(20)), ("date", day(19)), ("balance", "950".into())]).await;
    let list = a.get_api(&format!("/api/v1/accounts/{loan}")).await["balances"].clone();
    assert_eq!(list, serde_json::json!([[day(10), 80_000], [day(19), 95_000]]));
    let r = a.post_api(&url, &[("was", day(19)), ("date", day(10)), ("balance", "1".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "never overwrites another day's");
    a.post_api(&format!("{url}/delete"), &[("date", day(10))]).await;
    assert_eq!(display_balance(&a, loan).await, Some(95_000));
    // A bank's own balances aren't yours to change.
    let bank = plain_account(&a, "Bank", "checking").await;
    balance_on(&a, bank, 1, 100).await;
    assert_eq!(a.post_api(&format!("/accounts/{bank}/balances/delete"), &[("date", day(1))]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn transactions_can_be_added_by_hand_changed_and_deleted(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let dining = a.category_id("Dining").await;
    let day = |n: i64| (a.state.cfg.today() - chrono::Duration::days(n)).to_string();
    let entry = |account: String, amount: &str, date: String| {
        vec![("account_id", account), ("name", "Night market".to_string()), ("amount", amount.into()), ("direction", "out".into()), ("date", date), ("balance", "1".into())]
    };
    // Cash makes its own account once, and with no balance on record there's none to move.
    for _ in 0..2 {
        let mut f = entry("cash".into(), "12.50", day(1));
        f.push(("category_id", dining.to_string()));
        let r = a.post_api("/api/v1/transactions", &f).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE source_name = 'Cash'").await, 1);
    let of = async |r: &str| a.get_api(&format!("/api/v1/transactions?amounts={r}")).await["count"].as_i64().unwrap();
    // Several ranges add up; the wrong way round and nonsense are harmless.
    let every = a.get_api("/api/v1/transactions").await["count"].as_i64().unwrap();
    assert_eq!((of("0-12").await + of("12.01-").await, of("0-12,12.01-").await), (every, every));
    assert_eq!((of("13-12").await, of("abc-,x").await), (of("12-13").await, every));
    let list = a.get_api("/api/v1/transactions?min=12&max=13").await;
    assert_eq!((&list["count"], &list["outflow_cents"], &list["rows"][0]["by_hand"], &list["rows"][0]["title"]), (&2.into(), &(-2_500).into(), &true.into(), &"Night market".into()));
    assert_eq!(a.get_api("/api/v1/spending").await["trend"].as_array().unwrap().iter().map(|p| p[1].as_i64().unwrap()).sum::<i64>(), 2_500);

    // An account whose balance you keep: the balance goes along, and comes back when it's deleted.
    let wallet = manual_account(&a, "checking", "Wallet").await;
    a.post_api(&format!("/accounts/{wallet}/balances"), &[("date", day(5)), ("balance", "100".into())]).await;
    let id = a.post_api("/api/v1/transactions", &entry(wallet.to_string(), "20", day(2))).await.json()["id"].as_str().unwrap().to_string();
    assert_eq!(display_balance(&a, wallet).await, Some(8_000));
    let r = a.post_api(&format!("/api/v1/transactions/{id}"), &[("name", "Fair".into()), ("amount", "30".into()), ("direction", "out".into()), ("date", day(3))]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(display_balance(&a, wallet).await, Some(7_000));
    // One from before the balance was typed is already in it.
    a.post_api("/api/v1/transactions", &entry(wallet.to_string(), "5", day(9))).await;
    assert_eq!(display_balance(&a, wallet).await, Some(7_000));
    a.post_api(&format!("/api/v1/transactions/{id}/delete"), &[]).await;
    assert_eq!(display_balance(&a, wallet).await, Some(10_000));

    // Not a bank's, not in the future, not nothing.
    let bank = plain_txn(&a, wallet, 1, -500, "SHOP", "expense").await;
    assert_eq!(a.post_api(&format!("/api/v1/transactions/{bank}/delete"), &[]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    for (amount, date) in [("5", day(-1)), ("0", day(0)), ("abc", day(0))] {
        assert_eq!(a.post_api("/api/v1/transactions", &entry("cash".into(), amount, date)).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_years_income_adds_up_by_payer_and_month(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let bank = plain_account(&a, "Bank", "checking").await;
    for (day, cents, payee) in [("2025-02-10", 100_000, "CLIENT ONE"), ("2025-03-10", 150_000, "CLIENT ONE"), ("2025-03-11", 40_000, "CLIENT TWO"), ("2024-12-31", 7_000, "CLIENT ONE")] {
        let id = plain_txn(&a, bank, 0, cents, payee, "income").await;
        sqlx::query("UPDATE transactions SET posted_date = $2::date WHERE id = $1").bind(id).bind(day.parse::<chrono::NaiveDate>().unwrap()).execute(&a.state.db).await.unwrap();
    }
    let y = a.get_api("/api/v1/income/year?year=2025").await;
    assert_eq!((&y["years"], &y["total_cents"]), (&serde_json::json!([2025, 2024]), &serde_json::json!(290_000)));
    assert_eq!(y["months"][2], serde_json::json!(["2025-03-01", 190_000]));
    let lines: Vec<(&str, i64, i64)> = y["lines"].as_array().unwrap().iter().map(|l| (l["payee"].as_str().unwrap(), l["total_cents"].as_i64().unwrap(), l["count"].as_i64().unwrap())).collect();
    assert_eq!(lines, [("CLIENT ONE", 250_000, 2), ("CLIENT TWO", 40_000, 1)]);
    assert_eq!(a.get_api("/api/v1/income/year").await["year"], 2025, "the newest with income");
    assert_eq!(y["history_from"], "2024-12-31");
}

#[sqlx::test(migrations = "./migrations")]
async fn leaving_check_columns_leaves_no_account_in_the_lists(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let new = [("account_id", "new"), ("new_name", "Temp"), ("new_institution", "Somewhere"), ("new_type", "checking")];
    let csv = "Date,Description,Amount\n2026-01-05,Coffee,-4\n";
    upload(&a, &new, csv).await;
    assert_eq!(a.get_api("/api/v1/accounts").await["groups"], serde_json::json!([]));
    assert!(!a.get("/settings/import").await.body.contains("Temp"));
    // Coming back to it and importing makes it real.
    upload(&a, &new, csv).await;
    let id: Uuid = sqlx::query_scalar("SELECT id FROM accounts WHERE source_name = 'Temp'").fetch_one(&a.state.db).await.unwrap();
    import(&a, id, "transactions", csv, None).await;
    assert_eq!(a.get_api("/api/v1/accounts").await["groups"][0]["accounts"][0]["name"], "Temp");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_categorys_totals_count_only_its_part_of_a_split(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let bank = plain_account(&a, "Bank", "checking").await;
    let id = plain_txn(&a, bank, 1, -10_000, "BIG STORE", "expense").await;
    let cat = |name: &'static str| {
        let db = a.state.db.clone();
        async move { sqlx::query_scalar::<_, i64>("SELECT id FROM categories WHERE name = $1").bind(name).fetch_one(&db).await.unwrap().to_string() }
    };
    let (food, dining) = (cat("Groceries").await, cat("Dining").await);
    let lines = [("lines[0][category_id]", food.clone()), ("lines[0][amount]", "70".into()), ("lines[1][category_id]", dining.clone()), ("lines[1][amount]", "30".into())];
    let r = a.post_api(&format!("/transactions/{id}/splits"), &lines).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(a.get_api(&format!("/api/v1/transactions?category={food}")).await["outflow_cents"], -7_000);
    assert_eq!(a.get_api("/api/v1/transactions").await["outflow_cents"], -10_000);
    // Several categories: every part in any of them, plus the ones without a category if asked.
    plain_txn(&a, bank, 2, -500, "MYSTERY", "expense").await;
    let of = async |c: String| {
        let t = a.get_api(&format!("/api/v1/transactions?category={c}")).await;
        (t["count"].as_i64().unwrap(), t["outflow_cents"].as_i64().unwrap())
    };
    assert_eq!(of(format!("{food},{dining}")).await, (1, -10_000));
    assert_eq!(of(format!("{food},none")).await, (2, -7_500));
    assert_eq!(of(format!("{food},none&counts=spending")).await, (2, -7_500));
    assert_eq!(of("none".into()).await, (1, -500));
    assert_eq!(of("nonsense".into()).await, (2, -10_500));
}

#[sqlx::test(migrations = "./migrations")]
async fn undoing_a_bulk_change_keeps_what_you_changed_since(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (one, two, three) = (plain_txn(&a, card, 9, -1_000, "SHOP ONE", "expense").await, plain_txn(&a, card, 5, -2_000, "SHOP TWO", "expense").await, plain_txn(&a, card, 1, -3_000, "SHOP THREE", "expense").await);
    let (groceries, dining, travel) = (a.category_id("Groceries").await, a.category_id("Dining").await, a.category_id("Travel").await);
    let mut pairs: Vec<(&str, String)> = [one, two, three].iter().map(|i| ("ids", i.to_string())).collect();
    pairs.extend([("category_id", groceries.to_string()), ("always", "1".into())]);
    let moved = a.post_api("/transactions/bulk_category", &pairs).await.json()["undo_id"].as_str().unwrap().to_string();
    // Afterwards one is filed by hand, one is split, and one merchant's rule is changed.
    sqlx::query("UPDATE transactions SET category_id = $2 WHERE id = $1").bind(one).bind(dining).execute(&a.state.db).await.unwrap();
    let lines = [("lines[0][category_id]", dining.to_string()), ("lines[0][amount]", "15".into()), ("lines[1][category_id]", groceries.to_string()), ("lines[1][amount]", "5".into())];
    assert_eq!(a.post_api(&format!("/transactions/{two}/splits"), &lines).await.status, StatusCode::OK);
    sqlx::query("UPDATE category_rules SET set_category_id = $1 WHERE pattern = 'SHOP ONE'").bind(travel).execute(&a.state.db).await.unwrap();

    let r = a.post_api("/transactions/bulk_undo", &[("undo_id", moved)]).await;
    assert_eq!(r.json()["message"], "Put 1 transaction back, but not the 2 you changed since");
    let now = |id: Uuid| format!("SELECT coalesce(category_id, 0) FROM transactions WHERE id = '{id}'");
    assert_eq!((a.scalar::<i64>(&now(one)).await, a.scalar::<i64>(&now(three)).await), (dining, 0));
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transaction_splits").await, 2);
    assert_eq!(a.scalar::<String>("SELECT string_agg(pattern, ',') FROM category_rules WHERE field = 'payee'").await, "SHOP ONE", "the rule you changed stays, the others go");
}

#[sqlx::test(migrations = "./migrations")]
async fn undoing_an_import_takes_its_suggested_payer_too(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let bank = manual_account(&a, "checking", "Bank").await;
    let mut csv = String::from("Date,Description,Amount\n");
    for n in 0..8 {
        csv += &format!("{},WIDGET CO PAYROLL,2000\n", a.state.cfg.today() - chrono::Duration::days(14 * n + 1));
    }
    import(&a, bank, "transactions", &csv, None).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM income_sources WHERE status = 'suggested'").await, 1);
    let id: i64 = a.scalar("SELECT id FROM csv_imports").await;
    undo(&a, id).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM income_sources").await, 0);
    // One you confirmed is your decision, so it stays.
    import(&a, bank, "transactions", &csv, None).await;
    sqlx::query("UPDATE income_sources SET status = 'confirmed'").execute(&a.state.db).await.unwrap();
    let id: i64 = a.scalar("SELECT id FROM csv_imports").await;
    undo(&a, id).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM income_sources").await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn accounts_say_when_they_were_last_pulled(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    // The bank's own balance date is old, but it was asked just now.
    sqlx::query("UPDATE balance_snapshots SET as_of_date = as_of_date - 5").execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE connections SET last_success_at = now()").execute(&a.state.db).await.unwrap();
    let hand = manual_account(&a, "checking", "By hand").await;
    a.post_api(&format!("/accounts/{hand}/balances"), &[("date", "2026-01-05".into()), ("balance", "10".into())]).await;
    let page = a.get_api("/api/v1/accounts").await;
    let all: Vec<&serde_json::Value> = page["groups"].as_array().unwrap().iter().flat_map(|g| g["accounts"].as_array().unwrap()).collect();
    let today = a.state.cfg.today().to_string();
    assert!(all.len() > 1);
    for x in all {
        assert_eq!(x["updated_on"], if x["is_manual"] == true { json!("2026-01-05") } else { json!(today) }, "{x}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_years_spending_adds_up_by_merchant_and_month(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    for (day, cents, payee, kind) in [("2025-02-10", -10_000, "SHOP ONE", "expense"), ("2025-03-10", -5_000, "SHOP ONE", "expense"), ("2025-03-12", 2_000, "SHOP ONE", "refund"), ("2025-03-11", -4_000, "SHOP TWO", "expense"), ("2025-04-01", 9_000, "PAYMENT", "transfer"), ("2024-12-31", -700, "SHOP ONE", "expense")] {
        let id = plain_txn(&a, card, 0, cents, payee, kind).await;
        sqlx::query("UPDATE transactions SET posted_date = $2::date WHERE id = $1").bind(id).bind(day.parse::<chrono::NaiveDate>().unwrap()).execute(&a.state.db).await.unwrap();
    }
    let y = a.get_api("/api/v1/spending/year?year=2025").await;
    assert_eq!((&y["years"], &y["total_cents"], &y["history_from"]), (&json!([2025, 2024]), &json!(17_000), &json!("2024-12-31")));
    assert_eq!(y["months"][2], json!(["2025-03-01", 7_000]));
    let lines: Vec<(&str, i64, i64)> = y["lines"].as_array().unwrap().iter().map(|l| (l["payee"].as_str().unwrap(), l["total_cents"].as_i64().unwrap(), l["count"].as_i64().unwrap())).collect();
    assert_eq!(lines, [("SHOP ONE", 13_000, 3), ("SHOP TWO", 4_000, 1)]);
}

#[sqlx::test(migrations = "./migrations")]
async fn categories_count_in_every_category_theyre_under(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    for (name, kind) in [("Food", "expense"), ("Going out", "expense"), ("Work", "income")] {
        a.post_api("/settings/categories", &[("name", name.into()), ("kind", kind.into()), ("color", "#4f9cf0".into())]).await;
    }
    let (food, out, work) = (a.category_id("Food").await, a.category_id("Going out").await, a.category_id("Work").await);
    let (dining, groceries, travel, pay) = (a.category_id("Dining").await, a.category_id("Groceries").await, a.category_id("Travel").await, a.category_id("Paycheck").await);
    let under = |id: i64, name: &'static str, parents: String| {
        let a = &a;
        async move { a.post_api(&format!("/settings/categories/{id}"), &[("name", name.into()), ("color", "#4f9cf0".into()), ("parents", parents)]).await.status }
    };
    let (ok, no) = (StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(under(dining, "Dining", format!("{food},{out}")).await, ok);
    assert_eq!(under(groceries, "Groceries", food.to_string()).await, ok);
    assert_eq!(under(pay, "Paycheck", work.to_string()).await, ok);
    assert_eq!(under(food, "Food", out.to_string()).await, no, "a parent can't go under another");
    assert_eq!(under(travel, "Travel", dining.to_string()).await, no, "nor anything under a subcategory");
    assert_eq!(under(travel, "Travel", travel.to_string()).await, no, "itself");
    assert_eq!(under(travel, "Travel", work.to_string()).await, no, "income isn't spending");
    assert_eq!(under(travel, "Travel", "999999".into()).await, no, "no such category");
    // A change that says nothing about parents leaves them.
    a.post_api(&format!("/settings/categories/{dining}"), &[("name", "Dining".into()), ("color", "#4f9cf0".into())]).await;
    let parents = |v: &Value, id: i64| v["categories"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["parent_ids"].clone();
    assert_eq!(parents(&a.get_api("/api/v1/categories").await, dining), json!([food, out]));

    let file = |id: Uuid, c: i64| {
        let a = &a;
        async move { assert_eq!(a.post_api(&format!("/transactions/{id}/category"), &[("category_id", c.to_string())]).await.status, StatusCode::OK) }
    };
    file(plain_txn(&a, card, 0, -5_000, "BISTRO", "expense").await, dining).await;
    file(plain_txn(&a, card, 0, 1_000, "BISTRO BACK", "refund").await, dining).await;
    file(plain_txn(&a, card, 0, -300, "SNACK", "expense").await, food).await;
    // Split between two categories under the same one.
    let split = plain_txn(&a, card, 0, -2_000, "BIG STORE", "expense").await;
    let r = a
        .post_api(
            &format!("/transactions/{split}/splits"),
            &[("lines[0][category_id]", dining.to_string()), ("lines[0][amount]", "5".into()), ("lines[1][category_id]", groceries.to_string()), ("lines[1][amount]", "15".into())],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Filed under Dining too, but its money is Travel's.
    let flight = plain_txn(&a, card, 0, -9_000, "AIRLINE", "expense").await;
    file(flight, travel).await;
    a.post_api(&format!("/transactions/{flight}/also"), &[("ids", dining.to_string())]).await;

    let month = lumaurel::util::month_key(a.state.cfg.today());
    a.post_api("/spending/limits", &[("category_id", food.to_string()), ("month", month), ("limit", "50".into())]).await;
    let v = a.get_api("/api/v1/spending").await;
    let row = |v: &Value, id: i64| v["rows"].as_array().unwrap().iter().find(|r| r["category_id"] == id).cloned().unwrap();
    assert_eq!(v["total_cents"], 15_300, "each counted once");
    let f = row(&v, food);
    assert_eq!((&f["spent_cents"], &f["count"], &f["own_cents"], &f["limit_cents"]), (&json!(6_300), &json!(4), &json!(300), &json!(5_000)), "the split is one purchase");
    assert_eq!(row(&v, out)["spent_cents"], 4_500);
    assert_eq!(row(&v, dining)["spent_cents"], 4_500);
    assert_eq!(a.get_api("/api/v1/overview").await["month"]["spent_cents"], 15_300);
    let y = a.get_api("/api/v1/spending/year").await;
    let yf = y["by_category"].as_array().unwrap().iter().find(|r| r["category_id"] == food).unwrap();
    assert!(yf["total_cents"].as_i64().unwrap() >= 6_300 - 2_000);

    // Leaving Dining out takes its money out everywhere on the page, but limits and the budget still see it.
    let h = a.get_api(&format!("/api/v1/spending?hide={dining}")).await;
    assert_eq!((&h["total_cents"], &h["trend"][11][1], &h["budget_spent_cents"]), (&json!(10_800), &json!(10_800), &json!(15_300)));
    let f = row(&h, food);
    assert_eq!((&f["spent_cents"], &f["limit_spent_cents"], &f["limit_cents"]), (&json!(1_800), &json!(6_300), &json!(5_000)));
    assert!(!h["rows"].as_array().unwrap().iter().any(|r| r["category_id"] == dining || r["category_id"] == out));
    let odd = plain_txn(&a, card, 0, -700, "WHO KNOWS", "expense").await;
    assert_eq!(a.get_api("/api/v1/spending?hide=none").await["total_cents"], 15_300);
    sqlx::query("DELETE FROM transactions WHERE id = $1").bind(odd).execute(&a.state.db).await.unwrap();

    let page = a.get_api(&format!("/api/v1/spending/{food}")).await;
    assert_eq!((&page["spent_cents"], &page["own_cents"], page["rows"].as_array().unwrap().len()), (&json!(6_300), &json!(300), 5));
    let kid = |id: i64| page["children"].as_array().unwrap().iter().find(|c| c["category_id"] == id).unwrap()["spent_cents"].clone();
    assert_eq!((kid(dining), kid(groceries)), (json!(4_500), json!(1_500)));
    let line = |id: Uuid| page["rows"].as_array().unwrap().iter().find(|r| r["id"] == id.to_string()).unwrap()["in_category_cents"].clone();
    assert_eq!((line(split), line(flight)), (json!(-2_000), json!(0)));

    // The list: a parent brings what's under it, and two that share one count it once.
    let t = a.get_api(&format!("/api/v1/transactions?category={food},{out}")).await;
    assert_eq!((&t["count"], &t["outflow_cents"], &t["inflow_cents"], &t["elsewhere"]), (&json!(5), &json!(-7_300), &json!(1_000), &json!(1)));

    // "x": without the ones under it.
    assert_eq!(a.get_api(&format!("/api/v1/transactions?category={food}x,{groceries}")).await["outflow_cents"], -1_800);

    // From the parent's side: which ones are under it.
    let has = |id: i64, name: &'static str, parents: &'static str, children: String| {
        let a = &a;
        async move { a.post_api(&format!("/settings/categories/{id}"), &[("name", name.into()), ("color", "#4f9cf0".into()), ("parents", parents.into()), ("children", children)]).await.status }
    };
    assert_eq!(has(out, "Going out", "", format!("{dining},{travel}")).await, ok);
    assert_eq!(has(out, "Going out", "", food.to_string()).await, no, "a parent can't go under it");
    assert_eq!(has(out, "Going out", "", pay.to_string()).await, no, "income isn't spending");
    assert_eq!(a.post_api(&format!("/settings/categories/{dining}"), &[("name", "Dining".into()), ("color", "#4f9cf0".into()), ("children", travel.to_string())]).await.status, no, "nothing under a subcategory");
    let v = a.get_api("/api/v1/categories").await;
    assert_eq!((parents(&v, dining), parents(&v, travel)), (json!([food, out]), json!([out])), "refused changes change nothing");
    assert_eq!(has(out, "Going out", "", dining.to_string()).await, ok);

    // A limit on one with nothing spent still brings its parent.
    let pets = a.category_id("Gifts").await;
    a.post_api("/settings/categories", &[("name", "Family".into()), ("kind", "expense".into()), ("color", "#4f9cf0".into()), ("children", pets.to_string())]).await;
    let family = a.category_id("Family").await;
    a.post_api("/spending/limits", &[("category_id", pets.to_string()), ("month", lumaurel::util::month_key(a.state.cfg.today())), ("limit", "50".into())]).await;
    assert_eq!(row(&a.get_api("/api/v1/spending").await, family)["spent_cents"], 0);

    // Income works the same way.
    let checking = plain_account(&a, "Checking", "checking").await;
    file(plain_txn(&a, checking, 0, 100_000, "EMPLOYER", "income").await, pay).await;
    let i = a.get_api(&format!("/api/v1/income/{work}")).await;
    assert_eq!((&i["spent_cents"], &i["children"][0]["spent_cents"]), (&json!(100_000), &json!(100_000)));

    // A backup keeps them.
    let mut conn = a.state.db.acquire().await.unwrap();
    let file = lumaurel::backup::make(&mut conn, chrono::Utc::now()).await.unwrap();
    sqlx::query("DELETE FROM category_parents").execute(&mut *conn).await.unwrap();
    lumaurel::backup::restore(&mut conn, &file).await.map_err(|_| "restore").unwrap();
    drop(conn);
    assert_eq!(parents(&a.get_api("/api/v1/categories").await, dining), json!([food, out]));

    // Archiving a parent changes nothing under it; deleting it only takes them out of it.
    a.post_api(&format!("/settings/categories/{food}/archive"), &[("archived", "1".into())]).await;
    assert_eq!(row(&a.get_api("/api/v1/spending").await, food)["spent_cents"], 6_300);
    assert_eq!(under(travel, "Travel", food.to_string()).await, no, "an archived one takes nothing new");
    assert_eq!(under(dining, "Dining", format!("{food},{out}")).await, ok, "but keeps what it has");
    assert_eq!(a.post_api(&format!("/settings/categories/{food}/delete"), &[]).await.status, ok);
    let v = a.get_api("/api/v1/categories").await;
    assert_eq!((parents(&v, dining), parents(&v, groceries)), (json!([out]), json!([])));
    assert_eq!(row(&a.get_api("/api/v1/spending").await, dining)["spent_cents"], 4_500);
}

#[sqlx::test(migrations = "./migrations")]
async fn one_charge_can_be_in_several_categories_but_counts_once(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, travel, health, pay) = (a.category_id("Dining").await, a.category_id("Travel").await, a.category_id("Health").await, a.category_id("Paycheck").await);
    let id = plain_txn(&a, card, 0, -6_000, "AIRPORT CAFE", "expense").await;
    let other = plain_txn(&a, card, 0, -1_000, "AIRPORT CAFE", "expense").await;
    let also = format!("/transactions/{id}/also");
    let ids = |list: &[i64]| list.iter().map(|c| ("ids", c.to_string())).collect::<Vec<_>>();
    assert_eq!(a.post_api(&also, &ids(&[travel])).await.status, StatusCode::UNPROCESSABLE_ENTITY, "a main one comes first");
    a.post_api(&format!("/transactions/{id}/category"), &[("category_id", dining.to_string())]).await;
    assert_eq!(a.post_api(&also, &ids(&[pay])).await.status, StatusCode::UNPROCESSABLE_ENTITY, "income isn't spending");
    assert_eq!(a.post_api(&also, &ids(&[travel, dining, health, travel])).await.status, StatusCode::OK);
    let row = |v: serde_json::Value| v["rows"].as_array().unwrap().iter().find(|r| r["id"] == id.to_string()).cloned();
    let all = a.get_api("/api/v1/transactions").await;
    assert_eq!(row(all.clone()).unwrap()["also_category_ids"], json!([travel, health]));
    assert_eq!(all["rows"].as_array().unwrap().iter().find(|r| r["id"] == other.to_string()).unwrap()["also_category_ids"], json!([]), "the merchant's others aren't touched");

    // Listed under Travel, adding nothing there or to the total.
    let t = a.get_api(&format!("/api/v1/transactions?category={travel}")).await;
    assert_eq!((&t["count"], &t["outflow_cents"], &t["elsewhere"]), (&json!(1), &json!(0), &json!(1)));
    // Under both of its categories it's one row, counted once.
    let t = a.get_api(&format!("/api/v1/transactions?category={travel},{dining}")).await;
    assert_eq!((row(t.clone()).is_some(), &t["elsewhere"]), (true, &json!(0)));
    assert_eq!(t["outflow_cents"], a.get_api(&format!("/api/v1/transactions?category={dining}")).await["outflow_cents"]);
    let page = a.get_api(&format!("/api/v1/spending/{travel}")).await;
    assert_eq!((&page["spent_cents"], &row(page.clone()).unwrap()["in_category_cents"]), (&json!(0), &json!(0)));
    assert_eq!(a.get_api("/api/v1/spending").await["total_cents"], 7_000);

    // Always files the merchant's others the same way, extras included.
    a.post_api(&format!("/transactions/{id}/category"), &[("category_id", dining.to_string()), ("always", "1".into())]).await;
    a.post_api("/settings/rules/rerun", &[]).await;
    let all = a.get_api("/api/v1/transactions").await;
    let r = row(all.clone()).unwrap();
    assert_eq!((&r["also_category_ids"], r["merchant_rule"].is_i64()), (&json!([travel, health]), true));
    let o = all["rows"].as_array().unwrap().iter().find(|r| r["id"] == other.to_string()).cloned().unwrap();
    assert_eq!((&o["category_id"], &o["also_category_ids"]), (&json!(dining), &json!([travel, health])));

    // Making another one the main takes it off the extras; undoing a bulk change puts both back.
    a.post_api("/transactions/bulk_category", &[("ids", id.to_string()), ("category_id", travel.to_string())]).await;
    assert_eq!(row(a.get_api("/api/v1/transactions").await).unwrap()["also_category_ids"], json!([health]));
    assert_eq!(a.post_api("/transactions/bulk_undo", &[]).await.status, StatusCode::OK);
    let r = row(a.get_api("/api/v1/transactions").await).unwrap();
    assert_eq!((&r["category_id"], &r["also_category_ids"]), (&json!(dining), &json!([travel, health])));

    // A deleted category goes from it, and a split has a category per line instead.
    a.post_api(&format!("/settings/categories/{health}/archive"), &[("archived", "1".into())]).await;
    a.post_api(&format!("/settings/categories/{health}/delete"), &[]).await;
    assert_eq!(row(a.get_api("/api/v1/transactions").await).unwrap()["also_category_ids"], json!([travel]));
    let split = [("lines[0][category_id]", dining.to_string()), ("lines[0][amount]", "40".into()), ("lines[1][category_id]", travel.to_string()), ("lines[1][amount]", "20".into())];
    assert_eq!(a.post_api(&format!("/transactions/{id}/splits"), &split).await.status, StatusCode::OK);
    assert_eq!(row(a.get_api("/api/v1/transactions").await).unwrap()["also_category_ids"], json!([]));
    assert_eq!(a.post_api(&also, &ids(&[travel])).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_rule_can_file_under_several_categories(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, travel, health, pay) = (a.category_id("Dining").await, a.category_id("Travel").await, a.category_id("Health").await, a.category_id("Paycheck").await);
    let auto = plain_txn(&a, card, 0, -6_000, "CORNER SHOP", "expense").await;
    let yours = plain_txn(&a, card, 0, -1_000, "CORNER SHOP", "expense").await;
    a.post_api(&format!("/transactions/{yours}/category"), &[("category_id", dining.to_string())]).await;
    let form = |also: Option<String>| {
        let mut f = vec![("field", "payee".to_string()), ("match", "contains".into()), ("pattern", "corner".into()), ("set_category_id", dining.to_string()), ("enabled", "1".into())];
        f.extend(also.map(|v| ("also", v)));
        f
    };
    let filed = async |id: Uuid| -> (Option<i64>, Vec<i64>) {
        sqlx::query_as("SELECT category_id, also_category_ids FROM transactions WHERE id = $1").bind(id).fetch_one(&a.state.db).await.unwrap()
    };
    for bad in [pay.to_string(), "999999".into(), "x".into()] {
        assert_eq!(a.post_api("/settings/rules", &form(Some(bad.clone()))).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert_eq!(a.post_api("/settings/rules", &form(Some(format!("{travel},{dining},{travel}")))).await.status, StatusCode::OK);
    assert_eq!(filed(auto).await, (Some(dining), vec![travel]));
    assert_eq!(filed(yours).await, (Some(dining), vec![]), "one you filed yourself stays as it is");
    assert_eq!(a.get_api("/api/v1/spending").await["total_cents"], 7_000, "counted once");
    let rule = a.get_api("/api/v1/rules").await["rules"][0].clone();
    assert_eq!(rule["also_category_ids"], json!([travel]));
    let url = format!("/settings/rules/{}", rule["id"]);

    // Changing nothing but the extras still moves what it filed, and the preview says so without saving.
    let mut preview = form(Some(format!("{travel},{health}")));
    preview.push(("preview", "1".into()));
    let p = a.post_api(&url, &preview).await.json();
    assert_eq!((&p["message"], &p["changes"][0]["also"]), (&json!("1"), &json!(["Travel", "Health"])));
    assert_eq!(filed(auto).await.1, [travel]);
    a.post_api(&url, &form(Some(format!("{travel},{health}")))).await;
    assert_eq!(filed(auto).await.1, [travel, health]);
    a.post_api(&url, &form(None)).await;
    assert_eq!(filed(auto).await.1, [travel, health], "a form without the field keeps them");

    // Off, it files nothing; back on, it does again. Deleting a category takes it off the rule.
    let toggle = format!("/api/v1/rules/{}/toggle", rule["id"]);
    a.post_api(&toggle, &[]).await;
    assert!(filed(auto).await.1.is_empty());
    a.post_api(&toggle, &[]).await;
    assert_eq!(filed(auto).await.1, [travel, health]);
    a.post_api(&format!("/settings/categories/{health}/archive"), &[("archived", "1".into())]).await;
    assert_eq!(filed(auto).await.1, [travel, health], "what's already in an archived one stays");
    a.post_api(&format!("/settings/categories/{health}/delete"), &[]).await;
    assert_eq!(filed(auto).await.1, [travel]);
    assert_eq!(a.get_api("/api/v1/rules").await["rules"][0]["also_category_ids"], json!([travel]));
    a.post_api(&format!("{url}/delete"), &[]).await;
    assert!(filed(auto).await.1.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn reviewing_a_merchant_can_file_it_under_several_categories(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, travel, pay) = (a.category_id("Dining").await, a.category_id("Travel").await, a.category_id("Paycheck").await);
    let id = plain_txn(&a, card, 0, -6_000, "CORNER SHOP", "expense").await;
    let save = |also: i64| vec![("ids", id.to_string()), ("category_id", dining.to_string()), ("always", "1".into()), ("also", also.to_string())];
    assert_eq!(a.post_api("/transactions/bulk_category", &save(pay)).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM category_rules").await, 0, "nothing is saved when one doesn't fit");
    assert_eq!(a.post_api("/transactions/bulk_category", &save(travel)).await.status, StatusCode::OK);
    let row = a.get_api("/api/v1/transactions").await["rows"][0].clone();
    assert_eq!((&row["category_id"], &row["also_category_ids"], row["merchant_rule"].is_i64()), (&json!(dining), &json!([travel]), true));
    let new = plain_txn(&a, card, 0, -1_000, "CORNER SHOP", "expense").await;
    a.post_api("/settings/rules/rerun", &[]).await;
    let also = format!("SELECT array_to_string(also_category_ids, ',') FROM transactions WHERE id = '{new}'");
    assert_eq!(a.scalar::<String>(&also).await, travel.to_string(), "new ones follow");
    a.post_api("/transactions/bulk_undo", &[]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM category_rules").await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn undoing_always_puts_a_rules_other_categories_back(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, travel, health) = (a.category_id("Dining").await, a.category_id("Travel").await, a.category_id("Health").await);
    let one = plain_txn(&a, card, 0, -6_000, "CORNER SHOP", "expense").await;
    let other = plain_txn(&a, card, 0, -1_000, "CORNER SHOP", "expense").await;
    let always = [("category_id", dining.to_string()), ("always", "1".into())];
    let also = |of: &str| format!("SELECT array_to_string(also_category_ids, ',') FROM {of}");
    let (rule, others) = (also("category_rules"), also(&format!("transactions WHERE id = '{other}'")));
    let category = format!("/transactions/{one}/category");
    a.post_api(&category, &always).await;
    a.post_api(&format!("/transactions/{one}/also"), &[("ids", travel.to_string())]).await;
    assert_eq!((a.scalar::<String>(&rule).await, a.scalar::<String>(&others).await), (String::new(), String::new()), "adding one by hand is for that one");

    let listed = a.get_api("/api/v1/transactions").await;
    let on = |id: Uuid| listed["rows"].as_array().unwrap().iter().find(|r| r["id"] == id.to_string()).unwrap()["merchant_rule"].is_i64();
    assert_eq!((on(one), on(other)), (false, true), "the switch is off until the rule files it the same way");

    // The other one only gains a category, its main one stays: Undo has to notice that too.
    a.post_api(&category, &always).await;
    assert_eq!((a.scalar::<String>(&rule).await, a.scalar::<String>(&others).await), (travel.to_string(), travel.to_string()));
    a.post_api("/transactions/bulk_undo", &[]).await;
    assert_eq!((a.scalar::<String>(&rule).await, a.scalar::<String>(&others).await), (String::new(), String::new()));

    // Many at once only pick the main one: the rule keeps the others that still fit.
    a.post_api(&category, &always).await;
    let bulk = [("ids", other.to_string()), ("category_id", health.to_string()), ("always", "1".into())];
    a.post_api("/transactions/bulk_category", &bulk).await;
    assert_eq!(a.scalar::<String>(&rule).await, travel.to_string());
    let pay = a.category_id("Paycheck").await;
    a.post_api("/transactions/bulk_category", &[("ids", other.to_string()), ("category_id", pay.to_string()), ("always", "1".into())]).await;
    assert_eq!(a.scalar::<String>(&rule).await, "", "spending doesn't go with income");
    a.post_api("/transactions/bulk_undo", &[]).await;
    assert_eq!(a.scalar::<String>(&rule).await, travel.to_string());
}

#[sqlx::test(migrations = "./migrations")]
async fn funds_called_total_are_imported_and_only_the_sum_line_is_left_out(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let ira = manual_account(&a, "retirement", "IRA").await;
    let csv = "Name,Shares,Value\nTotal Stock Market Index Fund,10,2500.00\nTotal Bond Market Fund,5,500.00\nSP500 Fund,7,700.00\nTotal,,3700.00\n";
    let mut req = import_req(ira, "holdings", csv);
    req.balance_from_holdings = true;
    let r = importer::run(&a.state.db, &a.state.cfg, req).await.unwrap();
    assert_eq!(r.holdings, 3);
    assert_eq!(display_balance(&a, ira).await, Some(370_000));
}

async fn put(a: &App, account: Uuid, id: &str, days_ago: i32, cents: i64, desc: &str, kind: &str) {
    sqlx::query(
        "INSERT INTO transactions (account_id, source_txn_id, posted_date, amount_cents, description_raw, payee_normalized, kind, source)
         VALUES ($1, $2, $3::date - $4::int, $5, $6, upper($6), $7, 'test')",
    )
    .bind(account)
    .bind(id)
    .bind(a.state.cfg.today())
    .bind(days_ago)
    .bind(cents)
    .bind(desc)
    .bind(kind)
    .execute(&a.state.db)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn money_in_and_out_of_an_hsa_is_counted_one_by_one(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let hsa = manual_account(&a, "hsa", "HSA").await;
    let today = a.state.cfg.today();
    for (id, cents, desc, kind) in [("1", 25_000, "Payroll deposit", "income"), ("2", -12_000, "Withdrawal", "expense"), ("3", -9_000, "CORNER PHARMACY", "expense"), ("4", 700, "Dividend", "investment"), ("5", 5_000, "Transfer to funds", "transfer"), ("6", -5_000, "Transfer to funds", "transfer")] {
        put(&a, hsa, id, 0, cents, desc, kind).await;
    }
    let mut conn = a.state.db.acquire().await.unwrap();
    let moves = lumaurel::investments::report::moves(&mut conn, &[hsa]).await.unwrap();
    let mut cents: Vec<i64> = moves[&hsa].iter().map(|m| m.cents).collect();
    cents.sort();
    // Same day, but not netted; the pharmacy is money out, not a market loss; the dividend and the move into funds are neither.
    assert_eq!(cents, vec![-12_000, -9_000, 25_000]);
    assert!(moves[&hsa].iter().all(|m| m.date == today));
}

#[sqlx::test(migrations = "./migrations")]
async fn an_account_turned_into_savings_starts_counting_as_spending(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let id = manual_account(&a, "brokerage", "Pot").await;
    let counts = async || -> bool { sqlx::query_scalar("SELECT include_in_spending FROM accounts WHERE id = $1").bind(id).fetch_one(&a.state.db).await.unwrap() };
    assert!(!counts().await);
    a.post_api(&format!("/accounts/{id}"), &[("display_name", "Pot".into()), ("account_type", "savings".into())]).await;
    assert!(counts().await);
    a.post_api(&format!("/accounts/{id}"), &[("display_name", "Pot".into()), ("account_type", "brokerage".into())]).await;
    assert!(!counts().await);
}

#[sqlx::test(migrations = "./migrations")]
async fn the_transactions_behind_a_spending_figure_add_up_to_it(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let year = a.state.cfg.today().format("%Y").to_string();
    let d = a.get_api(&format!("/api/v1/spending/year?year={year}")).await;
    let list = a.get_api(&format!("/api/v1/transactions?counts=spending&from={year}-01-01&to={year}-12-31")).await;
    let total = d["total_cents"].as_i64().expect("a year's total");
    assert!(total > 0);
    assert_eq!(-(list["outflow_cents"].as_i64().unwrap() + list["inflow_cents"].as_i64().unwrap()), total, "{}", list["count"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_name_left_at_check_columns_can_be_used_for_another_type(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let upload = async |kind: &str| {
        let part = |k: &str, v: &str| format!("--X\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n");
        let body = [part("account_id", "new"), part("new_name", "joint pot"), part("new_institution", "Corner Bank"), part("new_type", kind)].concat()
            + "--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.csv\"\r\nContent-Type: text/csv\r\n\r\nDate,Description,Amount\n11/01/2026,Payment,350.00\n\r\n--X--\r\n";
        a.send(a.req("POST", "/settings/import/inspect").header(header::CONTENT_TYPE, "multipart/form-data; boundary=X").body(Body::from(body)).unwrap()).await
    };
    assert_eq!(upload("checking").await.status, StatusCode::OK);
    let r = upload("savings").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.location());
    assert!(r.body.contains("joint pot"), "the name as typed");
    let kinds: Vec<String> = sqlx::query_scalar("SELECT account_type FROM accounts WHERE institution = 'Corner Bank'").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(kinds, vec!["savings"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn import_without_a_preview_still_stops_for_a_warning_once(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let bank = manual_account(&a, "checking", "Joint").await;
    let csv: String = "Date,Description,Amount\n".to_string() + &(1..6).map(|d| format!("11/0{d}/2026,Shop {d},-{d}.00\n")).collect::<String>();
    let send = async |negate: &str, seen: &str| {
        let pairs = [("account_id", bank.to_string()), ("kind", "transactions".into()), ("csv", csv.clone()), ("mapping[date]", "Date".into()), ("mapping[description]", "Description".into()), ("mapping[amount]", "Amount".into()), ("mapping[date_order]", "MDY".into()), ("mapping[negate]", negate.into()), ("seen_warnings", seen.into()), ("commit_action", "import".into())];
        a.post_form("/settings/import", &pairs).await
    };
    let count = async || -> i64 { sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(bank).fetch_one(&a.state.db).await.unwrap() };
    assert_eq!(send("0", "").await.status, StatusCode::SEE_OTHER);
    assert_eq!(count().await, 5);
    let r = send("1", "").await;
    assert!(r.status == StatusCode::OK && r.body.contains("Nothing was imported yet"), "the flipped signs are shown first");
    assert_eq!(count().await, 5);
    let seen = r.body.split("name=\"seen_warnings\" hidden>").nth(1).unwrap().split("</textarea>").next().unwrap().replace("&#39;", "'").replace("&#x27;", "'").replace("&quot;", "\"").replace("&amp;", "&").replace("&#34;", "\"").replace("&#38;", "&");
    assert_eq!(send("1", &seen).await.status, StatusCode::SEE_OTHER, "it's your call: {seen}");
    assert_eq!(count().await, 10);
}

#[sqlx::test(migrations = "./migrations")]
async fn sample_data_says_so_until_your_own_replaces_it(db: PgPool) {
    let mut a = app(db.clone());
    a.sign_in().await;
    for (loaded, page) in [(false, "/api/v1/overview"), (false, "/api/v1/sidebar"), (true, "/api/v1/overview"), (true, "/api/v1/sidebar")] {
        if loaded {
            lumaurel::demo::mark_sample(&db).await.unwrap();
        }
        assert_eq!(a.get_api(page).await["sample"], loaded, "{page}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn a_demo_screen_cant_start_a_real_sync(db: PgPool) {
    let mut a = signed_in_with_bank(db).await;
    let runs: i64 = a.scalar("SELECT count(*) FROM sync_runs").await;
    sqlx::query("UPDATE owner_sessions SET demo_locked = true").execute(&a.state.db).await.unwrap();
    assert_eq!(a.post_json("/api/sync", serde_json::json!({}), None).await.status, StatusCode::FORBIDDEN);
    sqlx::query("UPDATE owner_sessions SET demo_locked = false").execute(&a.state.db).await.unwrap();
    let real = a.cookie.clone().unwrap();
    a.cookie = Some(format!("{real}; lumaurel_demo=1"));
    assert_eq!(a.post_json("/api/sync", serde_json::json!({}), None).await.status, StatusCode::FORBIDDEN);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM sync_runs").await, runs);
}

#[sqlx::test(migrations = "./migrations")]
async fn tracked_bills_follow_payments_not_refunds(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let bank = manual_account(&a, "checking", "Joint").await;
    sqlx::query("INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date) VALUES ('Corner Gym', 'CORNER GYM', -4000, 'monthly', current_date + 5)").execute(&a.state.db).await.unwrap();
    put(&a, bank, "g1", 9, -4_500, "Corner Gym", "expense").await;
    put(&a, bank, "g2", 2, 1_000, "Corner Gym", "refund").await;
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::recurring::refresh_actuals(&mut conn, a.state.cfg.tz).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT amount_cents FROM recurring WHERE name = 'Corner Gym'").await, -4_500);
}

#[sqlx::test(migrations = "./migrations")]
async fn balances_worked_out_from_your_transactions_follow_the_recorded_ones(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let jar = manual_account(&a, "checking", "Jar").await;
    let day = |n: i64| (a.state.cfg.today() - chrono::Duration::days(n)).to_string();
    a.post_api(&format!("/accounts/{jar}/balances"), &[("date", day(5)), ("balance", "100.00".into())]).await;
    let r = a.post_api("/api/v1/transactions", &[("account_id", jar.to_string()), ("direction", "out".into()), ("name", "Night market".into()), ("amount", "25.00".into()), ("date", day(1)), ("balance", "1".into())]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(display_balance(&a, jar).await, Some(7_500));
    // The recorded one was a typo.
    a.post_api(&format!("/accounts/{jar}/balances"), &[("date", day(5)), ("balance", "200.00".into())]).await;
    assert_eq!(display_balance(&a, jar).await, Some(17_500));
}

#[sqlx::test(migrations = "./migrations")]
async fn investment_lines_are_named_after_the_security_and_what_happened(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let hsa = manual_account(&a, "hsa", "HSA").await;
    let bank = manual_account(&a, "checking", "Joint").await;
    // Stored before the names existed: nothing is synced again.
    put(&a, hsa, "n1", 1, -10_000, "buy 0.5 shares of VTI for $200.00 each - PURCHASED", "investment").await;
    sqlx::query("UPDATE transactions SET payee_normalized = 'VTI' WHERE source_txn_id = 'n1'").execute(&a.state.db).await.unwrap();
    put(&a, hsa, "n2", 40, 321, "VANGUARD S&P 500 ETF", "investment").await;
    put(&a, hsa, "n3", 40, -321, "VANGUARD S&P 500 ETF", "investment").await;
    put(&a, hsa, "n4", 2, 400, "VANGUARD S&P 500 ETF", "investment").await;
    put(&a, hsa, "n5", 3, 90_000, "VANGUARD S&P 500 ETF", "investment").await;
    put(&a, bank, "n6", 1, -500, "Dividend Coffee", "expense").await;
    let titles = async |account: Uuid| -> Vec<String> {
        let v = a.get_api(&format!("/api/v1/transactions?account={account}")).await;
        let mut t: Vec<String> = v["rows"].as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap().to_string()).collect();
        t.sort();
        t
    };
    let fund = |what: &str| format!("Vanguard S&P 500 ETF - {what}");
    assert_eq!(titles(hsa).await, vec!["VTI - Buy".to_string(), fund("Dividend"), fund("Dividend"), fund("Reinvestment"), fund("Sell")]);
    assert_eq!(titles(bank).await, vec!["Dividend Coffee"], "only in investment accounts");
    // Your own name still wins.
    sqlx::query("UPDATE transactions SET display_name = 'First buy' WHERE source_txn_id = 'n1'").execute(&a.state.db).await.unwrap();
    assert!(titles(hsa).await.contains(&"First buy".to_string()));
}

#[sqlx::test(migrations = "./migrations")]
async fn removing_a_passkey_signs_out_what_it_had_signed_in(db: PgPool) {
    use lumaurel::auth::passkeys::{self, Removed};
    let a = app(db);
    let mut conn = a.state.db.acquire().await.unwrap();
    let mut ids = vec![];
    for n in ["laptop", "phone"] {
        ids.push(sqlx::query_scalar::<_, Uuid>("INSERT INTO passkeys (credential_id, passkey, device_label) VALUES ($1, '{}', $1) RETURNING id").bind(n).fetch_one(&mut *conn).await.unwrap());
    }
    let key = &a.state.keys.sessions;
    let mut tokens = vec![];
    for p in [Some(ids[0]), Some(ids[0]), Some(ids[1]), None] {
        tokens.push(sessions::start(&mut conn, key, None, false, false, p).await.unwrap());
    }
    let me = sessions::id_for(key, &tokens[0]);
    assert_eq!(passkeys::remove(&mut conn, Uuid::new_v4(), &me).await.unwrap(), Removed::Missing);
    assert_eq!(passkeys::remove(&mut conn, ids[1], &me).await.unwrap(), Removed::Yes(2), "the phone, and one from before this was recorded");
    assert!(sessions::from_token(&mut conn, key, &tokens[2]).await.unwrap().is_none());
    assert!(sessions::from_token(&mut conn, key, &tokens[1]).await.unwrap().is_some(), "the laptop's other browser stays");
    assert_eq!(passkeys::remove(&mut conn, ids[0], &me).await.unwrap(), Removed::Last);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_backup_puts_everything_back_exactly(db: PgPool) {
    use lumaurel::backup::{self, BackupError};
    let a = app(db);
    a.load_fake_bank().await;
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::demo::sample_extras(&a.state.db, a.state.cfg.today()).await.unwrap();
    sqlx::query("UPDATE transactions SET note = E'two\\nlines \"é\"', category_locked = true WHERE id = (SELECT id FROM transactions ORDER BY id LIMIT 1)").execute(&mut *conn).await.unwrap();
    sqlx::query("INSERT INTO passkeys (credential_id, passkey, device_label) VALUES ('secret-key', '{}', 'x')").execute(&mut *conn).await.unwrap();
    const ALL: &str = "SELECT md5(string_agg(x, '|' ORDER BY x)) FROM (SELECT t::text x FROM transactions t UNION ALL SELECT a::text FROM accounts a UNION ALL SELECT h::text FROM holding_snapshots h
        UNION ALL SELECT r::text FROM category_rules r UNION ALL SELECT r::text FROM trips r UNION ALL SELECT b::text FROM balance_snapshots b UNION ALL SELECT c::text FROM categories c) z";
    let before: String = a.scalar(ALL).await;
    let file = backup::make(&mut conn, chrono::Utc::now()).await.unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&file[..]), &mut text).unwrap();
    assert!(!text.contains("secret-key") && !text.contains("secret_encrypted"), "no sign-in or bank keys");

    // A file that isn't whole changes nothing.
    for bad in [&b"hello"[..], &file[..file.len() / 2]] {
        assert!(matches!(backup::restore(&mut conn, bad).await, Err(BackupError::Refused(_))));
    }
    sqlx::query("DELETE FROM trips").execute(&mut *conn).await.unwrap();
    sqlx::query("UPDATE transactions SET note = 'gone', amount_cents = 1").execute(&mut *conn).await.unwrap();
    let r = backup::restore(&mut conn, &file).await.unwrap();
    assert_eq!(a.scalar::<String>(ALL).await, before);
    assert!(r.transactions > 100 && r.accounts > 5);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM passkeys").await, 1);
    // New rows get numbers of their own.
    sqlx::query("INSERT INTO trips (name, start_date, end_date) VALUES ('New', '2026-01-01', '2026-01-02')").execute(&mut *conn).await.unwrap();
    // In a copy without the bank link, the accounts are kept, disconnected.
    sqlx::query("DELETE FROM connections").execute(&mut *conn).await.unwrap();
    backup::restore(&mut conn, &file).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE connection_id IS NOT NULL").await, 0);
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts WHERE duplicate_of IS NULL").await, r.accounts);
}

#[sqlx::test(migrations = "./migrations")]
async fn odd_bank_files_are_read_right_or_say_so(db: PgPool) {
    let a = app(db);
    let make = |kind: &'static str| sqlx::query_scalar::<_, Uuid>("INSERT INTO accounts (source_account_id, institution, source_name, account_type, is_manual) VALUES ($1, 'Bank', $1, $1, true) RETURNING id").bind(kind);
    let (checking, broker) = (make("checking").fetch_one(&a.state.db).await.unwrap(), make("brokerage").fetch_one(&a.state.db).await.unwrap());
    let run = async |account: Uuid, kind: &str, csv: &str| {
        let req = ImportRequest { account_id: account, kind: kind.into(), csv: csv.into(), mapping: None, as_of_date: None, balance: None, balance_from_holdings: true, dry_run: true, save_mapping: false, file_name: None };
        importer::run(&a.state.db, &a.state.cfg, req).await.unwrap()
    };
    // Balances on one day, newest first; a refund among the debits; a total at the bottom; the file's own line numbers.
    let r = run(checking, "transactions", "My bank\n\nDate,Description,Debit,Credit,Balance\n12/10/2026,Shop,20.00,,980.00\n12/10/2026,Refund,-5.00,,1000.00\n12/10/2026,Shop two,5.00,,995.00\n12/10/2026,Total,25.00,,\n").await;
    assert_eq!(r.preview.iter().map(|p| p.amount_cents).collect::<Vec<_>>(), [-2_000, 500, -500]);
    assert_eq!(r.balance.unwrap().cents, 98_000);
    assert_eq!((r.errors.len(), r.errors[0].row), (1, 7));
    // No header.
    let r = run(checking, "transactions", "\"12/01/2026\",\"-25.10\",\"*\",\"\",\"CORNER SHOP\"\n\"12/02/2026\",\"100.00\",\"*\",\"\",\"PAY\"\n").await;
    assert_eq!((r.added, r.preview[0].amount_cents), (2, -2_510));
    // Our own holdings export: several days, two accounts.
    let r = run(broker, "holdings", "Date,Account,Symbol,Name,Shares,Value\n2026-12-18,One,VTI,Total Market,10,2500.00\n2026-12-20,One,VTI,Total Market,10,2600.00\n2026-12-20,Two,VOO,S&P 500,1,600.00\n").await;
    assert_eq!((r.holdings, r.balance.unwrap().cents), (2, 320_000), "the newest day only");
    assert!(r.warnings.iter().any(|w| w.contains("2 accounts")) && r.warnings.iter().any(|w| w.contains("2 days")), "{:?}", r.warnings);
}

// ---- First setup, and the demo lock after signing in again ----------------------------

#[sqlx::test(migrations = "./migrations")]
async fn a_new_copy_offers_sample_data_or_your_own(db: PgPool) {
    let mut a = app(db);
    assert_eq!(a.get("/welcome").await.location(), "/login");
    a.sign_in().await;
    let r = a.get("/welcome").await;
    assert!(r.body.contains("Explore with sample data") && r.body.contains("/settings/connections?add=1"), "{}", r.body);
    let r = a.post_form("/api/v1/demo/explore", &[]).await;
    assert_eq!((r.location(), r.set_cookie("lumaurel_demo").as_deref()), ("/app/", Some("lumaurel_demo=1")));
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM accounts").await, 0, "sample data never goes in your own database");
    // Once there's an account, the question is over.
    a.load_fake_bank().await;
    assert_eq!(a.get("/welcome").await.location(), "/");
}

#[sqlx::test(migrations = "./migrations")]
async fn signing_in_again_or_from_elsewhere_doesnt_open_a_locked_demo(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let owner = a.cookie.clone().unwrap();
    a.post_json("/api/v1/demo/lock", json!({ "required": true }), None).await;
    // A new session on a device whose screen was left in demo mode.
    a.sign_in().await;
    let fresh = a.cookie.clone().unwrap();
    a.cookie = Some(format!("{fresh}; lumaurel_demo=1"));
    assert!(a.get("/settings/connections").await.body.contains("This is locked"));
    // Without the cookie it's still locked in: the first request settled it.
    a.cookie = Some(fresh.clone());
    assert!(a.get_api("/api/v1/demo/lock").await["locked"].as_bool().unwrap());
    // New recovery codes left open don't show either.
    {
        let codes = lumaurel::web::auth::codes_cookie(&a.state, &["AAAA-BBBB".into()], false);
        a.cookie = Some(format!("{fresh}; {}", codes.split(';').next().unwrap()));
        let r = a.get("/setup/done").await;
        assert!(r.location() == "/" && !r.body.contains("AAAA-BBBB"));
        a.cookie = Some(format!("{owner}; {}", codes.split(';').next().unwrap()));
        assert!(a.get("/setup/done").await.body.contains("AAAA-BBBB"), "the owner still sees them");
    }
    // Let out by a passkey: a request sent just before, with the old cookie, doesn't lock it again.
    sqlx::query("UPDATE owner_sessions SET demo_locked = false, demo_left_at = now()").execute(&a.state.db).await.unwrap();
    a.cookie = Some(format!("{fresh}; lumaurel_demo=1"));
    assert!(!a.get_api("/api/v1/demo/lock").await["locked"].as_bool().unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_signed_out_device_cant_return_with_a_link_it_made(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    for uri in ["/settings/security/sessions/revoke_others", "/settings/security/sessions/none/revoke"] {
        let r = a.post_form("/settings/security/enroll_link", &[]).await;
        let token = r.body.split("/enroll?token=").nth(1).unwrap().split(['"', '<', '&']).next().unwrap().to_string();
        a.post_form(uri, &[]).await;
        assert_eq!(a.post_form("/enroll", &[("token", token)]).await.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn recovery_left_halfway_goes_back_to_the_passkey_page(db: PgPool) {
    let mut a = app(db);
    let codes = owner::replace_recovery_codes(&mut a.state.db.acquire().await.unwrap(), &a.state.keys.recovery).await.unwrap();
    a.cookie = a.post_form("/recover", &[("code", codes[0].clone())]).await.set_cookie("lumaurel_session");
    assert_eq!(a.get("/login").await.location(), "/recover/passkey");
}

// ---- Fixes from going through the whole test plan ------------------------------------------

fn bank_txn(id: &str, date: chrono::NaiveDate, cents: i64, name: &str, pending: bool) -> lumaurel::providers::Txn {
    lumaurel::providers::Txn {
        source_txn_id: id.into(),
        posted_date: Some(date),
        transacted_date: None,
        amount_cents: cents,
        description: name.into(),
        payee: None,
        memo: None,
        pending,
        raw: None,
    }
}

/// What a sync does with one account's transactions, `minutes` from now.
async fn bank_sends(a: &App, account: Uuid, txns: &[lumaurel::providers::Txn], minutes: i64) {
    let today = a.state.cfg.today();
    let mut conn = a.state.db.acquire().await.unwrap();
    let now = chrono::Utc::now() + chrono::Duration::minutes(minutes);
    lumaurel::sync::txn_ingest::ingest(&mut conn, account, "plaid", txns, today - chrono::Duration::days(20), today, true, today, now).await.unwrap();
    lumaurel::sync::dedupe::merge(&mut conn).await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
async fn a_change_undoes_itself_and_not_a_later_one(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, gifts) = (a.category_id("Dining").await, a.category_id("Groceries").await);
    let one = plain_txn(&a, card, 2, -1_000, "ZORBLAT", "expense").await;
    let two = plain_txn(&a, card, 1, -2_000, "QUUXMART", "expense").await;
    let first = a.post_api(&format!("/transactions/{one}/category"), &[("category_id", dining.to_string())]).await.json();
    a.post_api(&format!("/transactions/{two}/category"), &[("category_id", gifts.to_string())]).await;
    let id = first["undo_id"].as_str().expect("says which change it was").to_string();
    assert_eq!(a.post_api("/transactions/bulk_undo", &[("undo_id", id.clone())]).await.status, StatusCode::OK);
    assert_eq!((category_of(&a, one).await, category_of(&a, two).await), (None, Some(gifts)));
    assert_eq!(a.post_api("/transactions/bulk_undo", &[("undo_id", id)]).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_dropped_pending_charge_does_not_hand_its_note_to_another_purchase(db: PgPool) {
    let a = app(db);
    let today = a.state.cfg.today();
    let card = plain_account(&a, "Card", "credit_card").await;
    let other = bank_txn("posted", today - chrono::Duration::days(1), -900, "BAKERY", false);
    bank_sends(&a, card, &[bank_txn("waiting", today, -900, "PARKING HOLD", true), other.clone()], 0).await;
    sqlx::query("UPDATE transactions SET note = 'mine' WHERE source_txn_id = 'waiting'").execute(&a.state.db).await.unwrap();
    bank_sends(&a, card, std::slice::from_ref(&other), 60).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions").await, 1);
    assert_eq!(a.scalar::<Option<String>>("SELECT note FROM transactions").await, None);
    // One that arrives as the pending one goes is that charge.
    bank_sends(&a, card, &[other.clone(), bank_txn("waiting2", today, -900, "PARKING HOLD", true)], 120).await;
    sqlx::query("UPDATE transactions SET note = 'mine' WHERE source_txn_id = 'waiting2'").execute(&a.state.db).await.unwrap();
    bank_sends(&a, card, &[other, bank_txn("settled2", today, -900, "PARKING", false)], 180).await;
    assert_eq!(a.scalar::<String>("SELECT source_txn_id FROM transactions WHERE note = 'mine'").await, "settled2");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_split_survives_a_tip(db: PgPool) {
    let a = app(db);
    let today = a.state.cfg.today();
    let card = plain_account(&a, "Card", "credit_card").await;
    bank_sends(&a, card, &[bank_txn("p", today, -5_000, "TRATTORIA", true)], 0).await;
    let id: Uuid = a.scalar("SELECT id FROM transactions").await;
    sqlx::query("INSERT INTO transaction_splits (transaction_id, amount_cents, position, category_id) SELECT $1, v.cents, v.n, (SELECT min(id) FROM categories) FROM (VALUES (0, -3500), (1, -1500)) v(n, cents)")
        .bind(id)
        .execute(&a.state.db)
        .await
        .unwrap();
    bank_sends(&a, card, &[bank_txn("s", today, -6_000, "TRATTORIA", false)], 60).await;
    let parts: Vec<i64> = sqlx::query_scalar("SELECT s.amount_cents FROM transaction_splits s JOIN transactions t ON t.id = s.transaction_id WHERE t.source_txn_id = 's' ORDER BY s.position").fetch_all(&a.state.db).await.unwrap();
    assert_eq!(parts, [-4_500, -1_500], "the largest part takes the tip");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_hidden_copys_charge_can_change_its_amount(db: PgPool) {
    let a = app(db);
    let today = a.state.cfg.today();
    let kept = plain_account(&a, "Card", "credit_card").await;
    let dup = plain_account(&a, "Card copy", "credit_card").await;
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE id = $2").bind(kept).bind(dup).execute(&a.state.db).await.unwrap();
    bank_sends(&a, dup, &[bank_txn("x", today, -4_444, "ONLY THERE", false)], 0).await;
    sqlx::query("UPDATE transactions SET note = 'mine' WHERE account_id = $1").bind(kept).execute(&a.state.db).await.unwrap();
    bank_sends(&a, dup, &[bank_txn("x", today, -5_555, "ONLY THERE", false)], 60).await;
    let rows: Vec<(i64, Option<String>)> = sqlx::query_as("SELECT amount_cents, note FROM transactions WHERE account_id = $1").bind(kept).fetch_all(&a.state.db).await.unwrap();
    assert_eq!(rows, [(-5_555, Some("mine".to_string()))]);
    // Pending in both at two amounts, one having heard of the tip: once.
    bank_sends(&a, kept, &[bank_txn("k", today, -2_000, "TRATTORIA", true)], 120).await;
    bank_sends(&a, dup, &[bank_txn("x", today, -5_555, "ONLY THERE", false), bank_txn("d", today, -2_400, "TRATTORIA", true)], 120).await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1 AND pending").bind(kept).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn changing_an_accounts_type_sorts_its_history_again(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let acct = plain_account(&a, "Cash", "brokerage").await;
    let id = plain_txn(&a, acct, 2, -1_250, "ZORBLAT", "expense").await;
    sqlx::query("UPDATE transactions SET kind = 'investment' WHERE id = $1").bind(id).execute(&a.state.db).await.unwrap();
    let r = a.post_json("/api/v1/accounts/arrange", json!({ "accounts": [{ "id": acct, "name": "Cash", "account_type": "savings", "hidden": false }] }), None).await;
    let r = if r.status == StatusCode::NOT_FOUND { a.post_json("/accounts/arrange", json!({ "accounts": [{ "id": acct, "name": "Cash", "account_type": "savings", "hidden": false }] }), None).await } else { r };
    assert!(r.status.is_success() || r.status.is_redirection(), "{} {}", r.status, r.body);
    assert_eq!(a.scalar::<String>("SELECT account_type FROM accounts").await, "savings");
    assert_eq!(a.scalar::<String>("SELECT kind FROM transactions").await, "expense");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_refund_is_not_the_bill_and_a_typed_amount_stands_until_the_next_charge(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    plain_txn(&a, card, 25, -185_000, "OAK RENTALS", "expense").await;
    let today = a.state.cfg.today();
    let id: i64 = sqlx::query_scalar("INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, active) VALUES ('Rent', 'OAK RENTALS', -185000, 'monthly', $1, true) RETURNING id")
        .bind(today + chrono::Duration::days(3))
        .fetch_one(&a.state.db)
        .await
        .unwrap();
    let fields = |amount: &str| {
        [("name", "Rent".to_string()), ("amount", amount.into()), ("direction", "out".into()), ("cadence", "monthly".into()), ("next_date", (today + chrono::Duration::days(3)).to_string()), ("active", "1".into())]
    };
    let r = a.post_api(&format!("/api/v1/recurring/{id}"), &fields("1900")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    a.get_api("/api/v1/recurring").await;
    let refresh = async || {
        let mut conn = a.state.db.acquire().await.unwrap();
        lumaurel::recurring::refresh_actuals(&mut conn, a.state.cfg.tz).await.unwrap();
    };
    refresh().await;
    assert_eq!(a.scalar::<i64>("SELECT amount_cents FROM recurring").await, -190_000, "what you typed stands");
    // Money back from the same place says nothing about when the rent is due, or how much it is.
    plain_txn(&a, card, 0, 5_000, "OAK RENTALS", "refund").await;
    refresh().await;
    let next = a.get_api("/api/v1/recurring").await["items"][0]["next_date"].as_str().unwrap().to_string();
    assert_eq!(next, (today + chrono::Duration::days(3)).to_string());
    plain_txn(&a, card, 0, -191_000, "OAK RENTALS", "expense").await;
    refresh().await;
    assert_eq!(a.scalar::<i64>("SELECT amount_cents FROM recurring").await, -191_000, "until a newer charge posts");
    // Typed at 9 PM in New York, already the next day in UTC: a charge posted that evening is still newer.
    sqlx::query("UPDATE recurring SET amount_cents = -190000, amount_set_at = '2026-03-02T02:00:00Z'").execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE transactions SET posted_date = '2026-03-01' WHERE amount_cents = -191000").execute(&a.state.db).await.unwrap();
    sqlx::query("DELETE FROM transactions WHERE amount_cents <> -191000").execute(&a.state.db).await.unwrap();
    refresh().await;
    assert_eq!(a.scalar::<i64>("SELECT amount_cents FROM recurring").await, -191_000, "days are yours, not UTC's");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_hsa_bill_paid_the_day_money_went_in_counts_both(db: PgPool) {
    let a = app(db);
    let hsa = plain_account(&a, "HSA", "hsa").await;
    plain_txn(&a, hsa, 3, 10_000, "EMPLOYER CONTRIBUTION", "income").await;
    plain_txn(&a, hsa, 3, -10_000, "CORNER PHARMACY", "expense").await;
    let mut conn = a.state.db.acquire().await.unwrap();
    let mut cents: Vec<i64> = lumaurel::investments::report::moves(&mut conn, &[hsa]).await.unwrap()[&hsa].iter().map(|m| m.cents).collect();
    cents.sort();
    assert_eq!(cents, [-10_000, 10_000]);
}

#[sqlx::test(migrations = "./migrations")]
async fn files_say_what_is_wrong_and_leave_other_accounts_alone(db: PgPool) {
    let a = app(db);
    let broker = manual_account(&a, "brokerage", "Broker").await;
    let ira = manual_account(&a, "retirement", "IRA").await;
    let run = async |r: ImportRequest| importer::run(&a.state.db, &a.state.cfg, r).await;
    run(import_req(broker, "holdings", "Symbol,Description,Shares,Price,Market Value\nJEPQ,Big Premium Income ETF,10,50,500\n")).await.unwrap();
    let one_total = "Account Number,Symbol,Description,Shares,Price,Market Value\nZ1,JEPQ,BIG PREMIUM,10,50,500\nTotal,,,,,500\n";
    let r = run(import_req(ira, "holdings", one_total)).await.unwrap();
    assert!(!r.warnings.iter().any(|w| w.contains("accounts")), "a total isn't an account: {:?}", r.warnings);
    assert_eq!(a.scalar::<String>("SELECT security_type FROM securities WHERE symbol = 'JEPQ'").await, "etf");

    // Positions from an earlier day are kept on that day.
    run(import_req(ira, "holdings", "Date,Symbol,Description,Shares,Price,Market Value\n2026-10-20,VTI,Total Market,1,250,250\n")).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM holding_snapshots WHERE as_of_date = '2026-10-20'").await, 1);
    let r = run(import_req(broker, "transactions", "Date,Description,Amount (EUR)\n2026-10-20,Cafe,-4.00\n")).await.unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("another currency")), "{:?}", r.warnings);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_file_for_a_combined_account_shows_at_once(db: PgPool) {
    let a = app(db);
    let kept = plain_account(&a, "Checking", "checking").await;
    let file = manual_account(&a, "checking", "Checking file").await;
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE id = $2").bind(kept).bind(file).execute(&a.state.db).await.unwrap();
    importer::run(&a.state.db, &a.state.cfg, import_req(file, "transactions", "Date,Description,Amount\n2026-10-20,Cafe,-4.00\n")).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM transactions WHERE account_id = $1").bind(kept).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(n, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_investment_account_you_add_is_not_growth(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today();
    let cash = plain_account(&a, "Checking", "checking").await;
    plain_txn(&a, cash, 60, 1_000, "ZORBLAT", "income").await;
    let ira = plain_account(&a, "IRA", "retirement").await;
    for (acct, cents) in [(cash, 100_000i64), (ira, 5_000_000)] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, $3, 'manual') ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents")
            .bind(acct).bind(today).bind(cents).execute(&a.state.db).await.unwrap();
    }
    let series = async || a.get_api("/api/v1/overview").await["net_worth"].as_array().unwrap().iter().map(|p| p[1].as_i64().unwrap()).collect::<Vec<_>>();
    let line = series().await;
    assert!(line.len() > 1 && line.iter().all(|c| *c >= 5_000_000), "{line:?}");
    // Money moved there from an account that shows it leaving: it wasn't there before.
    plain_txn(&a, cash, 0, -5_000_000, "TO IRA", "transfer").await;
    let line = series().await;
    assert!(line.iter().max().unwrap() - line.iter().min().unwrap() <= 1_000, "{line:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_rollover_from_somewhere_else_was_already_yours(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today();
    let cash = plain_account(&a, "Checking", "checking").await;
    plain_txn(&a, cash, 60, 1_000, "ZORBLAT", "income").await;
    let ira = plain_account(&a, "IRA", "retirement").await;
    for (acct, cents) in [(cash, 100_000i64), (ira, 5_000_000)] {
        sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, $3, 'manual') ON CONFLICT (account_id, as_of_date) DO UPDATE SET balance_cents = excluded.balance_cents")
            .bind(acct).bind(today).bind(cents).execute(&a.state.db).await.unwrap();
    }
    let lowest = async || a.get_api("/api/v1/overview").await["net_worth"].as_array().unwrap().iter().map(|p| p[1].as_i64().unwrap()).min().unwrap();
    let moved = plain_txn(&a, ira, 3, 4_500_000, "Completed incoming transfer of $45000 from Old Broker DTCC 0000 - TRANSFER", "investment").await;
    assert!(lowest().await >= 5_000_000, "it was there all along: {}", lowest().await);
    // A plain deposit is new money.
    let say = async |text: &str| {
        sqlx::query("UPDATE transactions SET description_raw = $2 WHERE id = $1").bind(moved).bind(text).execute(&a.state.db).await.unwrap();
    };
    say("ACH deposit into IRA - TRANSFER").await;
    assert!(lowest().await < 1_000_000);
    // So is nothing that another account here shows leaving, or that a closed one held.
    say("ROLLOVER FROM 401K").await;
    let old = plain_account(&a, "Old 401k", "retirement").await;
    let out = plain_txn(&a, old, 4, -4_500_000, "ROLLOVER OUT", "transfer").await;
    assert!(lowest().await < 1_000_000);
    sqlx::query("DELETE FROM transactions WHERE id = $1").bind(out).execute(&a.state.db).await.unwrap();
    assert!(lowest().await >= 5_000_000);
    sqlx::query("DELETE FROM balance_snapshots WHERE account_id = $1").bind(old).execute(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO balance_snapshots (account_id, as_of_date, balance_cents, source) VALUES ($1, $2, 4400000, 'manual')").bind(old).bind(today - chrono::Duration::days(20)).execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE accounts SET closed_on = $2 WHERE id = $1").bind(old).bind(today - chrono::Duration::days(3)).execute(&a.state.db).await.unwrap();
    let line: Vec<i64> = a.get_api("/api/v1/overview").await["net_worth"].as_array().unwrap().iter().map(|p| p[1].as_i64().unwrap()).collect();
    assert!(line.iter().max().unwrap() < &6_000_000, "not on the chart twice: {line:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn parting_two_copies_takes_the_type_and_interest_back(db: PgPool) {
    let a = app(db);
    let main = plain_account(&a, "Everyday", "hysa").await;
    let copy = plain_account(&a, "Everyday copy", "checking").await;
    sqlx::query("UPDATE accounts SET type_locked = true, interest_rate_bps = 250 WHERE id = $1").bind(main).execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE accounts SET type_locked = false, duplicate_of = $2, hidden = true WHERE id = $1").bind(copy).bind(main).execute(&a.state.db).await.unwrap();
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::recurring::track_interest(&mut conn, main, "Everyday", None, a.state.cfg.today()).await.unwrap();
    lumaurel::sync::dedupe::swap(&mut conn, copy).await.unwrap();
    let on = a.scalar::<Uuid>("SELECT interest_account_id FROM recurring").await;
    assert_eq!((a.scalar::<String>("SELECT account_type FROM accounts WHERE source_name = 'Everyday copy'").await.as_str(), on), ("hysa", copy));
    lumaurel::sync::dedupe::separate(&mut conn, main).await.unwrap();
    assert_eq!(a.scalar::<String>("SELECT account_type FROM accounts WHERE source_name = 'Everyday copy'").await, "checking");
    assert!(!a.scalar::<bool>("SELECT type_locked FROM accounts WHERE source_name = 'Everyday copy'").await);
    assert_eq!(a.scalar::<Uuid>("SELECT interest_account_id FROM recurring").await, main);
}

#[sqlx::test(migrations = "./migrations")]
async fn turning_a_rule_off_or_deleting_it_can_be_undone(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, gifts) = (a.category_id("Dining").await, a.category_id("Gifts").await);
    let mut ids = vec![];
    for day in 1..=3 {
        ids.push(plain_txn(&a, card, day, -1_000, "ZORBLAT", "expense").await);
    }
    a.post_api(&format!("/transactions/{}/category", ids[0]), &[("category_id", dining.to_string()), ("always", "1".into())]).await;
    let rule: i64 = sqlx::query_scalar("SELECT id FROM category_rules WHERE pattern = 'ZORBLAT'").fetch_one(&a.state.db).await.unwrap();
    assert_eq!(category_of(&a, ids[1]).await, Some(dining));

    // Asking first changes nothing.
    let r = a.post_api(&format!("/settings/rules/{rule}/delete"), &[("preview", "1".into())]).await;
    assert_eq!(r.json()["message"], "2 transactions are now uncategorized");
    assert_eq!(category_of(&a, ids[1]).await, Some(dining));

    for path in [format!("/settings/rules/{rule}/delete"), format!("/api/v1/rules/{rule}/toggle")] {
        let r = a.post_api(&path, &[]).await.json();
        assert!(r["message"].as_str().unwrap().ends_with("2 transactions are now uncategorized"), "{r}");
        assert_eq!((category_of(&a, ids[0]).await, category_of(&a, ids[1]).await), (Some(dining), None), "the one you picked yourself stays");
        let back = a.post_api("/transactions/bulk_undo", &[("undo_id", r["undo_id"].as_str().unwrap().into())]).await;
        assert_eq!(back.json()["message"], "Put the rule and 2 transactions back", "{}", back.body);
        assert_eq!(category_of(&a, ids[1]).await, Some(dining));
        let on: bool = sqlx::query_scalar("SELECT enabled FROM category_rules WHERE id = $1").bind(rule).fetch_one(&a.state.db).await.unwrap();
        assert!(on);
    }

    // The rule's other categories come back with it, but not one deleted since.
    let travel = a.category_id("Travel").await;
    sqlx::query("UPDATE category_rules SET also_category_ids = $2 WHERE id = $1").bind(rule).bind(vec![travel, gifts]).execute(&a.state.db).await.unwrap();
    let r = a.post_api(&format!("/settings/rules/{rule}/delete"), &[]).await.json();
    sqlx::query("DELETE FROM categories WHERE id = $1").bind(travel).execute(&a.state.db).await.unwrap();
    a.post_api("/transactions/bulk_undo", &[("undo_id", r["undo_id"].as_str().unwrap().into())]).await;
    let also: Vec<i64> = sqlx::query_scalar("SELECT also_category_ids FROM category_rules WHERE id = $1").bind(rule).fetch_one(&a.state.db).await.unwrap();
    assert_eq!(also, [gifts]);

    // One filed somewhere else by hand says where its merchant's rule goes.
    a.post_api(&format!("/transactions/{}/category", ids[2]), &[("category_id", gifts.to_string())]).await;
    let rows = a.get_api("/api/v1/transactions").await;
    let row = rows["rows"].as_array().unwrap().iter().find(|r| r["id"] == ids[2].to_string()).unwrap().clone();
    assert_eq!((&row["merchant_rule"], &row["merchant_rule_category"]), (&json!(null), &json!(dining)));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_split_gives_back_the_other_categories_and_undoes(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let (dining, gifts, travel) = (a.category_id("Dining").await, a.category_id("Gifts").await, a.category_id("Travel").await);
    let id = plain_txn(&a, card, 1, -3_000, "ZORBLAT", "expense").await;
    let row = async || a.get_api("/api/v1/transactions").await["rows"][0].clone();
    a.post_api(&format!("/transactions/{id}/category"), &[("category_id", dining.to_string())]).await;
    let r = a.post_api(&format!("/transactions/{id}/also"), &[("ids", gifts.to_string())]).await.json();
    assert_eq!(r["message"], "Added Gifts");
    assert!(r["undo_id"].is_string());

    let lines = |x: i64, y: i64| [("lines[0][category_id]", x.to_string()), ("lines[0][amount]", "10".into()), ("lines[1][category_id]", y.to_string()), ("lines[1][amount]", "20".into())];
    let r = a.post_api(&format!("/transactions/{id}/splits"), &lines(dining, dining)).await;
    assert_eq!((r.status, r.json()["error"].as_str().unwrap()), (StatusCode::UNPROCESSABLE_ENTITY, "Pick a different category for each line"));
    let r = a.post_api(&format!("/transactions/{id}/splits"), &lines(dining, travel)).await.json();
    assert_eq!((&row().await["split_count"], &row().await["also_category_ids"]), (&json!(2), &json!([])));
    let listed = a.get_api(&format!("/api/v1/transactions?category={gifts}")).await;
    assert_eq!(listed["count"], 0, "while it's split, only its lines count");
    a.post_api("/transactions/bulk_undo", &[("undo_id", r["undo_id"].as_str().unwrap().into())]).await;
    assert_eq!((&row().await["split_count"], &row().await["also_category_ids"]), (&json!(0), &json!([gifts])));

    a.post_api(&format!("/transactions/{id}/splits"), &lines(dining, travel)).await;
    let r = a.post_api(&format!("/transactions/{id}/splits/remove"), &[]).await.json();
    assert_eq!((&row().await["category_id"], &row().await["also_category_ids"]), (&json!(dining), &json!([gifts])));
    a.post_api("/transactions/bulk_undo", &[("undo_id", r["undo_id"].as_str().unwrap().into())]).await;
    assert_eq!(row().await["split_count"], 2);
    // Moving it with others says the split went.
    let r = a.post_api("/transactions/bulk_category", &[("ids", id.to_string()), ("category_id", travel.to_string())]).await.json();
    assert_eq!(r["message"], "Moved 1 transaction to Travel. 1 split removed");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_category_can_be_taken_off_and_stays_off(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let dining = a.category_id("Dining").await;
    let one = plain_txn(&a, card, 1, -1_000, "ZORBLAT", "expense").await;
    plain_txn(&a, card, 2, -1_000, "ZORBLAT", "expense").await;
    a.post_api(&format!("/transactions/{one}/category"), &[("category_id", dining.to_string()), ("always", "1".into())]).await;
    let r = a.post_api(&format!("/transactions/{one}/category"), &[("category_id", "none".into())]).await.json();
    assert_eq!(r["message"], "Category removed");
    a.post_api("/settings/rules/rerun", &[]).await;
    assert_eq!(category_of(&a, one).await, None, "the merchant's rule doesn't put it back");
    assert_eq!(a.get_api("/api/v1/review").await["groups"][0]["count"], 1);
    a.post_api("/transactions/bulk_undo", &[("undo_id", r["undo_id"].as_str().unwrap().into())]).await;
    assert_eq!(category_of(&a, one).await, Some(dining));
}

#[sqlx::test(migrations = "./migrations")]
async fn the_review_lists_follow_the_filters(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let ignored = plain_txn(&a, card, 1, -1_000, "ZORBLAT", "expense").await;
    plain_txn(&a, card, 1, -90_000, "QUUXMART", "expense").await;
    a.post_api("/api/v1/review/ignore", &[("ids", ignored.to_string())]).await;
    let names = async |q: &str| a.get_api(&format!("/api/v1/review?{q}")).await["groups"].as_array().unwrap().iter().map(|g| g["payee"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names("ignored=1&amounts=0-24.99").await, ["ZORBLAT"], "the ones you ignored, not the rest");
    assert!(names("ignored=1&amounts=500-").await.is_empty());
    assert_eq!(names("amounts=500-").await, ["QUUXMART"]);
    assert!(names("q=zorblat").await.is_empty());
}

#[sqlx::test(migrations = "./migrations")]
async fn deleting_a_category_says_where_its_transactions_went(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let card = plain_account(&a, "Card", "credit_card").await;
    let r = a.post_api("/settings/categories", &[("name", "Pets".into()), ("kind", "expense".into()), ("color", "#338ced".into()), ("icon", "👩‍🍳".into())]).await.json();
    let pets = r["id"].as_i64().expect("its id, for the menu that made it");
    for day in 1..=2 {
        let t = plain_txn(&a, card, day, -1_000, "ZORBLAT", "expense").await;
        a.post_api(&format!("/transactions/{t}/category"), &[("category_id", pets.to_string())]).await;
    }
    a.post_api(&format!("/settings/categories/{pets}/archive"), &[("archived", "1".into())]).await;
    let r = a.post_api(&format!("/settings/categories/{pets}/delete"), &[]).await;
    assert_eq!(r.json()["message"], "Deleted Pets. 2 transactions are now uncategorized");
    // A word isn't an icon.
    let r = a.post_api("/settings/categories", &[("name", "Shop".into()), ("kind", "expense".into()), ("color", "#338ced".into()), ("icon", "Petstore".into())]).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn saving_the_order_twice_at_once_takes_turns(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM categories WHERE kind = 'expense' ORDER BY id").fetch_all(&a.state.db).await.unwrap();
    let back: Vec<i64> = ids.iter().rev().copied().collect();
    let send = |ids: &[i64]| a.post_json("/settings/categories/arrange", json!({ "ids": ids }), None);
    for _ in 0..5 {
        let (x, y, z) = tokio::join!(send(&ids), send(&back), send(&ids));
        assert!([x.status, y.status, z.status].iter().all(|s| *s == StatusCode::OK));
    }
}

// ---- What the testers found ---------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn amounts_dates_and_names_that_would_be_misread_are_refused(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today().to_string();
    let add = async |name: &str, amount: &str, date: &str| {
        a.post_api("/api/v1/transactions", &[("account_id", "cash".into()), ("name", name.to_string()), ("amount", amount.to_string()), ("direction", "out".into()), ("date", date.to_string())]).await
    };
    assert_eq!(add("Market", "12,50", &today).await.status, StatusCode::UNPROCESSABLE_ENTITY, "not $1,250");
    let r = add("Market", "12.50", "0026-12-20").await;
    assert!(r.body.contains("year in full"), "{}", r.body);
    assert_eq!(add("\u{200b}", "12.50", &today).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(add("Market", "1,250.50", &today).await.status, StatusCode::OK);
    assert_eq!(a.scalar::<i64>("SELECT sum(amount_cents)::bigint FROM transactions").await, -125_050);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_paycheck_you_split_stays_income_when_sorted_again(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let acct = plain_account(&a, "Checking", "checking").await;
    let pay = plain_txn(&a, acct, 3, 200_000, "ZORBLAT DEPOSIT", "income").await;
    let (salary, food) = (a.scalar::<i64>("SELECT id FROM categories WHERE kind = 'income' ORDER BY id LIMIT 1").await, a.category_id("Groceries").await);
    let lines = [
        ("lines[0][category_id]", salary.to_string()),
        ("lines[0][amount]", "1900".into()),
        ("lines[1][category_id]", food.to_string()),
        ("lines[1][amount]", "100".into()),
    ];
    assert_eq!(a.post_api(&format!("/transactions/{pay}/splits"), &lines).await.status, StatusCode::OK);
    let mut conn = a.state.db.acquire().await.unwrap();
    lumaurel::categorize::classifier::classify_range(&mut conn, None, None).await.unwrap();
    assert_eq!(a.scalar::<String>("SELECT kind FROM transactions").await, "income");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_loan_you_close_keeps_its_payments(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let (open, paid) = (manual_account(&a, "loan", "Car loan").await, manual_account(&a, "loan", "Old loan").await);
    balance_on(&a, open, 20, -900_000).await;
    balance_on(&a, paid, 20, -100_000).await;
    plain_txn(&a, paid, 10, 100_000, "PAYMENT", "transfer").await;
    let day = (a.state.cfg.today() - chrono::Duration::days(5)).to_string();
    a.post_api(&format!("/accounts/{paid}/close"), &[("closed_on", day)]).await;
    let d = a.get_api("/api/v1/loans").await;
    assert_eq!((d["loans"].as_array().unwrap().len(), d["paid_12_cents"].as_i64(), d["owed_cents"].as_i64()), (1, Some(100_000), Some(900_000)));
    let owed = d["owed_series"].as_array().unwrap();
    assert_eq!((owed.first().unwrap()[1].as_i64(), owed.last().unwrap()[1].as_i64()), (Some(1_000_000), Some(900_000)), "{owed:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn an_emptied_investment_account_holds_nothing(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let acct = manual_account(&a, "brokerage", "Broker").await;
    let sec: i64 = sqlx::query_scalar("INSERT INTO securities (source_key, symbol, name, security_type) VALUES ('ZZT', 'ZZT', 'Zed Fund', 'etf') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO holding_snapshots (account_id, security_id, as_of_date, quantity, price_cents, market_value_cents, cost_basis_cents, source) VALUES ($1, $2, $3, 10, 1000, 10000, 8000, 'manual')")
        .bind(acct).bind(sec).bind(a.state.cfg.today() - chrono::Duration::days(10)).execute(&a.state.db).await.unwrap();
    balance_on(&a, acct, 10, 10_000).await;
    let held = async || a.get_api("/api/v1/investments").await["holdings"].as_array().map_or(0, Vec::len);
    assert_eq!(held().await, 1);
    balance_on(&a, acct, 2, 0).await;
    assert_eq!(held().await, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn bills_past_the_eighth_are_still_set_aside(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today();
    for i in 0..12 {
        sqlx::query("INSERT INTO recurring (name, payee_normalized, amount_cents, cadence, next_date, active) VALUES ($1, '', -1000, 'monthly', $2, true)")
            .bind(format!("Bill {i}")).bind(today + chrono::Duration::days(1)).execute(&a.state.db).await.unwrap();
    }
    let mut conn = a.state.db.acquire().await.unwrap();
    assert_eq!(lumaurel::recurring::upcoming(&mut conn, today, a.state.cfg.tz).await.unwrap().len(), 12);
    assert_eq!(a.get_api("/api/v1/overview").await["upcoming"].as_array().unwrap().len(), 8, "the card stays short");
}

#[sqlx::test(migrations = "./migrations")]
async fn trips_cost_what_you_spent_and_a_dismissed_suggestion_comes_back(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let acct = plain_account(&a, "Checking", "checking").await;
    let out = plain_txn(&a, acct, 3, -30_000, "ZORBLAT INN", "expense").await;
    let paid = plain_txn(&a, acct, 2, 200_000, "ZORBLAT PAY", "income").await;
    let trip: i64 = sqlx::query_scalar("INSERT INTO trips (name) VALUES ('Coast') RETURNING id").fetch_one(&a.state.db).await.unwrap();
    sqlx::query("UPDATE transactions SET trip_id = $1 WHERE id = ANY($2)").bind(trip).bind(vec![out, paid]).execute(&a.state.db).await.unwrap();
    assert_eq!(a.get_api("/api/v1/trips").await["trips"][0]["total_cents"], 30_000);

    a.post_api("/api/v1/recurring/dismiss", &[("payee", "ZORBLAT".into()), ("name", "Zorblat".into())]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM recurring WHERE hidden").await, 1);
    a.post_api("/api/v1/recurring/dismiss/undo", &[("payee", "ZORBLAT".into())]).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM recurring").await, 0);

    // A hidden account's own page still lists what's in it; the lists and exports leave it out.
    sqlx::query("UPDATE accounts SET hidden = true WHERE id = $1").bind(acct).execute(&a.state.db).await.unwrap();
    assert_eq!(a.get_api(&format!("/api/v1/transactions?account={acct}")).await["rows"].as_array().unwrap().len(), 2);
    assert_eq!(a.get_api("/api/v1/transactions").await["rows"].as_array().unwrap().len(), 0);
    assert!(!a.get("/settings/export/transactions").await.body.contains("ZORBLAT"));
}

#[sqlx::test(migrations = "./migrations")]
async fn net_worth_follows_a_synced_accounts_recorded_balances(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let acct = plain_account(&a, "Savings", "savings").await;
    plain_txn(&a, acct, 30, 1_000, "ZORBLAT", "income").await;
    // The bank's balance rose by more than its transactions say (some never came).
    balance_on(&a, acct, 20, 500_000).await;
    balance_on(&a, acct, 0, 800_000).await;
    let o = a.get_api("/api/v1/overview").await;
    let day = (a.state.cfg.today() - chrono::Duration::days(20)).to_string();
    assert_eq!(o["net_worth"].as_array().unwrap().iter().find(|p| p[0] == day).unwrap()[1], 500_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn cards_know_their_rates_or_take_yours(db: PgPool) {
    let a = signed_in_with_bank(db).await;
    let find = async |name: &str| {
        let v = a.get_api("/api/v1/cards").await;
        v["cards"].as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().contains(name)).cloned().unwrap()
    };
    let (discover, us_bank) = (find("Discover").await, find("U.S. Bank").await);
    assert_eq!(discover["preset"], "us-discover-it-cash-back");
    assert_eq!(us_bank["rates"], Value::Null, "one it doesn't know has none until you say");

    let path = format!("/api/v1/cards/{}", us_bank["id"].as_str().unwrap());
    let save = async |rewards: Value| a.post_json(&path, json!({ "rewards": rewards }), None).await.status;
    let dining = a.category_id("Dining").await;
    let paycheck: i64 = a.scalar("SELECT id FROM categories WHERE kind = 'income' LIMIT 1").await;
    let own = |rate: f64, cats: Value| json!({ "preset": null, "point_cents": 1.0, "base": 1.5, "rates": [{ "rate": rate, "category_ids": cats, "from": null, "until": null }] });
    assert_eq!(save(own(4.0, json!([dining, dining]))).await, StatusCode::OK);
    let c = find("U.S. Bank").await;
    assert_eq!((&c["base"], &c["rates"][0]["rate"], &c["rates"][0]["category_ids"]), (&json!(1.5), &json!(4.0), &json!([dining])));
    for bad in [own(400.0, json!([dining])), own(4.0, json!([])), own(4.0, json!([paycheck])), json!({ "preset": "nope" }), json!({ "preset": null, "point_cents": 0.0 })] {
        assert_eq!(save(bad).await, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(find("U.S. Bank").await, c, "nothing wrong was kept");

    assert_eq!(save(json!({ "preset": "us-capital-one-savor" })).await, StatusCode::OK);
    assert_eq!(find("U.S. Bank").await["preset"], "us-capital-one-savor");
    assert_eq!(save(Value::Null).await, StatusCode::OK);
    assert_eq!(find("U.S. Bank").await["rates"], Value::Null);

    // Set on the copy that becomes the hidden one, it still counts for the one shown.
    assert_eq!(save(json!({ "preset": "us-capital-one-savor" })).await, StatusCode::OK);
    sqlx::query("UPDATE accounts SET hidden = true, duplicate_of = $1::uuid WHERE id = $2::uuid").bind(discover["id"].as_str().unwrap()).bind(us_bank["id"].as_str().unwrap()).execute(&a.state.db).await.unwrap();
    assert_eq!(find("Discover").await["preset"], "us-capital-one-savor");

    let checking: Uuid = a.scalar("SELECT id FROM accounts WHERE account_type = 'checking' LIMIT 1").await;
    assert_eq!(a.post_json(&format!("/api/v1/cards/{checking}"), json!({ "rewards": null }), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// Answers the card rates with what it's given, and counts how often it's asked.
struct Rates(std::sync::Mutex<(u32, String)>);

#[async_trait::async_trait]
impl Http for Rates {
    async fn call(&self, _: &str, url: &str, _: Vec<(String, String)>, _: Option<String>, _: std::time::Duration) -> Result<lumaurel::providers::http::Response, lumaurel::providers::ProviderError> {
        assert!(url.ends_with("/src/cards.json") || url.ends_with("/src/limits.json"));
        let mut s = self.0.lock().unwrap();
        s.0 += 1;
        Ok(lumaurel::providers::http::Response { status: 200, body: s.1.clone() })
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn card_rates_update_themselves(db: PgPool) {
    use lumaurel::rewards::{catalog, Catalog};
    let newer = {
        let mut c: Catalog = serde_json::from_str(include_str!("../src/cards.json")).unwrap();
        (c.as_of, c.cards[0].base) = ("2090-01-01".parse().unwrap(), 9.0);
        serde_json::to_string(&c).unwrap()
    };
    let http = Rates(std::sync::Mutex::new((0, "not json".into())));
    let mut conn = db.acquire().await.unwrap();
    let now = chrono::Utc::now();
    let mut base = async |days: i64| catalog(&mut conn, &http, now + chrono::Duration::days(days)).await.unwrap().cards[0].base;
    let own = base(0).await;
    assert_ne!(own, 9.0, "a broken answer leaves the ones it came with");
    http.0.lock().unwrap().1 = newer;
    assert_eq!(base(0).await, own);
    assert_eq!(http.0.lock().unwrap().0, 1, "asked once a day");
    assert_eq!(base(2).await, 9.0);
    http.0.lock().unwrap().1 = "gone".into();
    assert_eq!(base(4).await, 9.0, "the last good one stays");
}

// ---- Yearly IRA and HSA contributions ------------------------------------------------

async fn named(a: &App, kind: &str, name: &str) -> Uuid {
    let id = plain_account(a, name, kind).await;
    sqlx::query("UPDATE accounts SET institution = 'Example' WHERE id = $1").bind(id).execute(&a.state.db).await.unwrap();
    id
}

async fn on(a: &App, account: Uuid, day: &str, cents: i64, text: &str, kind: &str) -> Uuid {
    let id = plain_txn(a, account, 0, cents, text, kind).await;
    sqlx::query("UPDATE transactions SET posted_date = $2 WHERE id = $1").bind(id).bind(day.parse::<chrono::NaiveDate>().unwrap()).execute(&a.state.db).await.unwrap();
    id
}

/// A year, as the page for that day would show it.
async fn put_in(a: &App, family: lumaurel::contributions::Family, year: i32, today: &str) -> Value {
    use lumaurel::contributions::{self, Limits, Prefs};
    let limits: Limits = serde_json::from_str(include_str!("../src/limits.json")).unwrap();
    let mut c = a.state.db.acquire().await.unwrap();
    let prefs = Prefs::load(&mut c).await.unwrap();
    serde_json::to_value(contributions::year(&mut c, family, year, today.parse().unwrap(), &limits, &prefs).await.unwrap()).unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn ira_contributions_leave_out_what_only_moved(db: PgPool) {
    use lumaurel::contributions::Family::Ira;
    let mut a = app(db);
    a.sign_in().await;
    let (roth, trad, plan, broker) = (named(&a, "retirement", "Roth IRA").await, named(&a, "retirement", "Traditional IRA").await, named(&a, "retirement", "ACME 401(k)").await, named(&a, "brokerage", "Individual").await);
    for id in [roth, trad] {
        on(&a, id, "2025-06-01", 100, "DIVIDEND", "investment").await;
    }
    on(&a, roth, "2026-03-02", 100_000, "ACH DEPOSIT", "investment").await;
    on(&a, roth, "2026-03-02", 1_000, "Interest on Contribution (IRA Match)", "investment").await;
    let moved = on(&a, trad, "2026-05-01", 900_000, "ROLLOVER FROM EXAMPLE CUSTODIAN", "investment").await;
    on(&a, trad, "2026-06-10", -20_000, "Transfer out", "transfer").await;
    on(&a, roth, "2026-06-12", 20_000, "Transfer in", "transfer").await;
    on(&a, plan, "2026-06-15", 50_000, "contribution", "investment").await;
    let maybe = on(&a, trad, "2026-07-01", 30_000, "Transfer in", "investment").await;
    let early = on(&a, trad, "2027-02-01", 40_000, "ACH DEPOSIT", "investment").await;

    let y = put_in(&a, Ira, 2026, "2027-02-10").await;
    assert_eq!((&y["total_cents"], &y["limit_cents"], &y["open"], &y["at_least"]), (&json!(100_000), &json!(750_000), &json!(true), &json!(true)), "{y}");
    assert_eq!(y["ask"].as_array().unwrap().iter().map(|d| d["cents"].as_i64().unwrap()).collect::<Vec<_>>(), [30_000]);
    assert_eq!(y["not_counted"].as_array().unwrap().iter().map(|d| d["why"].as_str().unwrap()).collect::<Vec<_>>(), ["Match", "Rollover or transfer", "From another account of yours"]);
    assert_eq!(y["lines"].as_array().unwrap().len(), 2, "not the 401(k)");

    // Your word: one counts, one is for the year before, one that counted doesn't.
    for (id, year) in [(maybe, json!(2026)), (early, json!(2026)), (moved, json!(2026))] {
        let r = a.post_json(&format!("/api/v1/transactions/{id}/contribution"), json!({ "year": year }), None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    a.post_json(&format!("/api/v1/transactions/{moved}/contribution"), json!({ "year": 0 }), None).await;
    let y = put_in(&a, Ira, 2026, "2027-02-10").await;
    assert_eq!((&y["total_cents"], &y["at_least"]), (&json!(170_000), &json!(false)), "{y}");
    assert_eq!(put_in(&a, Ira, 2027, "2027-02-10").await["total_cents"], 0);
    a.post_json(&format!("/api/v1/transactions/{early}/contribution"), json!({ "year": null }), None).await;
    assert_eq!(put_in(&a, Ira, 2027, "2027-02-10").await["total_cents"], 40_000);
    // Not a year it can be for, and not a deposit into an IRA.
    let r = a.post_json(&format!("/api/v1/transactions/{early}/contribution"), json!({ "year": 2024 }), None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    let sent = on(&a, broker, "2026-04-20", -80_000, "TRANSFERRED TO EXAMPLE CURRENT CONTRIBUTION", "transfer").await;
    assert_eq!(a.get_api(&format!("/api/v1/transactions/{sent}/contribution")).await["deposit"], Value::Null);
    // It went to an IRA that isn't linked: said so until that one's total is typed.
    assert_eq!(put_in(&a, Ira, 2026, "2027-02-10").await["sent"]["cents"], 80_000);
    // Dismissed for good, but a later one is mentioned.
    a.post_json("/api/v1/contributions/sent/dismiss", json!({ "ids": [sent, early] }), None).await;
    assert_eq!(put_in(&a, Ira, 2026, "2027-02-10").await["sent"], Value::Null);
    assert_eq!(put_in(&a, Ira, 2027, "2027-02-10").await["total_cents"], 40_000, "a deposit isn't touched");
    on(&a, broker, "2026-08-20", -5_000, "TRANSFERRED TO EXAMPLE CURRENT CONTRIBUTION", "transfer").await;
    assert_eq!(put_in(&a, Ira, 2026, "2027-02-10").await["sent"]["cents"], 5_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn typed_contribution_totals_add_to_later_deposits(db: PgPool) {
    let mut a = app(db);
    a.sign_in().await;
    let today = a.state.cfg.today();
    let year = chrono::Datelike::year(&today);
    let jan = |d: u32| chrono::NaiveDate::from_ymd_opt(year, 1, d).unwrap();
    let roth = named(&a, "retirement", "Roth IRA").await;
    let show = async |a: &App| a.get_api(&format!("/api/v1/contributions?kind=ira&year={year}")).await;
    let total = |account: Option<Uuid>, id: Option<i64>, name: &str, amount: &str, as_of: String| json!({ "id": id, "account_id": account, "name": name, "kind": "roth", "year": year, "amount": amount, "as_of": as_of });
    if today > jan(3) {
        on(&a, roth, &jan(1).to_string(), 10_000, "ACH DEPOSIT", "investment").await;
        on(&a, roth, &jan(3).to_string(), 5_000, "ACH DEPOSIT", "investment").await;
        let r = a.post_json("/api/v1/contributions/totals", total(Some(roth), None, "", "1,200.50", jan(2).to_string()), None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(show(&a).await["y"]["total_cents"], 125_050, "the first deposit is in what was typed");
    }
    a.post_json("/api/v1/contributions/totals", total(Some(roth), None, "", "2000", today.to_string()), None).await;
    a.post_json("/api/v1/contributions/totals", total(None, None, "Old bank IRA", "300", today.to_string()), None).await;
    let y = show(&a).await;
    assert_eq!((&y["y"]["total_cents"], &y["y"]["at_least"]), (&json!(230_000), &json!(false)), "{y}");
    let old = y["y"]["lines"][1].clone();
    assert_eq!((&old["account_id"], &old["name"]), (&Value::Null, &json!("Old bank IRA")));
    let id = old["typed"]["id"].as_i64().unwrap();
    a.post_json("/api/v1/contributions/totals", total(None, Some(id), "Old bank IRA", "350", today.to_string()), None).await;
    assert_eq!(show(&a).await["y"]["total_cents"], 235_000);
    for bad in [total(None, None, "", "300", today.to_string()), total(Some(roth), None, "", "lots", today.to_string()), total(Some(roth), None, "", "-5", today.to_string()), total(Some(roth), None, "", "5", (today + chrono::Duration::days(1)).to_string())] {
        assert_eq!(a.post_json("/api/v1/contributions/totals", bad, None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    a.post_json(&format!("/api/v1/contributions/totals/{id}/delete"), json!({}), None).await;
    assert_eq!(show(&a).await["y"]["total_cents"], 200_000);

    // Settings: a catch-up from your age, your own limit, and an account left out.
    let set = |birth: &str, limit: &str, kind: &str| json!({ "kind": "ira", "year": year, "birth_year": birth, "limit": limit, "roth_limit": "1000", "accounts": { roth.to_string(): kind } });
    a.post_json("/api/v1/contributions/settings", set("1950", "", "roth"), None).await;
    let y = show(&a).await;
    assert_eq!((&y["y"]["catch_up"], &y["y"]["roth_limit_cents"]), (&json!(true), &json!(100_000)));
    a.post_json("/api/v1/contributions/settings", set("", "5,000", "other"), None).await;
    let y = show(&a).await;
    assert_eq!((&y["y"]["limit_cents"], &y["y"]["total_cents"], &y["y"]["catch_up"]), (&json!(500_000), &json!(0), &json!(false)), "{y}");
    assert_eq!(a.post_json("/api/v1/contributions/settings", set("90", "", "roth"), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(a.post_json("/api/v1/contributions/settings", set("", "", "hsa"), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_401k_counts_only_your_part(db: PgPool) {
    use lumaurel::contributions::Family::{Ira, K401};
    let mut a = app(db);
    a.sign_in().await;
    let (plan, roth) = (named(&a, "retirement", "ACME 401(k)").await, named(&a, "retirement", "Roth IRA").await);
    on(&a, plan, "2026-01-02", 100, "DIVIDEND", "investment").await;
    let first = on(&a, plan, "2026-03-02", 60_000, "INDEX FUND - contribution", "transfer").await;
    on(&a, plan, "2026-03-02", 9_000, "EMPLOYER MATCH", "transfer").await;
    let late = on(&a, plan, "2027-01-04", 60_000, "INDEX FUND - contribution", "transfer").await;
    on(&a, roth, "2026-03-02", 50_000, "ACH DEPOSIT", "investment").await;

    on(&a, roth, "2026-03-03", 1_500, "Interest on Contribution (IRA Match)", "investment").await;

    let y = put_in(&a, K401, 2026, "2026-12-30").await;
    assert_eq!((&y["total_cents"], &y["limit_cents"], &y["deadline"], &y["at_least"]), (&json!(60_000), &json!(2_450_000), &json!("2026-12-31"), &json!(false)), "{y}");
    assert_eq!((y["lines"].as_array().unwrap().len(), &y["lines"][0]["whose"], &y["not_counted"][0]["why"]), (1, &json!(true), &json!("From your employer")), "{y}");
    assert_eq!(put_in(&a, Ira, 2026, "2026-12-30").await["total_cents"], 50_000);
    // The same deposit in a second copy of the account isn't a move between two.
    let copy = named(&a, "retirement", "ACME plan").await;
    let double = on(&a, copy, "2026-03-02", 60_000, "contribution", "transfer").await;
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE id = $2").bind(plan).bind(copy).execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE transactions SET transfer_group_id = $1 WHERE id IN ($1, $2)").bind(first).bind(double).execute(&a.state.db).await.unwrap();
    assert_eq!(put_in(&a, K401, 2026, "2026-12-30").await["total_cents"], 60_000);
    // December's last paycheck, arriving in January.
    let r = a.post_json(&format!("/api/v1/transactions/{late}/contribution"), json!({ "year": 2026 }), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(put_in(&a, K401, 2026, "2027-01-05").await["total_cents"], 120_000);
    let r = a.post_json(&format!("/api/v1/transactions/{first}/contribution"), json!({ "year": 2025 }), None).await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Two thirds of each deposit is your own.
    a.post_json("/api/v1/contributions/share", json!({ "account_id": plan, "own_share": 6_667 }), None).await;
    let y = put_in(&a, K401, 2026, "2027-01-05").await;
    assert_eq!((&y["total_cents"], &y["lines"][0]["whose"]), (&json!(80_004), &json!(false)), "{y}");
    assert_eq!(a.post_json("/api/v1/contributions/share", json!({ "account_id": plan, "own_share": 10_001 }), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);

    // A new split from a day on leaves the deposits before it as they were.
    a.post_json("/api/v1/contributions/share", json!({ "account_id": plan, "own_share": 10_000, "from": "2027-01-01" }), None).await;
    let y = put_in(&a, K401, 2026, "2027-01-05").await;
    assert_eq!((&y["total_cents"], &y["lines"][0]["own_share"]), (&json!(40_002 + 60_000), &json!({ "from": "2027-01-01", "share": 10_000 })), "{y}");
    a.post_json("/api/v1/contributions/share", json!({ "account_id": plan, "own_share": 6_667 }), None).await;
    let y = put_in(&a, K401, 2026, "2027-01-05").await;
    assert_eq!((&y["total_cents"], &y["lines"][0]["own_share"]["from"]), (&json!(80_004), &Value::Null), "{y}");

    // One split by hand keeps its own numbers; the match beside it is your employer's too.
    assert_eq!(y["employer_cents"], 60_000 - 40_002 + 60_000 - 40_002 + 9_000);
    let split = async |a: &App, id: Uuid, own: Value| a.post_json(&format!("/api/v1/transactions/{id}/contribution/split"), json!({ "own": own }), None).await.status;
    assert_eq!(split(&a, first, json!("500.50")).await, StatusCode::OK);
    let y = put_in(&a, K401, 2026, "2027-01-05").await;
    assert_eq!((&y["total_cents"], &y["employer_cents"]), (&json!(50_050 + 40_002), &json!(9_950 + 19_998 + 9_000)), "{y}");
    assert_eq!(split(&a, first, json!("600.01")).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(split(&a, first, json!("lots")).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(split(&a, first, Value::Null).await, StatusCode::OK);
    assert_eq!(put_in(&a, K401, 2026, "2027-01-05").await["total_cents"], 80_004);
    let ira = on(&a, roth, "2026-04-02", 50_000, "ACH DEPOSIT", "investment").await;
    assert_eq!(split(&a, ira, json!("5")).await, StatusCode::UNPROCESSABLE_ENTITY);

    // A 401(k) that isn't linked, with your employer's part beside yours; a linked one's typed part stands for its deposits.
    let total = |account: Option<Uuid>, employer: &str| json!({ "account_id": account, "name": "Old 401(k)", "kind": "k401", "year": 2026, "amount": "1000", "employer": employer, "as_of": "2026-12-30" });
    assert_eq!(a.post_json("/api/v1/contributions/totals", total(None, "lots"), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    a.post_json("/api/v1/contributions/totals", total(None, "400"), None).await;
    let y = put_in(&a, K401, 2026, "2027-01-05").await;
    assert_eq!((&y["total_cents"], &y["employer_cents"]), (&json!(180_004), &json!(88_996)), "{y}");
    a.post_json("/api/v1/contributions/totals", total(Some(plan), "300"), None).await;
    let y = put_in(&a, K401, 2026, "2027-01-05").await;
    assert_eq!((&y["total_cents"], &y["employer_cents"]), (&json!(100_000 + 100_000 + 40_002), &json!(40_000 + 30_000 + 19_998)), "{y}");

    // The higher limit from 50, higher still from 60 to 63.
    for (born, limit) in [("1977", 2_450_000), ("1976", 3_250_000), ("1966", 3_575_000), ("1963", 3_575_000), ("1962", 3_250_000)] {
        a.post_json("/api/v1/contributions/settings", json!({ "kind": "k401", "year": 2026, "birth_year": born }), None).await;
        assert_eq!(put_in(&a, K401, 2026, "2026-12-30").await["limit_cents"], limit, "{born}");
    }

    // The calculator remembers what was typed, and each card offers only its own accounts.
    let ok = json!({ "pay_cents": 11_000_000, "paid": "biweekly", "tiers": [[50.0, 6.0]], "auto": 4.0, "true_up": null, "front": 50.0, "mine": 10.0, "next_payday": "2027-01-08" });
    assert_eq!(a.post_json("/api/v1/contributions/plan", ok.clone(), None).await.status, StatusCode::OK);
    assert_eq!(a.post_json("/api/v1/contributions/plan", json!({ "pay_cents": -1, "paid": "biweekly" }), None).await.status, StatusCode::UNPROCESSABLE_ENTITY);
    let d = a.get_api("/api/v1/contributions?kind=k401").await;
    assert_eq!((&d["calc"]["plan"], d["calc"]["years"].as_array().unwrap().len()), (&ok, 2), "{d}");
    let names = |d: &Value| d["accounts"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(&d), ["ACME 401(k)"]);
    assert_eq!(names(&a.get_api("/api/v1/contributions?kind=ira").await), ["Roth IRA"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_hsa_in_two_accounts_counts_a_deposit_once(db: PgPool) {
    use lumaurel::contributions::Family::Hsa;
    let mut a = app(db);
    a.sign_in().await;
    let (cash, invest) = (named(&a, "hsa", "Cash Account").await, named(&a, "hsa", "Investment Account").await);
    on(&a, cash, "2026-01-02", 100, "INTEREST", "investment").await;
    for id in [cash, invest] {
        on(&a, id, "2026-02-02", 50_000, "Payroll Deduction", "investment").await;
    }
    let y = put_in(&a, Hsa, 2026, "2026-12-30").await;
    assert_eq!((&y["total_cents"], &y["limit_cents"], &y["at_least"]), (&json!(50_000), &json!(440_000), &json!(false)), "{y}");
    assert_eq!(y["not_counted"][0]["why"], "Moved to investments");
    // Family coverage carries on into the next years, not back.
    a.post_json("/api/v1/contributions/settings", json!({ "kind": "hsa", "year": 2026, "family": true, "birth_year": "1970" }), None).await;
    assert_eq!(put_in(&a, Hsa, 2026, "2026-12-30").await["limit_cents"], 975_000);
    assert_eq!(put_in(&a, Hsa, 2027, "2027-12-30").await["limit_cents"], 1_000_000);
    assert_eq!(put_in(&a, Hsa, 2030, "2030-12-30").await["limit_cents"], Value::Null, "the total still shows");
    // Two that can't be told apart by name: the second is asked about.
    sqlx::query("UPDATE accounts SET display_name = 'Health ' || left(id::text, 4)").execute(&a.state.db).await.unwrap();
    sqlx::query("UPDATE accounts SET source_name = 'Health'").execute(&a.state.db).await.unwrap();
    let y = put_in(&a, Hsa, 2026, "2026-12-30").await;
    assert_eq!((&y["total_cents"], y["ask"].as_array().unwrap().len()), (&json!(50_000), 1), "{y}");
    // The spreadsheet says so too, instead of leaving it out.
    let sheets = export::everything(&mut a.state.db.acquire().await.unwrap(), Range::default(), a.state.cfg.today(), a.state.cfg.tz).await.unwrap();
    let rows = &sheets.iter().find(|s| s.name == "Contributions").unwrap().rows;
    assert!(rows.iter().any(|r| matches!(&r[7], Cell::Text(t) if t.contains("may be a contribution"))), "{rows:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn contribution_choices_follow_the_copy_that_is_shown(db: PgPool) {
    use lumaurel::contributions::Family::Ira;
    let mut a = app(db);
    a.sign_in().await;
    let (one, two) = (named(&a, "retirement", "Retirement one").await, named(&a, "retirement", "Retirement two").await);
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true, tax_kind = 'roth' WHERE id = $2").bind(one).bind(two).execute(&a.state.db).await.unwrap();
    sqlx::query("INSERT INTO contribution_totals (account_id, name, kind, year, cents, as_of) VALUES ($1, 'x', 'roth', 2026, 70000, '2026-05-01')").bind(two).execute(&a.state.db).await.unwrap();
    let y = put_in(&a, Ira, 2026, "2026-12-30").await;
    assert_eq!((&y["total_cents"], &y["lines"][0]["name"], &y["lines"].as_array().unwrap().len()), (&json!(70_000), &json!("Retirement one"), &1), "{y}");
    // A backup and its restore keep all of it.
    let mut c = a.state.db.acquire().await.unwrap();
    let file = lumaurel::backup::make(&mut c, chrono::Utc::now()).await.unwrap();
    sqlx::query("DELETE FROM contribution_totals").execute(&mut *c).await.unwrap();
    lumaurel::backup::restore(&mut c, &file).await.unwrap();
    drop(c);
    assert_eq!(put_in(&a, Ira, 2026, "2026-12-30").await["total_cents"], 70_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn contribution_limits_update_themselves(db: PgPool) {
    let newer = include_str!("../src/limits.json").replacen("\"as_of\": \"20", "\"as_of\": \"30", 1).replace("7500", "9900");
    let http = Rates(std::sync::Mutex::new((0, "{\"as_of\":\"2099-01-01\",\"years\":{\"2026\":{\"ira\":1}}}".into())));
    let mut conn = db.acquire().await.unwrap();
    let now = chrono::Utc::now();
    let mut ira = async |days: i64| lumaurel::contributions::limits(&mut conn, &http, now + chrono::Duration::days(days)).await.unwrap().years[&2026].ira.unwrap();
    assert_eq!(ira(0).await, 7_500, "a broken answer leaves the ones it came with");
    http.0.lock().unwrap().1 = newer;
    assert_eq!(ira(2).await, 9_900);
}
