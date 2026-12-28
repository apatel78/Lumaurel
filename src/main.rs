//! `lumaurel serve` runs the web app (after applying database migrations), `lumaurel lambda`
//! does the same on AWS Lambda (and is the default there),
//! `lumaurel migrate` only applies migrations, `lumaurel demo-data` fills a
//! development database from a fake bank.

use std::net::SocketAddr;
use std::sync::Arc;

use lumaurel::auth::owner;
use lumaurel::config::{Config, fill_new_keys};
use lumaurel::fake_simplefin::{self, FakeSimpleFin};
use lumaurel::providers::http::RealHttp;
use lumaurel::state::AppState;
use lumaurel::sync::policy::Trigger;
use lumaurel::sync::runner::Runner;
use lumaurel::{demo, sync, web};
use sqlx::postgres::PgPoolOptions;

/// The settings file: .env in the working folder, or SETTINGS_FILE (docker-compose.yml keeps it on a volume).
/// A new copy's keys are made up here on its first start. Never in production, where they come from deploy/production.env.
fn read_settings_file() -> anyhow::Result<String> {
    use std::io::Write;
    let custom = std::env::var("SETTINGS_FILE").ok();
    let path = custom.clone().unwrap_or_else(|| ".env".into());
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && custom.is_some() => String::new(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        // Never carry on with new keys when the old ones are there but can't be read.
        Err(e) => anyhow::bail!("Could not read {path}: {e}"),
    };
    let starts = matches!(std::env::args().nth(1).as_deref(), None | Some("serve" | "demo-data"));
    if production() || !starts || std::env::var("SECRET_KEY_BASE").is_ok_and(|v| !v.is_empty()) {
        return Ok(text);
    }
    let Some(filled) = fill_new_keys(&text) else { return Ok(text) };
    // Written next to it and swapped in, so being stopped halfway can't leave half a file.
    let new = format!("{path}.new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&new).and_then(|mut f| f.write_all(filled.as_bytes()).and_then(|()| f.sync_all())).and_then(|()| std::fs::rename(&new, &path));
    written.map_err(|e| anyhow::anyhow!("Could not save this copy's new keys to {path}: {e}"))?;
    Ok(filled)
}

/// Loads KEY=value lines without overriding real environment variables: on Lambda from
/// the encrypted Parameter Store entry named by SETTINGS_PARAMETER (see deploy/deploy.sh),
/// otherwise from the settings file.
fn load_settings() -> anyhow::Result<()> {
    match std::env::var("SETTINGS_PARAMETER") {
        // A short-lived runtime, so its threads are gone before the environment changes.
        Ok(name) => set_env(&tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(read_parameter(&name))?),
        Err(_) => set_env(&read_settings_file()?),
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
    let mut conn = db.acquire().await?;
    // Accounts that came back under a new id carry on as the one you had, without waiting for a sync.
    if let Err(e) = lumaurel::sync::reissued::fold(&mut conn).await {
        tracing::error!("Carrying on accounts with a new id failed: {e}");
    }
    // Duplicates linked before histories were pooled catch up (a no-op once they have).
    if let Err(e) = lumaurel::sync::dedupe::merge(&mut conn).await {
        tracing::error!("Pooling duplicate accounts failed: {e}");
    }
    drop(conn);
    if let Err(e) = lumaurel::sync::connections::clear_leftovers(db).await {
        tracing::error!("Clearing empty leftover accounts failed: {e}");
    }
    Ok(())
}

/// The link that creates the first passkey, for the terminal. Never in production, whose logs are stored.
async fn setup_link(st: &AppState) -> anyhow::Result<Option<String>> {
    let Some(token) = st.cfg.setup_token.as_deref().filter(|_| !production() && !st.cfg.dev_auth_bypass) else { return Ok(None) };
    let mut conn = st.db.acquire().await?;
    let new: bool = sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM passkeys)").fetch_one(&mut *conn).await?;
    let open = owner::setup_status(&mut conn, &st.cfg, token).await? == owner::SetupStatus::Open;
    Ok((new && open).then(|| format!("{}/setup?token={token}", st.cfg.app_url)))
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
            if !production() && std::env::var("DAILY_SYNC").is_ok_and(|v| v == "1") {
                sync::daily::start(st.clone());
            }
            let setup = setup_link(&st).await?;
            let app = web::router(st, &static_dir);
            let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(3000);
            // With sign-in bypassed, listen on this computer only so nobody on the network can open it.
            let addr = if st_bypass { SocketAddr::from(([127, 0, 0, 1], port)) } else { SocketAddr::from(([0, 0, 0, 0], port)) };
            if st_bypass {
                tracing::warn!("DEV_AUTH_BYPASS is on: sign-in is disabled (local development only)");
            }
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::info!("listening on http://{addr}");
            if let Some(link) = setup {
                println!("\n  Lumaurel is ready. Open this link to set it up:\n\n  {link}\n");
            }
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
            demo::mark_sample(&db).await?;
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
            demo::sample_extras(&db, cfg.today()).await?;
            println!("Added sample trips, recurring bills, renamed merchants and rules.");
        }
        other => anyhow::bail!("Unknown command \"{other}\". Use serve, lambda, migrate or demo-data."),
    }
    Ok(())
}
