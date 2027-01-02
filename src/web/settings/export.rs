//! Settings → Export Data: a spreadsheet of everything, one part of it as CSV, or a backup.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Redirect, Response};
use chrono::Datelike;
use serde::Deserialize;

use crate::export::{self, Range};
use crate::ledger::search::{Params, Search};
use crate::state::AppState;
use crate::util::parse_iso_date;
use crate::web::core::*;

/// What can be downloaded: the address, what it's called, and the file it comes in.
const KINDS: [(&str, &str); 6] = [
    ("spreadsheet", "Everything (Excel)"),
    ("transactions", "Transactions (CSV)"),
    ("balances", "Daily balances (CSV)"),
    ("holdings", "Holdings (CSV)"),
    ("daily_holdings", "Daily holdings (CSV)"),
    ("recurring", "Recurring (CSV)"),
];
const DATES: [(&str, &str); 6] =
    [("all", "All dates"), ("this_month", "This month"), ("last_month", "Last month"), ("this_year", "This year"), ("last_year", "Last year"), ("custom", "Custom")];

#[derive(Template)]
#[template(path = "export.html")]
struct ExportPage {
    l: Layout,
    today: String,
    kinds: [(&'static str, &'static str); 6],
    dates: [(&'static str, &'static str); 6],
    q: Asked,
    problem: Option<&'static str>,
}

#[derive(Deserialize, Default, Clone)]
pub struct Asked {
    #[serde(default)]
    include: String,
    #[serde(default)]
    dates: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    /// Why the last try gave no file.
    #[serde(default)]
    problem: String,
    /// Set by the page, and sent back in a cookie with the file so its button knows it's done.
    #[serde(default)]
    ticket: String,
}

pub async fn export_page(ctx: Ctx, Query(q): Query<Asked>) -> Res {
    let problem = match q.problem.as_str() {
        "order" => Some("From must be before To"),
        "dates" => Some("Check the dates"),
        "none" => Some("Choose a date"),
        "empty" => Some("There's nothing from those dates"),
        _ => None,
    };
    render(ExportPage { l: ctx.layout("Export Data"), today: ctx.today.to_string(), kinds: KINDS, dates: DATES, q, problem })
}

/// GET /settings/export/backup: everything in one file.
pub async fn download_backup(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let body = crate::backup::make(&mut conn, chrono::Utc::now()).await?;
    Ok(file("application/octet-stream", &format!("lumaurel-backup-{}.gz", ctx.today), body))
}

fn file(kind: &str, name: &str, body: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response()
}

/// The days asked for, or what's wrong with them. Dates on their own (no choice beside them) are custom ones.
fn range(q: &Asked, ctx: &Ctx) -> Result<Range, &'static str> {
    if let Some(r) = export::preset(&q.dates, ctx.today) {
        return Ok(r);
    }
    // A link from Transactions has no choice in it, and what that page can't read it passes over.
    let linked = q.dates.is_empty();
    let day = |s: &str| if s.trim().is_empty() { Ok(None) } else { parse_iso_date(s.trim()).map(Some).ok_or("dates").or_else(|e| if linked { Ok(None) } else { Err(e) }) };
    let r = Range { from: day(&q.from)?, to: day(&q.to)? };
    if !linked && r.from.is_none() && r.to.is_none() {
        return Err("none");
    }
    if r.from.zip(r.to).is_some_and(|(a, b)| a > b) { Err("order") } else { Ok(r) }
}

/// GET /settings/export/file?include=…, the page's form.
pub async fn export_file(st: State<AppState>, ctx: Ctx, asked: Query<Asked>, filters: Query<Params>) -> Res {
    let kind = if asked.include.is_empty() { "spreadsheet".to_string() } else { asked.include.clone() };
    export_download(st, ctx, Path(kind), asked, filters).await
}

/// GET /settings/export/{kind}?dates=…&from=…&to=…; transactions take the Transactions page's filters too.
pub async fn export_download(State(st): State<AppState>, ctx: Ctx, Path(kind): Path<String>, Query(q): Query<Asked>, Query(filters): Query<Params>) -> Res {
    if !KINDS.iter().any(|(k, _)| *k == kind) {
        return Err(AppError::NotFound);
    }
    // Back to the page as it was, saying why.
    let refused = |why: &str| {
        let mut p = url::form_urlencoded::Serializer::new(String::new());
        p.append_pair("include", &kind).append_pair("dates", if q.dates.is_empty() { "custom" } else { &q.dates }).append_pair("from", &q.from).append_pair("to", &q.to).append_pair("problem", why);
        Ok(Redirect::to(&format!("/settings/export?{}", p.finish())).into_response())
    };
    let today = ctx.today;
    // Recurring is always as it is today.
    let r = match if kind == "recurring" { Ok(Range::default()) } else { range(&q, &ctx) } {
        Ok(r) => r,
        Err(why) => return refused(why),
    };
    let days = match (r.from, r.to) {
        // What was held on the last day; the first doesn't matter.
        (_, to) if kind == "holdings" => to.unwrap_or(today).to_string(),
        (Some(f), _) if matches!(q.dates.as_str(), "this_year" | "last_year") => f.year().to_string(),
        (Some(f), _) if matches!(q.dates.as_str(), "this_month" | "last_month") => f.format("%Y-%m").to_string(),
        (None, None) => today.to_string(),
        (Some(f), None) => format!("from-{f}"),
        (None, Some(t)) => format!("to-{t}"),
        (Some(f), Some(t)) if f == t => f.to_string(),
        (Some(f), Some(t)) => format!("{f}-to-{t}"),
    };
    let mut conn = st.db.acquire().await?;
    let mut reply = if kind == "spreadsheet" {
        let sheets = export::everything(&mut conn, r, today, ctx.tz).await?;
        if sheets.is_empty() {
            return refused("empty");
        }
        // Making the file is all work and no waiting, so it gets a thread of its own.
        let body = tokio::task::spawn_blocking(move || export::xlsx(&sheets)).await.map_err(|e| anyhow::anyhow!(e.to_string()))?.map_err(|e| anyhow::anyhow!(e.to_string()))?;
        file("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", &format!("lumaurel-{days}.xlsx"), body)
    } else {
        let sheet = match kind.as_str() {
            "transactions" => {
                let mut search = Search::with_children(&mut conn, &filters).await?;
                (search.from, search.to) = (r.from, r.to);
                export::transactions(&mut conn, &search).await?.0
            }
            "balances" => export::daily_balances(&mut conn, r).await?,
            "holdings" => export::holdings(&mut conn, r, today).await?,
            "daily_holdings" => export::daily_holdings(&mut conn, r).await?,
            _ => export::recurring_items(&mut conn, today, ctx.tz).await?,
        };
        if sheet.rows.is_empty() {
            return refused("empty");
        }
        file("text/csv; charset=utf-8", &format!("lumaurel-{}-{days}.csv", kind.replace('_', "-")), export::csv(&sheet)?)
    };
    if !q.ticket.is_empty() && q.ticket.len() <= 20 && q.ticket.chars().all(|c| c.is_ascii_alphanumeric())
        && let Ok(v) = HeaderValue::from_str(&format!("lumaurel_export_{}=1; Path=/settings/export; SameSite=Lax; Max-Age=60{}", q.ticket, if ctx.secure { "; Secure" } else { "" }))
    {
        reply.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(reply)
}
