//! Agent tokens: what a personal assistant can and can't do with one, through the router against a real database.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use lumaurel::auth::sessions;
use lumaurel::config::Config;
use lumaurel::fake_simplefin::FakeSimpleFin;
use lumaurel::providers::Txn;
use lumaurel::state::AppState;
use lumaurel::sync::{dedupe, txn_ingest};
use lumaurel::{backup, web};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// Everything a token may do, written out again on purpose: letting one do more means changing this too.
const ALLOWED: &[(&str, &str)] = &[
    ("GET", "/api/v1/agent/new"),
    ("GET", "/api/v1/transactions"),
    ("GET", "/api/v1/transactions/{id}/splits"),
    ("GET", "/api/v1/categories"),
    ("GET", "/api/v1/rules"),
    ("GET", "/api/v1/trips"),
    ("GET", "/api/v1/trips/{id}"),
    ("GET", "/api/v1/review"),
    ("POST", "/transactions/{id}/category"),
    ("POST", "/transactions/{id}/also"),
    ("POST", "/transactions/{id}/splits"),
    ("POST", "/transactions/{id}/splits/remove"),
    ("POST", "/transactions/{id}/note"),
    ("POST", "/transactions/bulk_category"),
    ("POST", "/transactions/bulk_undo"),
    ("POST", "/api/v1/transactions/{id}/rename"),
    ("POST", "/settings/categories"),
    ("POST", "/settings/rules"),
    ("POST", "/settings/rules/{id}"),
    ("POST", "/settings/rules/{id}/delete"),
    ("POST", "/api/v1/rules/{id}/toggle"),
    ("POST", "/api/v1/trips"),
    ("POST", "/api/v1/trips/{id}"),
    ("POST", "/api/v1/trips/{id}/add"),
    ("POST", "/api/v1/trips/remove"),
    ("POST", "/api/v1/review/ignore"),
    ("POST", "/api/v1/review/undo"),
    ("POST", "/api/v1/review/new_ones"),
    ("POST", "/api/v1/review/restore"),
];

struct App {
    router: Router,
    state: AppState,
}

struct Reply {
    status: StatusCode,
    json: Value,
    body: String,
}

fn app(db: PgPool) -> App {
    let cfg = Config::for_tests();
    let bank = Arc::new(FakeSimpleFin::new(cfg.today(), 120, cfg.tz));
    let state = AppState::new(db, cfg, bank).unwrap();
    App { router: web::router(state.clone(), "static"), state }
}

impl App {
    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], form: &[(&str, &str)]) -> Reply {
        let enc = |s: &str| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
        let mut b = Request::builder().method(method).uri(uri);
        if method != "GET" {
            b = b.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let body = form.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&");
        let res = self.router.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let body = String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
        Reply { status, json: serde_json::from_str(&body).unwrap_or(Value::Null), body }
    }

    /// The way an assistant calls: its token and nothing else (no cookie, Origin or Accept).
    async fn agent(&self, token: &str, method: &str, uri: &str, form: &[(&str, &str)]) -> Reply {
        self.send(method, uri, &[("authorization", &format!("Bearer {token}"))], form).await
    }

    async fn session(&self) -> String {
        let mut conn = self.state.db.acquire().await.unwrap();
        let t = sessions::start(&mut conn, &self.state.keys.sessions, Some("test"), false, false, None).await.unwrap();
        format!("lumaurel_session={t}")
    }

    /// A press of "Create token" on the Security page.
    async fn create(&self, cookie: &str, name: &str) -> Reply {
        self.send("POST", "/settings/security/agent_tokens", &[("cookie", cookie), ("origin", "http://localhost:3000")], &[("name", name)]).await
    }

    async fn token(&self) -> String {
        let r = self.create(&self.session().await, "Assistant").await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        shown_token(&r.body).expect("the page shows the token")
    }

    async fn scalar<T>(&self, sql: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        sqlx::query_scalar(sql).fetch_one(&self.state.db).await.unwrap()
    }

    async fn account(&self, name: &str) -> Uuid {
        sqlx::query_scalar("INSERT INTO accounts (source_account_id, institution, source_name, account_type) VALUES ($1, 'Test Bank', $1, 'credit_card') RETURNING id")
            .bind(name)
            .fetch_one(&self.state.db)
            .await
            .unwrap()
    }

    /// What a sync does with one account's transactions, at `now`.
    async fn bank_sends(&self, account: Uuid, txns: &[Txn], now: DateTime<Utc>) {
        let today = self.state.cfg.today();
        let mut conn = self.state.db.acquire().await.unwrap();
        txn_ingest::ingest(&mut conn, account, "plaid", txns, today - Duration::days(20), today, true, today, now).await.unwrap();
        dedupe::merge(&mut conn).await.unwrap();
    }

    fn txn(&self, id: &str, cents: i64, name: &str, pending: bool) -> Txn {
        Txn { source_txn_id: id.into(), posted_date: Some(self.state.cfg.today()), transacted_date: None, amount_cents: cents, description: name.into(), payee: None, memo: None, pending, raw: None }
    }
}

