//! `lumaurel serve` runs the web app (after applying database migrations), `lumaurel lambda`
//! does the same on AWS Lambda (and is the default there),
//! `lumaurel migrate` only applies migrations, `lumaurel demo-data` fills a
//! development database from a fake bank.

use std::net::SocketAddr;
use std::sync::Arc;

use lumaurel::config::Config;
use lumaurel::fake_simplefin::{self, FakeSimpleFin};
use lumaurel::providers::http::RealHttp;
use lumaurel::state::AppState;
use lumaurel::sync::policy::Trigger;
use lumaurel::sync::runner::Runner;
use lumaurel::{sync, web};
use sqlx::postgres::PgPoolOptions;

/// Loads KEY=value lines without overriding real environment variables: on Lambda from
/// the encrypted Parameter Store entry named by SETTINGS_PARAMETER (see deploy/deploy.sh),
/// otherwise from .env in the working folder.
fn load_settings() -> anyhow::Result<()> {
    match std::env::var("SETTINGS_PARAMETER") {
        // A short-lived runtime, so its threads are gone before the environment changes.
        Ok(name) => set_env(&tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(read_parameter(&name))?),
        Err(_) => set_env(&std::fs::read_to_string(".env").unwrap_or_default()),
    }
    Ok(())
}

async fn read_parameter(name: &str) -> anyhow::Result<String> {
    let ssm = aws_sdk_ssm::Client::new(&aws_config::load_from_env().await);
    let reply = ssm
        .get_parameter()
        .name(name)
        .with_decryption(true)
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("Could not read the settings in {name}: {}", aws_sdk_ssm::error::DisplayErrorContext(e)))?;
    reply.parameter.and_then(|p| p.value).ok_or_else(|| anyhow::anyhow!("The settings in {name} are empty"))
}

fn set_env(text: &str) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            let v = v.trim().trim_matches('"').trim_matches('\'');
            if std::env::var_os(k).is_none() {
                // SAFETY: called at startup before any other threads exist.
                unsafe { std::env::set_var(k, v) };
            }
        }
    }
}

fn on_lambda() -> bool {
    std::env::var_os("AWS_LAMBDA_RUNTIME_API").is_some()
}

fn production() -> bool {
    std::env::var("APP_ENV").is_ok_and(|v| v == "production") || on_lambda()
}

async fn pool() -> anyhow::Result<sqlx::PgPool> {
    let url = std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is not set (see .env.example)"))?;
    Ok(PgPoolOptions::new().max_connections(5).acquire_timeout(std::time::Duration::from_secs(15)).connect(&url).await?)
}

async fn migrate(db: &sqlx::PgPool) -> anyhow::Result<()> {
    sqlx::migrate!("./migrations").run(db).await?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    load_settings()?;
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()))
        .init();
    let cmd = std::env::args().nth(1).filter(|_| !on_lambda()).unwrap_or_else(|| if on_lambda() { "lambda" } else { "serve" }.into());
    let cfg = Config::from_env().map_err(anyhow::Error::msg)?;
    match cmd.as_str() {
        "serve" => {
            cfg.check(production()).map_err(anyhow::Error::msg)?;
            let st_bypass = cfg.dev_auth_bypass;
            let db = pool().await?;
            migrate(&db).await?;
            let st = AppState::new(db, cfg, Arc::new(RealHttp::new())).map_err(anyhow::Error::msg)?;
            let static_dir = std::env::var("STATIC_DIR").unwrap_or_else(|_| "static".into());
            let app = web::router(st, &static_dir);
            let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(3000);
            // With sign-in bypassed, listen on this computer only so nobody on the network can open it.
            let addr = if st_bypass { SocketAddr::from(([127, 0, 0, 1], port)) } else { SocketAddr::from(([0, 0, 0, 0], port)) };
            if st_bypass {
                tracing::warn!("DEV_AUTH_BYPASS is on: sign-in is disabled (local development only)");
            }
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!("listening on http://{addr}");
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
        }
        "lambda" => {
            cfg.check(production()).map_err(anyhow::Error::msg)?;
            let db = pool().await?;
            migrate(&db).await?;
            let st = AppState::new(db, cfg, Arc::new(RealHttp::new())).map_err(anyhow::Error::msg)?;
            let static_dir = std::env::var("STATIC_DIR").unwrap_or_else(|_| "static".into());
            lumaurel::lambda::run(st, &static_dir).await.map_err(|e| anyhow::anyhow!(e))?;
        }
        "migrate" => {
            let db = pool().await?;
            migrate(&db).await?;
            println!("Migrations applied.");
        }
        "demo-data" => {
            if production() {
                anyhow::bail!("Refusing to load demo data in production");
            }
            cfg.check(false).map_err(anyhow::Error::msg)?;
            let db = pool().await?;
            migrate(&db).await?;
            let fake = Arc::new(FakeSimpleFin::new(cfg.today(), 420, cfg.tz));
            let cfg = Arc::new(cfg);
            sync::connections::connect_simplefin(&db, &cfg, fake.as_ref(), &fake_simplefin::setup_token()).await.map_err(anyhow::Error::msg)?;
            let runner = Runner::new(db.clone(), cfg.clone(), fake.clone());
            println!("{}", serde_json::to_string(&runner.run(Trigger::Manual).await?)?);
            for _ in 0..3 {
                println!("{}", serde_json::to_string(&runner.run(Trigger::Backfill).await?)?);
            }
            let (a, t, h): (i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM accounts), (SELECT count(*) FROM transactions), (SELECT count(*) FROM holding_snapshots)",
            )
            .fetch_one(&db)
            .await?;
            println!("Accounts: {a}, transactions: {t}, holdings: {h}");
            demo_extras(&db, cfg.today()).await?;
            println!("Added sample trips, recurring bills, renamed merchants and rules.");
        }
        other => anyhow::bail!("Unknown command \"{other}\". Use serve, lambda, migrate or demo-data."),
    }
    Ok(())
}

/// Sample trips, recurring bills, renamed merchants and rules, so every screen
/// has something in it. Safe to run more than once.
async fn demo_extras(db: &sqlx::PgPool, today: chrono::NaiveDate) -> anyhow::Result<()> {
    use chrono::Duration;
    let mut tx = db.begin().await?;
    for (name, from, to, note, like) in [
        ("Austin long weekend", 47, 43, "Flew in Friday, BBQ every day.", "(DELTA AIR LINES 0062|HOTEL ZAZA|LYFT|FRANKLIN|ROSE ROOM|SOUTH CONGRESS)"),
        ("New York visit", 118, 115, "", "(JETBLUE|MTA\\*NYCT|JOE'S PIZZA|MET MUSEUM|KATZ)"),
    ] {
        let (start, end) = (today - Duration::days(from), today - Duration::days(to));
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
        ("VERIZON WIRELESS", "Phone bill", "monthly", "utilities"),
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
    lumaurel::categorize::classifier::classify_range(&mut tx, None, None).await?;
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
