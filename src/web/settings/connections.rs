//! Settings → Connections: SimpleFIN and Plaid links, syncs and backfills.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::web::core::*;
use crate::web::coverage;
use super::banks::{self, Bank, Link, Need};
use crate::models::settings;
use crate::providers::plaid_keys;
use crate::state::AppState;
use crate::sync::policy::{self, backfill_key, Backfill, Trigger};
use crate::sync::{connections, runner::{self, RunResult, Runner}};
use crate::util::pluralize;
use crate::ui;

/// SimpleFIN, or every Plaid sign-in together: what belongs to the service rather than to one bank.
pub struct Service {
    pub name: &'static str,
    pub plaid: bool,
    /// The link its forms act on (any of Plaid's: they apply to all of them).
    pub id: Uuid,
    pub sub: String,
    /// How it's colored, and what it says.
    pub messages: Vec<(&'static str, String)>,
    pub paused: Vec<String>,
    /// How far back it has reached.
    pub history: Option<String>,
    pub history_running: bool,
    /// A sync or history download is fetching it right now (a live claim).
    pub syncing: bool,
    /// Done, and more than it has could still be loaded.
    pub history_more: bool,
    /// Why history stops where it does, when the banks sent less than was asked for.
    pub history_note: Option<String>,
    pub banks: usize,
}

/// What a past sync's note says, short and without "try again in 15 minutes" (which means nothing
/// once the moment has passed). Older runs repeated the same sentence once per connection.
/// "SimpleFIN didn't answer", or how runs before that wording put it.
fn no_answer(why: &str) -> bool {
    let why = why.trim_end_matches('.');
    why.starts_with("Could not reach ") || why.ends_with(" didn't answer") || why.ends_with(" couldn't be reached")
}

fn reason(text: &str) -> String {
    let mut out: Vec<String> = vec![];
    for s in text.split(". ").map(|s| s.trim().trim_end_matches('.')).filter(|s| !s.is_empty()) {
        let line = if s.starts_with("Try again") {
            continue;
        } else if let Some(rest) = s.strip_prefix("Used ").and_then(|r| r.split(" requests").next()) {
            // "Used 16 of 16 SimpleFIN requests…" names its source; older runs didn't.
            match rest.rsplit_once(' ').filter(|(_, src)| src.parse::<i64>().is_err()) {
                Some((count, src)) => format!("{src} daily limit reached ({count} requests used)"),
                None => format!("Daily limit reached ({rest} requests used)"),
            }
        } else if let Some(src) = s.strip_suffix(" is already up to date") {
            format!("Too soon after the last {src} sync")
        } else if s.starts_with("Already up to date") || s.starts_with("Synced less than") {
            "Too soon after the last sync (15-minute wait)".to_string()
        } else {
            s.to_string()
        };
        if !out.contains(&line) {
            out.push(line);
        }
    }
    // Out of requests is the real reason; the short wait adds nothing then (old runs didn't name the source).
    if out.iter().any(|l| l.starts_with("Daily limit")) {
        out.retain(|l| l != "Too soon after the last sync (15-minute wait)");
    }
    out.join(". ")
}

fn run_day(date: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    ui::day_label(date, today)
}

pub struct RunView {
    /// "Today", "Yesterday" or a date; and the time.
    pub day: String,
    pub time: String,
    /// "Automatic sync", "Manual sync", "History download" or "New connection".
    pub how: &'static str,
    pub result: &'static str,
    /// The pill's colour: ok, warn, danger or muted.
    pub tone: &'static str,
    pub detail: String,
}

#[derive(Template)]
#[template(path = "connections.html")]
struct ConnectionsPage {
    l: Layout,
    banks: Vec<Bank>,
    /// Services that didn't answer, which needs nothing from you.
    unanswered: Option<String>,
    /// Banks that sync, and how many of those are fine.
    synced: usize,
    current: usize,
    services: Vec<Service>,
    has_simplefin: bool,
    /// SimpleFIN stopped accepting the saved access: only a new setup token helps.
    simplefin_ended: bool,
    simplefin_empty: bool,
    /// "Chase, Fidelity": already linked through Plaid.
    plaid_names: String,
    /// Plaid's keys are set up.
    plaid: bool,
    /// They were pasted on this page, so they can be changed here.
    plaid_saved: bool,
    /// Demo mode's bank is pretend, so there's nothing to set up.
    pretend: bool,
    /// What to add to Plaid's list of allowed addresses.
    plaid_address: String,
    /// Plaid takes that address (it has to be https).
    plaid_address_ok: bool,
    /// "Add a bank" is open.
    adding: bool,
    runs: Vec<RunView>,
}

impl ConnectionsPage {
    fn short(&self, d: &chrono::NaiveDate) -> String {
        ui::short_date(*d, self.l.today)
    }
}

/// Plaid reaches back two years at most; SimpleFIN passes along about three months for most banks, so asking for
/// more only spends requests.
const PLAID_MAX_YEARS: i64 = 2;

/// What a history download did: the oldest transaction that actually came back.
fn history_text(running: bool, oldest: Option<chrono::NaiveDate>, today: chrono::NaiveDate) -> String {
    if running {
        return "Downloading history…".to_string();
    }
    match oldest {
        Some(o) => format!("Oldest transaction received: {}", ui::short_date(o, today)),
        None => "No transactions received".to_string(),
    }
}

/// Set when what arrived stops well short of what was asked for.
fn history_note(plaid: bool, asked: chrono::NaiveDate, oldest: Option<chrono::NaiveDate>) -> Option<String> {
    let short = oldest.is_none_or(|o| o > asked + chrono::Duration::days(60));
    short.then(|| {
        if plaid {
            "Your banks sent nothing older than this, so there is nothing more to load.".to_string()
        } else {
            "SimpleFIN only passes along about 3 months of history for most banks, so older transactions can't be loaded through it. Link the account through Plaid to get a full year or more.".to_string()
        }
    })
}

/// The day a finished download was meant to reach. Its last window can start earlier than that.
fn asked_for(b: &Backfill, st: &AppState) -> chrono::NaiveDate {
    st.cfg.local_date(b.next_end.max(b.started_at - chrono::Duration::days(b.target_days)))
}

/// One service's card line: its links' history together (the least any of them has, whether one is still downloading,
/// and whether more can be asked for), and what they say that isn't about one bank in the list.
async fn service(conn: &mut sqlx::PgConnection, st: &AppState, ctx: &Ctx, links: Vec<&Link>, banks: &[Bank], syncing: &std::collections::HashSet<Uuid>) -> sqlx::Result<Option<Service>> {
    let Some(first) = links.first() else { return Ok(None) };
    let plaid = first.plaid;
    let ids: Vec<Uuid> = links.iter().map(|l| l.id).collect();
    let oldest: Option<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT min(t.posted_date) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE a.connection_id = ANY($1) AND t.merged_from IS NULL",
    )
    .bind(&ids)
    .fetch_one(&mut *conn)
    .await?;
    let mut downloads: Vec<Backfill> = vec![];
    for id in &ids {
        downloads.extend(settings::get(&mut *conn, &backfill_key(*id)).await?.and_then(|v| serde_json::from_value(v).ok()));
    }
    let running = downloads.iter().any(Backfill::running);
    let count = banks.iter().filter(|b| if plaid { !b.plaid.is_empty() } else { b.simplefin }).count();
    let note = downloads.iter().map(|b| asked_for(b, st)).max().filter(|_| !running && count > 0).and_then(|asked| history_note(plaid, asked, oldest));
    let last = links.iter().filter_map(|l| l.last_success).max();
    let listed = |n: &str| banks.iter().any(|b| crate::sync::dedupe::same_institution(&b.name, n));
    Ok(Some(Service {
        name: first.service(),
        plaid,
        id: first.id,
        sub: format!("{} · Last synced {}", pluralize(count as i64, "bank"), ui::within(ui::time_label(last, ctx.tz))),
        // A Plaid link's messages are on its bank's row.
        messages: links
            .iter()
            .filter(|l| !l.plaid)
            .flat_map(|l| &l.messages)
            .filter(|m| m.code != "error.auth" && !m.institution.as_deref().is_some_and(listed))
            .map(|m| (if m.no_answer() { "muted" } else if m.code.starts_with("error") { "danger" } else { "warn" }, m.institution.as_deref().map(|i| format!("{i}: ")).unwrap_or_default() + &banks::plain(&m.text, m.institution.as_deref())))
            .collect(),
        paused: links
            .iter()
            .filter_map(|l| {
                let until = ui::within(ui::time_label(Some(l.paused_until.filter(|p| *p > Utc::now())?), ctx.tz));
                Some(format!("{} asked us to slow down, so syncing is paused until {until}", if l.plaid { format!("Plaid ({})", l.name) } else { l.name.clone() }))
            })
            .collect(),
        history: (!downloads.is_empty() && count > 0).then(|| if running && !ids.iter().any(|i| syncing.contains(i)) { "More history comes with the next sync".into() } else { history_text(running, oldest, ctx.today) }),
        history_running: running,
        syncing: ids.iter().any(|i| syncing.contains(i)),
        // Only Plaid can be asked for more than the year already loaded, and only up to two years; and not when the
        // banks already sent less than was asked for (there is nothing older to load).
        history_more: plaid && note.is_none() && downloads.iter().any(|b| !b.running() && b.target_days < PLAID_MAX_YEARS * 365),
        history_note: note,
        banks: count,
    }))
}