fn shown_token(page: &str) -> Option<String> {
    let at = page.find("data-copy=\"lum_")? + "data-copy=\"".len();
    Some(page[at..].split('"').next()?.to_string())
}

fn new_since(t: DateTime<Utc>) -> String {
    format!("/api/v1/agent/new?since={}", t.to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
}

/// (method, path) of every route the app registers, read from the router's own source: axum can't list them.
fn registered() -> Vec<(String, String)> {
    let source = include_str!("../src/web/mod.rs");
    let source: String = source.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let mut out = vec![];
    let pieces: Vec<&str> = source.split(".route(").skip(1).collect();
    for piece in &pieces {
        let path = piece.trim_start().strip_prefix('"').and_then(|p| p.split('"').next()).expect("a route's path is written out");
        let methods: Vec<&str> = [("GET", "get("), ("POST", "post(")].iter().filter(|(_, f)| piece.contains(f)).map(|(m, _)| *m).collect();
        assert!(!methods.is_empty(), "{path}: only GET and POST are known here");
        out.extend(methods.into_iter().map(|m| (m.to_string(), path.to_string())));
    }
    // Any other way of adding routes would go unseen.
    for other in [".nest(", ".nest_service(", ".route_service(", "any(", "put(", "patch(", "delete(", "on("] {
        let called = source.match_indices(other).any(|(i, _)| other.starts_with('.') || !source[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == ':'));
        assert!(!called, "teach this test about {other}");
    }
    out
}

fn filled(path: &str) -> String {
    path.replace("{id}", &Uuid::from_u128(1).to_string()).replace("{category_id}", "1").replace("{kind}", "transactions")
}

#[sqlx::test(migrations = "./migrations")]
async fn a_token_is_shown_once_and_only_its_hash_is_kept(db: PgPool) {
    let a = app(db);
    let cookie = a.session().await;
    let r = a.create(&cookie, "  My   assistant ").await;
    let token = shown_token(&r.body).unwrap();
    assert!(token.starts_with("lum_") && token.len() == 47);
    let stored: String = a.scalar("SELECT t::text FROM agent_tokens t").await;
    assert!(!stored.contains(&token) && !stored.contains(&token[4..]));
    assert_eq!(a.scalar::<String>("SELECT name FROM agent_tokens").await, "My assistant");
    let page = a.send("GET", "/settings/security", &[("cookie", &cookie)], &[]).await.body;
    assert!(page.contains("My assistant") && page.contains("Not used yet") && !page.contains("lum_"));

    assert_eq!(a.scalar::<Option<DateTime<Utc>>>("SELECT last_used_at FROM agent_tokens").await, None);
    assert_eq!(a.agent(&token, "GET", "/api/v1/categories", &[]).await.status, StatusCode::OK);
    assert!(a.scalar::<Option<DateTime<Utc>>>("SELECT last_used_at FROM agent_tokens").await.is_some());

    // Names, five at most, and the usual cross-site check.
    for bad in ["", "   ", &"x".repeat(61)] {
        assert_eq!(a.create(&cookie, bad).await.status, StatusCode::SEE_OTHER);
    }
    for n in 2..=6 {
        a.create(&cookie, &format!("Token {n}")).await;
    }
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM agent_tokens").await, 5);
    let r = a.send("POST", "/settings/security/agent_tokens", &[("cookie", &cookie), ("origin", "https://evil.example")], &[("name", "x")]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Revoking one makes room.
    let id: Uuid = a.scalar("SELECT id FROM agent_tokens WHERE name = 'Token 2'").await;
    a.send("POST", &format!("/settings/security/agent_tokens/{id}/revoke"), &[("cookie", &cookie), ("origin", "http://localhost:3000")], &[]).await;
    assert!(shown_token(&a.create(&cookie, "Token 7").await.body).is_some());
}

#[sqlx::test(migrations = "./migrations")]
async fn a_token_works_on_the_listed_routes_and_no_others(db: PgPool) {
    let a = app(db);
    let token = a.token().await;
    let routes = registered();
    assert!(routes.len() > 130, "found only {} routes", routes.len());
    for (m, p) in ALLOWED {
        assert!(routes.iter().any(|(rm, rp)| rm == m && rp == p), "{m} {p} is gone from the app");
    }
    // Your own session on the same request opens nothing more.
    let (bearer, cookie) = (format!("Bearer {token}"), a.session().await);
    let mut paths: Vec<&String> = routes.iter().map(|r| &r.1).collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        for method in ["GET", "POST", "PUT", "DELETE", "HEAD"] {
            if ALLOWED.contains(&(method, path.as_str())) {
                continue;
            }
            let r = a.send(method, &filled(path), &[("authorization", &bearer), ("cookie", &cookie), ("origin", "http://localhost:3000")], &[]).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path}");
            assert!(method == "HEAD" || r.json["error"].is_string(), "{method} {path}: {}", r.body);
        }
    }
    // Look-alikes, files and pages that don't exist.
    for uri in ["/", "/app/", "/app.css", "/nothing", "/api/v1/agent", "/api/v1/transactions/", "//api/v1/transactions", "/api/v1/transactions/x/y"] {
        assert_eq!(a.agent(&token, "GET", uri, &[]).await.status, StatusCode::FORBIDDEN, "{uri}");
    }
    // Forbidden by name in the design.
    for (m, p) in [
        ("GET", "/settings/connections"), ("POST", "/settings/connections/plaid_keys"), ("GET", "/plaid-oauth"), ("GET", "/settings/security"),
        ("POST", "/settings/security/agent_tokens"), ("POST", "/settings/security/passkeys"), ("POST", "/settings/security/recovery_codes"),
        ("POST", "/settings/import/restore"), ("GET", "/settings/export/backup"), ("GET", "/api/v1/accounts"), ("POST", "/accounts"), ("GET", "/api/v1/settings"),
        ("GET", "/api/v1/overview"), ("GET", "/api/v1/investments"), ("POST", "/api/v1/demo/explore"), ("POST", "/sync"), ("POST", "/api/sync"),
        ("POST", "/settings/categories/1"), ("POST", "/settings/categories/1/archive"), ("POST", "/settings/categories/1/delete"), ("POST", "/settings/categories/arrange"),
        ("POST", "/api/v1/trips/1/delete"), ("POST", "/settings/rules/rerun"), ("POST", "/api/v1/transactions"), ("GET", "/api/v1/recurring"),
        ("POST", "/spending/budget"), ("POST", "/income/sources/add"),
    ] {
        assert_eq!(a.agent(&token, m, p, &[]).await.status, StatusCode::FORBIDDEN, "{m} {p}");
    }
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM agent_tokens").await, 1, "it made no tokens");
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM sync_runs").await, 0);
    // The sync secret still can't read anything.
    let secret = a.state.cfg.sync_secret.clone().unwrap();
    assert_eq!(a.agent(&secret, "GET", "/api/v1/transactions", &[]).await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_assistant_can_read_and_organize(db: PgPool) {
    let a = app(db);
    let t = a.token().await;
    let card = a.account("Card").await;
    a.bank_sends(card, &[a.txn("one", -1_000, "ZORBLAT", false), a.txn("two", -2_000, "QUUXMART", false)], Utc::now()).await;
    let one: Uuid = a.scalar("SELECT id FROM transactions WHERE source_txn_id = 'one'").await;
    let two: String = a.scalar("SELECT id::text FROM transactions WHERE source_txn_id = 'two'").await;
    let (x, y): (String, String) = (a.scalar("SELECT id::text FROM categories WHERE name = 'Dining'").await, a.scalar("SELECT id::text FROM categories WHERE name = 'Groceries'").await);
    let used = std::cell::RefCell::new(std::collections::BTreeSet::new());
    // Each must work with the token alone, and answer in JSON.
    let call = async |method: &'static str, pattern: &'static str, id: &str, form: &[(&str, &str)]| {
        used.borrow_mut().insert((method, pattern));
        let r = a.agent(&t, method, &pattern.replace("{id}", id), form).await;
        assert_eq!(r.status, StatusCode::OK, "{method} {pattern}: {}", r.body);
        assert!(r.json.is_object(), "{method} {pattern}: {}", r.body);
        r.json
    };
    let id = one.to_string();
    let undo = call("POST", "/transactions/{id}/category", &id, &[("category_id", &x)]).await["undo_id"].as_str().unwrap().to_string();
    call("POST", "/transactions/bulk_undo", "", &[("undo_id", &undo)]).await;
    call("POST", "/transactions/bulk_category", "", &[("ids", &id), ("ids", &two), ("category_id", &x)]).await;
    call("POST", "/transactions/{id}/also", &id, &[("ids", &y)]).await;
    call("POST", "/transactions/{id}/note", &id, &[("note", "lunch")]).await;
    call("POST", "/transactions/{id}/splits", &id, &[("lines[0][category_id]", &x), ("lines[0][amount]", "4"), ("lines[1][category_id]", &y), ("lines[1][amount]", "6")]).await;
    assert_eq!(call("GET", "/api/v1/transactions/{id}/splits", &id, &[]).await["lines"].as_array().unwrap().len(), 2);
    call("POST", "/transactions/{id}/splits/remove", &id, &[]).await;
    call("POST", "/api/v1/transactions/{id}/rename", &id, &[("name", "Lunch place"), ("scope", "one")]).await;
    let rows = call("GET", "/api/v1/transactions", "", &[]).await;
    let row = rows["rows"].as_array().unwrap().iter().find(|r| r["id"] == id.as_str()).unwrap().clone();
    assert_eq!((row["title"].as_str(), row["note"].as_str()), (Some("Lunch place"), Some("lunch")));

    call("POST", "/settings/categories", "", &[("name", "Robots"), ("kind", "expense"), ("color", "#336699")]).await;
    assert!(call("GET", "/api/v1/categories", "", &[]).await["categories"].as_array().unwrap().iter().any(|c| c["name"] == "Robots"));
    let rule = [("field", "description"), ("match", "contains"), ("pattern", "zorb"), ("set_category_id", y.as_str()), ("enabled", "1")];
    let preview: Vec<_> = rule.iter().copied().chain([("preview", "1")]).collect();
    let before: i64 = a.scalar("SELECT count(*) FROM category_rules").await;
    call("POST", "/settings/rules", "", &preview).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM category_rules").await, before);
    call("POST", "/settings/rules", "", &rule).await;
    let rule_id = a.scalar::<i64>("SELECT max(id) FROM category_rules").await.to_string();
    call("GET", "/api/v1/rules", "", &[]).await;
    call("POST", "/settings/rules/{id}", &rule_id, &preview).await;
    call("POST", "/settings/rules/{id}", &rule_id, &rule).await;
    call("POST", "/api/v1/rules/{id}/toggle", &rule_id, &[]).await;
    call("POST", "/settings/rules/{id}/delete", &rule_id, &[("preview", "1")]).await;
    call("POST", "/settings/rules/{id}/delete", &rule_id, &[]).await;

    let trip = call("POST", "/api/v1/trips", "", &[("name", "Beach")]).await["id"].to_string();
    call("POST", "/api/v1/trips/{id}", &trip, &[("note", "sunny")]).await;
    call("POST", "/api/v1/trips/{id}/add", &trip, &[("ids", &id)]).await;
    assert_eq!(call("GET", "/api/v1/trips/{id}", &trip, &[]).await["rows"].as_array().unwrap().len(), 1);
    call("POST", "/api/v1/trips/remove", "", &[("ids", &id)]).await;
    call("GET", "/api/v1/trips", "", &[]).await;

    call("GET", "/api/v1/review", "", &[]).await;
    let undo = call("POST", "/api/v1/review/ignore", "", &[("ids", &two)]).await["undo_id"].as_str().unwrap().to_string();
    call("POST", "/api/v1/review/undo", "", &[("undo_id", &undo)]).await;
    call("POST", "/api/v1/review/new_ones", "", &[("payee", "QUUXMART"), ("on", "1")]).await;
    call("POST", "/api/v1/review/restore", "", &[("payee", "QUUXMART")]).await;
    used.borrow_mut().insert(("GET", "/api/v1/agent/new"));
    assert_eq!(a.agent(&t, "GET", &new_since(Utc::now() - Duration::hours(1)), &[]).await.json["rows"].as_array().unwrap().len(), 2);
    assert_eq!(*used.borrow(), ALLOWED.iter().copied().collect(), "every allowed route was tried");

    // Mistakes are answered in JSON too, whoever wrote the message.
    let missing = Uuid::new_v4();
    for (m, uri, form, status) in [
        ("GET", "/api/v1/trips/x".to_string(), vec![], StatusCode::BAD_REQUEST),
        ("GET", "/api/v1/trips/999999".to_string(), vec![], StatusCode::NOT_FOUND),
        ("GET", format!("/api/v1/transactions/{missing}/splits"), vec![], StatusCode::NOT_FOUND),
        ("POST", format!("/transactions/{id}/category"), vec![("category_id", "x")], StatusCode::UNPROCESSABLE_ENTITY),
        ("POST", "/settings/rules".to_string(), vec![], StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let r = a.agent(&t, m, &uri, &form).await;
        assert_eq!(r.status, status, "{uri}: {}", r.body);
        assert!(r.json["error"].as_str().is_some_and(|e| !e.is_empty() && !e.contains('<')), "{uri}: {}", r.body);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn wrong_revoked_and_missing_tokens_are_refused_then_blocked(db: PgPool) {
    let a = app(db);
    let token = a.token().await;
    let uri = "/api/v1/transactions";
    for headers in [vec![], vec![("authorization", "Bearer nonsense")]] {
        let r = a.send("GET", uri, &headers, &[]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert!(r.json["error"].is_string());
    }
    assert_eq!(a.agent(&token, "GET", uri, &[]).await.status, StatusCode::OK);
    let (cookie, id): (String, Uuid) = (a.session().await, a.scalar("SELECT id FROM agent_tokens").await);
    a.send("POST", &format!("/settings/security/agent_tokens/{id}/revoke"), &[("cookie", &cookie), ("origin", "http://localhost:3000")], &[]).await;
    let r = a.agent(&token, "GET", uri, &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "revoked right away");
    assert!(r.json["error"].is_string());
    // Your session doesn't stand in for a token that doesn't work, on public pages either.
    let wrong = [("authorization", "Bearer lum_wrong"), ("cookie", cookie.as_str()), ("origin", "http://localhost:3000")];
    assert_eq!(a.send("GET", uri, &wrong, &[]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(a.send("POST", "/settings/security/passkeys/options", &wrong, &[]).await.status, StatusCode::UNAUTHORIZED);
    // A change without a working token is refused before anything happens.
    assert_eq!(a.agent("lum_", "POST", "/api/v1/trips", &[("name", "Sneaky")]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(a.agent("lum_wrong", "GET", uri, &[]).await.status, StatusCode::UNAUTHORIZED);
    let r = a.agent("lum_wrong", "GET", uri, &[]).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "after five");
    assert!(r.json["error"].is_string());
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM trips").await, 0);
    // Only tokens are held back, not you.
    assert_eq!(a.send("GET", uri, &[("cookie", &cookie)], &[]).await.status, StatusCode::OK);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_demo_cookie_does_not_send_a_token_to_the_demo(db: PgPool) {
    let a = app(db);
    let (token, session) = (a.token().await, a.session().await);
    let card = a.account("Card").await;
    a.bank_sends(card, &[a.txn("one", -1_000, "ONLY REAL", false)], Utc::now()).await;
    sqlx::query("UPDATE owner_sessions SET demo_locked = true").execute(&a.state.db).await.unwrap();
    let r = a.send("GET", "/api/v1/transactions", &[("authorization", &format!("Bearer {token}")), ("cookie", &format!("{session}; lumaurel_demo=1"))], &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json["count"], 1);
    assert!(r.body.contains("ONLY REAL"));
}

#[sqlx::test(migrations = "./migrations")]
async fn new_lists_what_came_since_a_page_at_a_time(db: PgPool) {
    let a = app(db);
    let t = a.token().await;
    let card = a.account("Card").await;
    let hidden = a.account("Hidden").await;
    sqlx::query("UPDATE accounts SET hidden = true WHERE id = $1").bind(hidden).execute(&a.state.db).await.unwrap();
    let now = Utc::now();
    a.bank_sends(card, &[a.txn("old", -500, "EARLIER", false)], now - Duration::days(3)).await;
    // One sync: 230 with the same moment, so the pages have to tell them apart by id.
    let many: Vec<Txn> = (0..230).map(|i| a.txn(&format!("t{i}"), -1_000 - i, &format!("SHOP {i}"), i % 2 == 0)).chain([a.txn("old", -500, "EARLIER", false)]).collect();
    a.bank_sends(card, &many, now - Duration::hours(1)).await;
    a.bank_sends(hidden, &[a.txn("h", -500, "UNSEEN", false)], now - Duration::hours(1)).await;

    let base = new_since(now - Duration::days(1));
    let (mut uri, mut sizes, mut ids) = (base.clone(), vec![], vec![]);
    loop {
        let r = a.agent(&t, "GET", &uri, &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert!(r.json["as_of"].is_string() && r.json["needs_attention"].as_array().unwrap().is_empty() && r.json["last_sync_success"].is_null());
        let rows = r.json["rows"].as_array().unwrap();
        sizes.push(rows.len());
        ids.extend(rows.iter().map(|x| (x["first_seen_at"].as_str().unwrap().to_string(), x["id"].as_str().unwrap().to_string())));
        let Some(next) = r.json["next_cursor"].as_str() else { break };
        uri = format!("{base}&cursor={next}");
    }
    assert_eq!(sizes, [100, 100, 30]);
    let unique: std::collections::BTreeSet<_> = ids.iter().cloned().collect();
    assert_eq!(unique.len(), 230);
    assert!(ids.is_sorted());
    // The moment itself counts; just after it doesn't.
    let at: DateTime<Utc> = a.scalar("SELECT max(first_seen_at) FROM transactions").await;
    assert_eq!(a.agent(&t, "GET", &new_since(at), &[]).await.json["rows"].as_array().unwrap().len(), 100);
    assert!(a.agent(&t, "GET", &new_since(at + Duration::microseconds(1)), &[]).await.json["rows"].as_array().unwrap().is_empty());

    for bad in ["/api/v1/agent/new", "/api/v1/agent/new?since=", "/api/v1/agent/new?since=yesterday", "/api/v1/agent/new?since=2026-12-31", &format!("{base}&cursor=junk")] {
        let r = a.agent(&t, "GET", bad, &[]).await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert!(r.json["error"].is_string());
    }
    // Banks to sign in to again, by name.
    sqlx::query(r#"INSERT INTO connections (provider, label, secret_encrypted, last_messages) VALUES ('plaid', 'First Example (Plaid)', 'x', '[{"code": "error.auth", "message": "x"}]')"#)
        .execute(&a.state.db)
        .await
        .unwrap();
    assert_eq!(a.agent(&t, "GET", &base, &[]).await.json["needs_attention"], serde_json::json!(["First Example"]));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_row_that_takes_anothers_place_is_not_new_again(db: PgPool) {
    let a = app(db);
    let t = a.token().await;
    let now = Utc::now();
    let (first, later) = (now - Duration::days(3), now - Duration::hours(1));
    let since = new_since(now - Duration::days(1));
    let news = async || -> Vec<String> { a.agent(&t, "GET", &since, &[]).await.json["rows"].as_array().unwrap().iter().map(|r| r["description"].as_str().unwrap().to_string()).collect() };

    // Pending, then posted under another id (once with a tip); and one sent again under a new id.
    let card = a.account("Card").await;
    a.bank_sends(card, &[a.txn("p1", -1_000, "BAKERY", true), a.txn("p2", -2_000, "TRATTORIA", true), a.txn("s1", -3_000, "SENT TWICE", false)], first).await;
    a.bank_sends(card, &[a.txn("q1", -1_000, "BAKERY", false), a.txn("q2", -2_400, "TRATTORIA", false), a.txn("s2", -3_000, "SENT TWICE", false), a.txn("n", -7_700, "TRULY NEW", false)], later).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE NOT pending").await, 4);
    assert!(a.scalar::<bool>("SELECT bool_and(created_at > now() - interval '1 day') FROM transactions WHERE source_txn_id IN ('q1', 'q2')").await, "created_at alone would call them new");
    assert_eq!(news().await, ["TRULY NEW"]);

    // Two sources for one account: a copy is as old as its original, and so is the counted source's own when it comes.
    let (kept, dup) = (a.account("Kept").await, a.account("Copy").await);
    sqlx::query("UPDATE accounts SET duplicate_of = $1, hidden = true WHERE id = $2").bind(kept).bind(dup).execute(&a.state.db).await.unwrap();
    a.bank_sends(dup, &[a.txn("d", -4_400, "BOTH HAVE IT", false)], first).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE merged_from IS NOT NULL").await, 1);
    assert_eq!(news().await, ["TRULY NEW"]);
    a.bank_sends(kept, &[a.txn("k", -4_400, "BOTH HAVE IT", false)], later).await;
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions WHERE merged_from IS NOT NULL").await, 0);
    assert_eq!(news().await, ["TRULY NEW"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn tokens_stay_out_of_backups_and_a_restore_leaves_them(db: PgPool) {
    use std::io::{Read, Write};
    let a = app(db);
    let t = a.token().await;
    let card = a.account("Card").await;
    a.bank_sends(card, &[a.txn("one", -1_000, "ZORBLAT", false)], Utc::now() - Duration::days(3)).await;
    let mut conn = a.state.db.acquire().await.unwrap();
    let file = backup::make(&mut conn, Utc::now()).await.unwrap();
    let mut text = String::new();
    flate2::read::GzDecoder::new(&file[..]).read_to_string(&mut text).unwrap();
    let hash: String = a.scalar("SELECT token_hash FROM agent_tokens").await;
    assert!(!text.contains("agent_tokens") && !text.contains(&hash));
    backup::restore(&mut conn, &file).await.unwrap();
    let since = new_since(Utc::now() - Duration::days(1));
    let r = a.agent(&t, "GET", &since, &[]).await;
    assert_eq!(r.status, StatusCode::OK, "the token still works");
    assert!(r.json["rows"].as_array().unwrap().is_empty());

    // A backup from before first_seen_at doesn't make your whole history new.
    let old: String = text
        .lines()
        .map(|l| match serde_json::from_str::<Value>(l) {
            Ok(Value::Array(mut rows)) => {
                rows.iter_mut().filter_map(Value::as_object_mut).for_each(|r| drop(r.remove("first_seen_at")));
                format!("{}\n", Value::Array(rows))
            }
            _ => format!("{l}\n"),
        })
        .collect();
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(old.as_bytes()).unwrap();
    backup::restore(&mut conn, &gz.finish().unwrap()).await.unwrap();
    assert_eq!(a.scalar::<i64>("SELECT count(*) FROM transactions").await, 1);
    assert!(a.agent(&t, "GET", &since, &[]).await.json["rows"].as_array().unwrap().is_empty());
}
