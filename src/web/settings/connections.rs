//! Settings → Connections: SimpleFIN and Plaid links, syncs and backfills.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Form, Json};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::web::core::*;
use crate::web::coverage::{self, InstitutionCoverage, Status};
use crate::models::{settings, Account};
use crate::state::AppState;
use crate::sync::policy::{self, backfill_key, Backfill, Trigger};
use crate::sync::{connections, runner::Runner};
use crate::util::pluralize;
use crate::ui;

pub struct ConnView {
    pub id: Uuid,
    pub label: String,
    pub plaid: bool,
    pub sub: String,
    pub messages: Vec<(bool, String)>,
    pub paused: Option<String>,
    pub history: Option<String>,
    pub history_running: bool,
    /// How far back its downloaded history reaches.
    pub history_end: Option<DateTime<Utc>>,
    /// Done, and more than it has could still be loaded.
    pub history_more: bool,
    /// The oldest transaction this link has actually delivered.
    pub oldest: Option<chrono::NaiveDate>,
    /// Why history stops where it does, when the bank sent less than was asked for.
    pub history_note: Option<String>,
    /// Its accounts, grouped by the institution they came from.
    pub institutions: Vec<InstAccounts>,
    pub account_count: usize,
    pub has_duplicates: bool,
}

pub struct InstAccounts {
    pub name: String,
    pub accounts: Vec<AcctLine>,
}