#[derive(Deserialize, Default)]
pub struct PageQuery {
    add: Option<String>,
}

pub async fn connections_page(State(st): State<AppState>, ctx: Ctx, Query(q): Query<PageQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    let links = banks::links(&mut conn).await?;
    let watched = coverage::load_watched(&mut conn).await?;
    let facts = coverage::load(&mut conn).await?;
    let syncing = runner::syncing_connections(&mut conn).await?.into_iter().collect();
    let banks = banks::build(&links, facts, &watched, ctx.today, Utc::now(), ctx.tz);
    let mut services = vec![];
    for plaid in [false, true] {
        services.extend(service(&mut conn, &st, &ctx, links.iter().filter(|l| l.plaid == plaid).collect(), &banks, &syncing).await?);
    }
    let runs: Vec<(DateTime<Utc>, String, String, Option<String>, Value, i32)> =
        sqlx::query_as("SELECT started_at, trigger, status, note, errors_list, txns_added FROM sync_runs ORDER BY started_at DESC LIMIT 10")
            .fetch_all(&mut *conn)
            .await?;
    let runs = runs
        .into_iter()
        .map(|(t, trigger, status, note, errors, added)| {
            let mut parts: Vec<String> = errors.as_array().map(|a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect()).unwrap_or_default();
            if let Some(n) = note.filter(|n| !n.is_empty()) {
                parts.push(n);
            }
            let local = t.with_timezone(&ctx.tz);
            let day = run_day(local.date_naive(), ctx.today);
            let (result, tone) = match status.as_str() {
                "ok" => ("Synced", "ok"),
                "partial" => ("Partly synced", "warn"),
                "skipped" => ("Skipped", "muted"),
                "running" => ("Running", "muted"),
                // It's asked again without you, so it doesn't look like something broke.
                _ if !parts.is_empty() && parts.iter().all(|p| no_answer(p)) => ("No answer", "warn"),
                _ => ("Failed", "danger"),
            };
            // Every run says what it found, in the same place.
            let new_text = match added {
                0 => "Nothing new".to_string(),
                n => format!("{n} new transaction{}", if n == 1 { "" } else { "s" }),
            };
            // The left side says what happened: the cause (if any) and the count.
            // Runs that went through always give a count; skipped or failed ones only when they found some.
            let why = if status == "ok" { String::new() } else { reason(&crate::util::sentences(&parts)) };
            let show_count = matches!(status.as_str(), "ok" | "partial") || added > 0;
            let detail = match (why.is_empty(), show_count) {
                (false, true) => format!("{why} · {new_text}"),
                (false, false) => why,
                (true, true) => new_text,
                (true, false) => String::new(),
            };
            RunView {
                day,
                time: local.format("%-l:%M %p").to_string(),
                // "Sync now", a history download or a new connection is you; the daily job runs on its own.
                how: Trigger::label(&trigger),
                result,
                tone,
                // A plain success says nothing but how many new transactions it found.
                detail,
            }
        })
        .collect();
    let simplefin = links.iter().find(|l| !l.plaid);
    let plaid_cfg = plaid_keys::with_saved(&st.db, &st.cfg).await;
    let mut names: Vec<&str> = links.iter().filter(|l| l.plaid).map(|l| l.name.as_str()).collect();
    names.dedup();
    let follows = |b: &&Bank| !b.by_hand;
    render(ConnectionsPage {
        l: ctx.layout("Connections"),
        unanswered: banks::unanswered(&links, Utc::now(), ctx.tz),
        synced: banks.iter().filter(follows).count(),
        current: banks.iter().filter(follows).filter(|b| b.tone == "ok").count(),
        has_simplefin: simplefin.is_some(),
        simplefin_ended: simplefin.is_some_and(Link::refused),
        simplefin_empty: simplefin.is_some_and(|l| l.last_success.is_some()) && !banks.iter().any(|b| b.simplefin),
        plaid_names: names.join(", "),
        plaid: plaid_cfg.plaid_configured(),
        plaid_saved: plaid_cfg.plaid_keys_saved,
        pretend: st.http.pretend(),
        plaid_address: plaid_keys::address(&st.cfg),
        plaid_address_ok: st.cfg.secure_cookies(),
        adding: q.add.is_some() || (links.is_empty() && banks.iter().all(|b| b.by_hand)),
        banks,
        services,
        runs,
    })
}

#[derive(Deserialize)]
pub struct SetupTokenForm {
    setup_token: Option<String>,
}

fn runner(st: &AppState) -> Runner {
    Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone())
}

/// Runs in a task of its own, so a visitor who leaves the page mid-way doesn't cut it off: claiming a
/// one-time SimpleFIN token or exchanging a Plaid token, then the first download, always finish
/// together (otherwise the token is spent, or a Plaid item made, with nothing to show for it).
async fn own_task<T: Send + 'static>(work: impl std::future::Future<Output = T> + Send + 'static) -> Res<T> {
    tokio::spawn(work).await.map_err(|e| anyhow::anyhow!("Connecting stopped unexpectedly: {e}").into())
}

/// Connects `connect`'s source, then downloads its history (that connection only: others spend nothing).
async fn connect_and_download(
    st: &AppState,
    connect: impl std::future::Future<Output = Result<Uuid, String>> + Send + 'static,
) -> Res<Result<RunResult, String>> {
    let run = runner(st);
    let done = own_task(async move {
        let id = match connect.await {
            Ok(id) => id,
            Err(e) => return Ok(Err(e)),
        };
        run.run_only(Trigger::Connect, Some(&[id])).await.map(Ok)
    })
    .await?;
    Ok(done?)
}

const NONE_SHARED: &str = "Press Add accounts next to it to choose some";