pub struct AcctLine {
    pub name: String,
    /// Set for a hidden copy: a short tag, and what it means.
    pub tag: Option<(&'static str, String)>,
    /// A hidden second copy of another account.
    pub dup: bool,
}

/// What a past sync's note says, short and without "try again in 15 minutes" (which means nothing
/// once the moment has passed). Older runs repeated the same sentence once per connection.
fn reason(text: &str) -> String {
    let mut out: Vec<String> = vec![];
    for s in text.split(". ").map(|s| s.trim().trim_end_matches('.')).filter(|s| !s.is_empty()) {
        let line = if s.starts_with("Try again") {
            continue;
        } else if let Some(rest) = s.strip_prefix("Used ").and_then(|r| r.split(" requests").next()) {
            format!("Daily limit reached ({rest} requests used)")
        } else if s.starts_with("Already up to date") || s.starts_with("Synced less than") {
            "Too soon after the last sync (15-minute wait)".to_string()
        } else {
            s.to_string()
        };
        if !out.contains(&line) {
            out.push(line);
        }
    }
    // Out of requests is the real reason; the short wait adds nothing then.
    if out.iter().any(|l| l.starts_with("Daily limit")) {
        out.retain(|l| !l.starts_with("Too soon"));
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
    /// "Automatic" or "Manual".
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
    connections: Vec<ConnView>,
    /// Every Plaid link, shown together in one card.
    plaid_links: Vec<ConnView>,
    plaid_accounts: usize,
    plaid_has_dups: bool,
    /// All Plaid links together: the least history any of them has, whether one is still downloading, and whether more can be asked for.
    plaid_history: Option<String>,
    plaid_note: Option<String>,
    plaid_running: bool,
    plaid_more: bool,
    plaid_last: String,
    has_simplefin: bool,
    plaid: bool,
    plaid_env: String,
    runs: Vec<RunView>,
    institutions: Vec<InstitutionCoverage>,
    verified: usize,
}

impl ConnectionsPage {
    fn when(&self, t: &Option<DateTime<Utc>>) -> String {
        ui::time_label(*t, self.l.tz)
    }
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

pub async fn connections_page(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let rows: Vec<(Uuid, String, String, Option<DateTime<Utc>>, Value, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT id, provider, label, last_success_at, last_messages, backoff_until FROM connections ORDER BY created_at")
            .fetch_all(&mut *conn)
            .await?;
    let accounts = Account::all(&mut conn).await?;
    let oldest_by_link: std::collections::HashMap<Uuid, chrono::NaiveDate> = sqlx::query_as::<_, (Uuid, chrono::NaiveDate)>(
        "SELECT a.connection_id, min(t.posted_date) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE a.connection_id IS NOT NULL GROUP BY 1",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let mut views = vec![];
    let last_ok: Vec<(String, Option<DateTime<Utc>>)> = rows.iter().map(|r| (r.1.clone(), r.3)).collect();
    for (id, provider, label, last_success, messages, backoff) in rows {
        let mine: Vec<&Account> = accounts.iter().filter(|a| a.connection_id == Some(id)).collect();
        let mut by_inst: Vec<InstAccounts> = vec![];
        for a in &mine {
            let inst = if a.institution.trim().is_empty() { label.clone() } else { a.institution.clone() };
            // A second copy of an account another link already brings in is kept out of sight; say so.
            let shown = match a.duplicate_of.and_then(|d| accounts.iter().find(|x| x.id == d)) {
                Some(main) => AcctLine { name: a.name(), tag: Some(("Duplicate", format!("Hidden so it isn't counted twice. Same account as {}", main.name()))), dup: true },
                None if a.hidden => AcctLine { name: a.name(), tag: Some(("Hidden", "Hidden from your accounts and totals".into())), dup: false },
                None => AcctLine { name: a.name(), tag: None, dup: false },
            };
            match by_inst.iter_mut().find(|g| g.name == inst) {
                Some(g) => g.accounts.push(shown),
                None => by_inst.push(InstAccounts { name: inst, accounts: vec![shown] }),
            }
        }
        by_inst.sort_by_key(|g| g.name.to_lowercase());
        let names = mine.len();
        let backfill: Option<Backfill> = settings::get(&mut conn, &backfill_key(id)).await?.and_then(|v| serde_json::from_value(v).ok());
        let msgs = messages
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| {
                        let code = m["code"].as_str().unwrap_or("");
                        let inst = m["institution"].as_str().map(|i| format!("{i}: ")).unwrap_or_default();
                        (code.starts_with("error"), format!("{inst}{}", m["message"].as_str().unwrap_or("")))
                    })
                    .collect()
            })
            .unwrap_or_default();
        views.push(ConnView {
            id,
            plaid: provider == "plaid",
            sub: format!("{} · Last success {}", pluralize(names as i64, "account"), ui::time_label(last_success, ctx.tz)),
            messages: msgs,
            paused: backoff.filter(|b| *b > Utc::now()).map(|b| ui::time_label(Some(b), ctx.tz)),
            history_running: backfill.as_ref().is_some_and(|b| b.running()),
            history_end: backfill.as_ref().map(|b| b.next_end),
            // Only Plaid can be asked for more than the year already loaded, and only up to two years.
            history_more: provider == "plaid" && backfill.as_ref().is_some_and(|b| !b.running() && b.target_days < PLAID_MAX_YEARS * 365),
            oldest: oldest_by_link.get(&id).copied(),
            history_note: backfill.as_ref().filter(|b| !b.running()).and_then(|b| history_note(provider == "plaid", st.cfg.local_date(b.next_end), oldest_by_link.get(&id).copied())),
            history: backfill.map(|b| history_text(b.running(), oldest_by_link.get(&id).copied(), ctx.today)),
            institutions: by_inst,
            account_count: names,
            has_duplicates: mine.iter().any(|a| a.duplicate_of.is_some()),
            label,
        });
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
                // The daily job and history downloads run on their own; only "Sync now" is you.
                how: if trigger == "manual" { "Manual" } else { "Automatic" },
                result,
                tone,
                // A plain success says nothing but how many new transactions it found.
                detail,
            }
        })
        .collect();
    let institutions = coverage::institutions(&mut conn, ctx.today).await?;
    let verified = institutions.iter().filter(|i| i.status == Status::Verified).count();
    let plaid_last = last_ok.iter().filter(|(p, _)| p == "plaid").filter_map(|(_, t)| *t).max();
    let has_simplefin = views.iter().any(|c| !c.plaid);
    let (plaid_links, connections): (Vec<ConnView>, Vec<ConnView>) = views.into_iter().partition(|c| c.plaid);
    render(ConnectionsPage {
        l: ctx.layout("Connections"),
        institutions,
        verified,
        has_simplefin,
        plaid_accounts: plaid_links.iter().map(|c| c.account_count).sum(),
        plaid_has_dups: plaid_links.iter().any(|c| c.has_duplicates),
        plaid_history: plaid_links
            .iter()
            .filter_map(|c| c.history_end)
            .max()
            .map(|_| history_text(plaid_links.iter().any(|c| c.history_running), plaid_links.iter().filter_map(|c| c.oldest).min(), ctx.today)),
        plaid_note: plaid_links
            .iter()
            .filter_map(|c| c.history_end)
            .max()
            .filter(|_| !plaid_links.iter().any(|c| c.history_running))
            .and_then(|end| history_note(true, st.cfg.local_date(end), plaid_links.iter().filter_map(|c| c.oldest).min())),
        plaid_running: plaid_links.iter().any(|c| c.history_running),
        plaid_more: plaid_links.iter().any(|c| c.history_more),
        plaid_last: ui::time_label(plaid_last, ctx.tz),
        plaid_links,
        connections,
        plaid: st.cfg.plaid_configured(),
        plaid_env: st.cfg.plaid_env.clone(),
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

/// Claims a SimpleFIN setup token, then downloads history.
pub async fn connect_simplefin(State(st): State<AppState>, ctx: Ctx, Form(f): Form<SetupTokenForm>) -> Res {
    let token = f.setup_token.unwrap_or_default();
    if let Err(e) = connections::connect_simplefin(&st.db, &st.cfg, st.http.as_ref(), token.trim()).await {
        return Ok(ctx.redirect_alert("/settings/connections", &e));
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let mut notice = format!("SimpleFIN connected. {} found. Check each institution below", pluralize(result.accounts_seen, "account"));
    if let Some(n) = result.note {
        notice = crate::util::sentences(&[notice, n]);
    }
    Ok(ctx.redirect_notice("/settings/connections", &notice))
}

pub async fn remove_connection(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    match connections::remove(&st.db, &st.cfg, st.http.as_ref(), id).await {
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

/// Fetches older history now (uses the daily request budget). With `years`, asks for that
/// much (up to ten) instead of the default year.
pub async fn backfill(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Form(f): Form<BackfillForm>) -> Res {
    // Asking for more years only makes sense through Plaid (two at most); SimpleFIN has nothing older to give.
    let is_plaid: bool = sqlx::query_scalar("SELECT provider = 'plaid' FROM connections WHERE id = $1").bind(id).fetch_optional(&st.db).await?.unwrap_or(false);
    if let Some(years) = f.years.as_deref().and_then(|y| y.parse::<i64>().ok()).filter(|_| is_plaid) {
        let years = years.clamp(1, PLAID_MAX_YEARS);
        let mut conn = st.db.acquire().await?;
        let ids: Vec<Uuid> = if f.scope.as_deref() == Some("plaid") {
            sqlx::query_scalar("SELECT id FROM connections WHERE provider = 'plaid'").fetch_all(&mut *conn).await?
        } else {
            vec![id]
        };
        for id in ids {
            let key = backfill_key(id);
            if let Some(mut b) = settings::get(&mut conn, &key).await?.and_then(|v| serde_json::from_value::<Backfill>(v).ok()) {
                b.target_days = b.target_days.max(years * 365);
                let b = policy::resume_to_a_year(&b, Utc::now()).unwrap_or(b);
                settings::set(&mut conn, &key, &serde_json::to_value(&b).unwrap_or_default()).await?;
            }
        }
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let mut parts = vec![if result.status == "error" { result.errors.first().cloned().unwrap_or_default() } else { "History download ran".into() }];
    if let Some(n) = result.note {
        parts.push(n);
    }
    Ok(ctx.redirect_notice("/settings/connections", &crate::util::sentences(&parts)))
}

#[derive(Deserialize, Default)]
pub struct LinkTokenBody {
    connection_id: Option<String>,
}

pub async fn plaid_link_token(State(st): State<AppState>, Json(b): Json<LinkTokenBody>) -> Res {
    let id = b.connection_id.as_deref().and_then(|c| Uuid::parse_str(c).ok());
    match connections::create_link_token(&st.db, &st.cfg, st.http.as_ref(), id).await {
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
    if let Err(e) = connections::connect_plaid(&st.db, &st.cfg, st.http.as_ref(), b.public_token.as_deref().unwrap_or(""), &institution).await {
        return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e));
    }
    let result = runner(&st).run(Trigger::Backfill).await?;
    let msg = format!("{institution} connected. {} found. Check it below", pluralize(result.accounts_seen, "account"));
    Ok(with_flash(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), &msg, ctx.secure))
}

pub async fn reconnected(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>) -> Res {
    connections::mark_reconnected(&st.db, id).await?;
    // Fetch now, so accounts just added show up right away.
    let result = runner(&st).run(Trigger::Backfill).await?;
    let msg = format!("Updated. {} found. Check them below", pluralize(result.accounts_seen, "account"));
    Ok(with_flash(Json(json!({ "ok": true, "redirect": "/settings/connections" })).into_response(), &msg, ctx.secure))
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