/// What connecting says once the first download has run, and whether it's an alert: the link can be
/// saved while its download failed or never ran, and "0 accounts found" alone would hide that.
fn connect_message(connected: &str, check: &str, empty: &str, r: &RunResult) -> (bool, String) {
    let note = r.note.clone().unwrap_or_default();
    let parts = match r.status.as_str() {
        "error" => {
            let mut parts = vec![format!("{connected}, but its accounts couldn't be downloaded")];
            parts.extend(r.errors.iter().cloned());
            parts.push(note);
            parts.push("Press Sync now to try again".into());
            return (true, crate::util::sentences(&parts));
        }
        "skipped" if r.sources.iter().any(|s| s.status == "busy") => {
            return (true, crate::util::sentences(&[connected.to_string(), "Another sync is running, so nothing was downloaded yet. Press Sync now once it's done".into()]));
        }
        "skipped" => return (true, crate::util::sentences(&[format!("{connected}, but nothing was downloaded yet"), note])),
        _ if r.accounts_seen == 0 => vec![format!("{connected}, but no accounts came with it"), empty.to_string(), note],
        _ => vec![format!("{connected}. {} found. {check}", pluralize(r.accounts_seen, "account")), note],
    };
    (false, crate::util::sentences(&parts))
}

/// Claims a SimpleFIN setup token (however it was wrapped when copied), then downloads history.
pub async fn connect_simplefin(State(st): State<AppState>, ctx: Ctx, Form(f): Form<SetupTokenForm>) -> Res {
    let token = f.setup_token.unwrap_or_default().split_whitespace().collect::<String>();
    let s = st.clone();
    let result = match connect_and_download(&st, async move { connections::connect_simplefin(&s.db, &s.cfg, s.http.as_ref(), &token).await }).await? {
        Ok(r) => r,
        Err(e) => return Ok(ctx.redirect_alert("/settings/connections", &e)),
    };
    let (alert, text) = connect_message("SimpleFIN connected", "Check each bank below", "Add your banks on SimpleFIN's website, then press Sync now", &result);
    Ok(if alert { ctx.redirect_alert("/settings/connections", &text) } else { ctx.redirect_notice("/settings/connections", &text) })
}

pub async fn remove_connection(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    match connections::remove(&st.db, plaid_keys::with_saved(&st.db, &st.cfg).await.as_ref(), st.http.as_ref(), id).await {
        Ok(()) => Ok(ctx.redirect_notice("/settings/connections", "Connection removed. Its accounts and history are kept")),
        Err(e) => Ok(ctx.redirect_alert("/settings/connections", &e)),
    }
}

#[derive(Deserialize, Default)]
pub struct BackfillForm {
    years: Option<String>,
    /// "plaid": apply to every Plaid link (they share one card).
    scope: Option<String>,
}

/// Fetches older history now for this connection only (uses its own request budget; other sources
/// are left alone). With `years`, asks for that much (up to ten) instead of the default year.
pub async fn backfill(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<BackfillForm>) -> Res {
    // Asking for more years only makes sense through Plaid (two at most); SimpleFIN has nothing older to give.
    let is_plaid: bool = sqlx::query_scalar("SELECT provider = 'plaid' FROM connections WHERE id = $1").bind(id).fetch_optional(&st.db).await?.unwrap_or(false);
    // The Plaid card stands for every Plaid link.
    let ids: Vec<Uuid> = if is_plaid && f.scope.as_deref() == Some("plaid") {
        sqlx::query_scalar("SELECT id FROM connections WHERE provider = 'plaid' ORDER BY created_at").fetch_all(&st.db).await?
    } else {
        vec![id]
    };
    if let Some(years) = f.years.as_deref().and_then(|y| y.parse::<i64>().ok()).filter(|_| is_plaid) {
        let years = years.clamp(1, PLAID_MAX_YEARS);
        let mut conn = st.db.begin().await?;
        for &id in &ids {
            let key = backfill_key(id);
            // A sync saving its progress right now goes first, so neither overwrites the other.
            sqlx::query("SELECT 1 FROM app_settings WHERE key = $1 FOR UPDATE").bind(&key).execute(&mut *conn).await?;
            if let Some(mut b) = settings::get(&mut conn, &key).await?.and_then(|v| serde_json::from_value::<Backfill>(v).ok()) {
                b.target_days = b.target_days.max(years * 365);
                let b = policy::resume_to_a_year(&b, Utc::now()).unwrap_or(b);
                settings::set(&mut conn, &key, &serde_json::to_value(&b).unwrap_or_default()).await?;
            }
        }
        conn.commit().await?;
    }
    let downloading: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sync_runs WHERE status = 'running' AND trigger IN ('backfill', 'connect', 'reconnect') AND started_at > now() - make_interval(mins => $1))",
    )
    .bind(policy::LOCK_STALE_MIN as i32)
    .fetch_one(&st.db)
    .await?;
    let result = runner(&st).run_detached(Trigger::Backfill, Some(ids)).await?;
    let (alert, text) = backfill_message(&result, downloading);
    Ok(if alert { ctx.redirect_alert("/settings/connections", &text) } else { ctx.redirect_notice("/settings/connections", &text) })
}

/// What "Download now" says, and whether it's an alert. `downloading`: a history download was already going.
fn backfill_message(r: &RunResult, downloading: bool) -> (bool, String) {
    let busy = r.sources.iter().any(|s| s.status == "busy");
    let note = r.note.clone().unwrap_or_default();
    match r.status.as_str() {
        "skipped" if busy && !downloading => {
            (false, "A sync is running right now, so older history comes after it. Press Download now once it's done, or leave it to the next daily sync".into())
        }
        "skipped" if busy => (false, "History download is already running. It carries on by itself; check back in a minute".into()),
        "skipped" => (true, crate::util::sentences(&["History download didn't run".to_string(), note])),
        "error" | "partial" => {
            let mut parts = r.errors.clone();
            if r.status == "partial" {
                parts.insert(0, "History download ran for some connections".into());
            }
            parts.push(note);
            (true, crate::util::sentences(&parts))
        }
        _ => (false, crate::util::sentences(&["History download ran".to_string(), note])),
    }
}

#[derive(Deserialize)]
pub struct PlaidKeysForm {
    client_id: Option<String>,
    secret: Option<String>,
}

const ADD_BANK: &str = "/settings/connections?add=1";

/// Saves Plaid's keys, once Plaid has accepted them.
pub async fn save_plaid_keys(State(st): State<AppState>, ctx: Ctx, Form(f): Form<PlaidKeysForm>) -> Res {
    // Demo mode's database is locked with a key anyone can read, so nothing real may be saved there.
    if st.http.pretend() {
        return Ok(ctx.redirect_alert(ADD_BANK, "Turn off demo mode to set up Plaid"));
    }
    let clip = |s: Option<String>| s.unwrap_or_default().trim().chars().take(200).collect::<String>();
    Ok(match plaid_keys::save(&st.db, &st.cfg, st.http.as_ref(), &clip(f.client_id), &clip(f.secret)).await {
        Ok(said) => ctx.redirect_notice(ADD_BANK, &said),
        Err(e) => ctx.redirect_alert(ADD_BANK, &e),
    })
}

pub async fn remove_plaid_keys(State(st): State<AppState>, ctx: Ctx) -> Res {
    Ok(match plaid_keys::remove(&st.db).await {
        Ok(()) => ctx.redirect_notice(ADD_BANK, "Plaid's keys removed"),
        Err(e) => ctx.redirect_alert(ADD_BANK, &e),
    })
}

#[derive(Deserialize, Default)]
pub struct LinkTokenBody {
    connection_id: Option<String>,
}

pub async fn plaid_link_token(State(st): State<AppState>, Json(b): Json<LinkTokenBody>) -> Res {
    let id = b.connection_id.as_deref().and_then(|c| Uuid::parse_str(c).ok());
    match connections::create_link_token(&st.db, plaid_keys::with_saved(&st.db, &st.cfg).await.as_ref(), st.http.as_ref(), id).await {
        Ok(t) => Ok(Json(json!({ "linkToken": t })).into_response()),
        Err(e) => Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e)),
    }
}

#[derive(Deserialize)]
pub struct ExchangeBody {
    public_token: Option<String>,
    institution: Option<String>,
}

pub async fn plaid_exchange(State(st): State<AppState>, ctx: Ctx, Json(b): Json<ExchangeBody>) -> Res {
    let institution: String =
        b.institution.map(|i| i.trim().chars().take(80).collect::<String>()).filter(|i| !i.is_empty()).unwrap_or_else(|| "Plaid institution".into());
    let (s, public_token, inst) = (st.clone(), b.public_token.unwrap_or_default(), institution.clone());
    // Only the new link: SimpleFIN and other Plaid links spend nothing.
    let result = match connect_and_download(&st, async move { connections::connect_plaid(&s.db, plaid_keys::with_saved(&s.db, &s.cfg).await.as_ref(), s.http.as_ref(), &public_token, &inst).await }).await? {
        Ok(r) => r,
        Err(e) => return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e)),
    };
    let (alert, msg) = connect_message(&format!("{institution} connected"), "Check it below", NONE_SHARED, &result);
    Ok(with_flash_kind(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), &msg, alert, ctx.secure))
}

pub async fn reconnected(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    connections::mark_reconnected(&st.db, id).await?;
    // Fetch this link now, so accounts just added show up right away.
    let result = runner(&st).run_detached(Trigger::Reconnect, Some(vec![id])).await?;
    let (alert, msg) = connect_message("Updated", "Check them below", NONE_SHARED, &result);
    Ok(with_flash_kind(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), &msg, alert, ctx.secure))
}

#[derive(Template)]
#[template(path = "plaid_oauth.html")]
struct PlaidOauthPage {
    l: Layout,
}

/// Plaid sends you back here after signing in on a bank's own site.
pub async fn plaid_oauth(ctx: Ctx) -> Res {
    render(PlaidOauthPage { l: ctx.layout("Plaid") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_skipped_sync_says_why_once_and_leaves_out_stale_retry_times() {
        let old = "Used 16 of 16 requests in the last 24 hours. Try again later. Already up to date. Try again in 15 minutes";
        assert_eq!(reason(old), "Daily limit reached (16 of 16 requests used)");
        let repeated = "Synced less than 15 minutes ago. Try again in 9 minutes. Synced less than 15 minutes ago. Try again in 9 minutes";
        assert_eq!(reason(repeated), "Too soon after the last sync (15-minute wait)");
        assert_eq!(reason("2 accounts seen through two sources now count once (see Accounts → hidden)"), "2 accounts seen through two sources now count once (see Accounts → hidden)");
        assert_eq!(reason(""), "");
        // Newer runs name the source that waited, so a cooling-down SimpleFIN doesn't read as Plaid not syncing.
        let named = "Used 16 of 16 SimpleFIN requests in the last 24 hours. Try again in 4 hours. Plaid is already up to date. Try again in 1 minute";
        assert_eq!(reason(named), "SimpleFIN daily limit reached (16 of 16 requests used). Too soon after the last Plaid sync");
        assert_eq!(reason("SimpleFIN is already up to date. Try again in 9 minutes"), "Too soon after the last SimpleFIN sync");
    }

    #[test]
    fn a_service_that_did_not_answer_is_told_apart_from_a_failure() {
        for why in ["SimpleFIN didn't answer", "Plaid (Finch): Plaid couldn't be reached.", "Could not reach SimpleFIN: timed out"] {
            assert!(no_answer(why), "{why}");
        }
        assert!(!no_answer("SimpleFIN rejected the saved access") && !no_answer("Something went wrong here"));
    }

    #[test]
    fn days_read_naturally_however_long_ago() {
        let today = d("2026-12-20");
        assert_eq!(run_day(d("2026-12-20"), today), "Today");
        assert_eq!(run_day(d("2026-12-19"), today), "Yesterday");
        assert_eq!(run_day(d("2026-12-18"), today), "Friday");
        assert_eq!(run_day(d("2026-12-14"), today), "Monday");
        assert_eq!(run_day(d("2026-12-13"), today), "Dec 13");
        assert_eq!(run_day(d("2026-11-21"), today), "Nov 21");
        assert_eq!(run_day(d("2025-07-20"), today), "Jul 20, 2025");
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    fn d(y: i32, m: u32, day: u32) -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }
    #[test]
    fn says_what_was_received_not_just_what_was_asked() {
        let today = d(2026, 12, 21);
        assert_eq!(history_text(false, Some(d(2026, 9, 21)), today), "Oldest transaction received: Sep 21");
        assert_eq!(history_text(false, Some(d(2025, 10, 6)), today), "Oldest transaction received: Oct 6, 2025");
        assert_eq!(history_text(false, None, today), "No transactions received");
        assert!(history_text(true, Some(d(2026, 9, 21)), today).starts_with("Downloading history"));
    }
    #[test]
    fn a_note_appears_only_when_the_bank_sent_much_less() {
        let asked = d(2025, 9, 28);
        assert!(history_note(false, asked, Some(d(2026, 9, 21))).unwrap().contains("Plaid"));
        assert!(history_note(true, asked, Some(d(2026, 9, 21))).unwrap().contains("nothing older"));
        assert!(history_note(false, asked, None).is_some());
        // Within two months of what was asked: it got what it could.
        assert!(history_note(false, asked, Some(d(2025, 10, 6))).is_none());
    }
}
