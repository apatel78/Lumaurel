//! Settings → Export: CSV downloads of the ledger.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use chrono::NaiveDate;
use serde::Deserialize;
use uuid::Uuid;

use crate::web::core::*;
use crate::categorize::payees;
use crate::models::{self};
use crate::providers::quantities;
use crate::state::AppState;
use crate::util::parse_iso_date;
use crate::money;

#[derive(Template)]
#[template(path = "export.html")]
struct ExportPage {
    l: Layout,
    /// Dates the boxes start with: a month back to today.
    from: String,
    to: String,
}

pub async fn export_page(ctx: Ctx) -> Res {
    let from = ctx.today.checked_sub_months(chrono::Months::new(1)).unwrap_or(ctx.today);
    render(ExportPage { l: ctx.layout("Export Data"), from: from.to_string(), to: ctx.today.to_string() })
}

#[derive(Deserialize)]
pub struct RangeQuery {
    from: Option<String>,
    to: Option<String>,
}

/// GET /settings/export/backup: everything in one file.
pub async fn download_backup(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let body = crate::backup::make(&mut conn, chrono::Utc::now()).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"lumaurel-backup-{}.gz\"", ctx.today)),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response())
}

fn dec(c: Option<i64>) -> String {
    c.map(money::to_decimal).unwrap_or_default()
}

pub async fn export_download(State(st): State<AppState>, ctx: Ctx, Path(kind): Path<String>, Query(q): Query<RangeQuery>) -> Res {
    let parse = |s: &Option<String>| -> Result<Option<NaiveDate>, ()> {
        match s.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(None),
            Some(v) => parse_iso_date(v).map(Some).ok_or(()),
        }
    };
    let (Ok(from), Ok(to)) = (parse(&q.from), parse(&q.to)) else { return Ok(ctx.redirect_alert("/settings/export", "Dates are YYYY-MM-DD")) };
    let mut conn = st.db.acquire().await?;
    let mut w = csv::Writer::from_writer(vec![]);
    let mut any = false;
    match kind.as_str() {
        // A split transaction is one row per piece.
        "transactions" => {
            type Row = (Uuid, NaiveDate, String, String, String, String, i64, Option<String>, String, Option<String>, bool, bool, String, Option<String>, String);
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT t.id, t.posted_date, a.institution, coalesce(a.display_name, a.source_name), t.payee_normalized, t.description_raw,
                   coalesce(s.amount_cents, t.amount_cents), c.name, t.kind, coalesce(s.note, t.note), t.pending, s.id IS NOT NULL, t.source, coalesce(t.display_name, al.display_name),
                   array_to_string(ARRAY(SELECT x.name FROM categories x WHERE s.id IS NULL AND x.id = ANY(t.also_category_ids) AND x.id IS DISTINCT FROM t.category_id ORDER BY x.name), ', ')
                 FROM transactions t JOIN accounts a ON a.id = t.account_id AND a.duplicate_of IS NULL
                 LEFT JOIN payee_aliases al ON al.payee_normalized = t.payee_normalized
                 LEFT JOIN transaction_splits s ON s.transaction_id = t.id
                 LEFT JOIN categories c ON c.id = coalesce(s.category_id, t.category_id)
                 WHERE ($1::date IS NULL OR t.posted_date >= $1) AND ($2::date IS NULL OR t.posted_date <= $2)
                 ORDER BY t.posted_date, t.id, s.position",
            )
            .bind(from)
            .bind(to)
            .fetch_all(&mut *conn)
            .await?;
            w.write_record(["Date", "Account", "Institution", "Payee", "Bank description", "Amount", "Category", "Kind", "Note", "Pending", "Split", "Source", "Id", "Also in"])?;
            any |= !rows.is_empty();
            for r in rows {
                w.write_record([
                    r.1.to_string(),
                    text_cell(r.3),
                    text_cell(r.2),
                    text_cell(r.13.unwrap_or_else(|| payees::display(&r.4))),
                    text_cell(r.5),
                    money::to_decimal(r.6),
                    text_cell(r.7.unwrap_or_default()),
                    r.8,
                    text_cell(r.9.unwrap_or_default()),
                    if r.10 { "yes".into() } else { String::new() },
                    if r.11 { "yes".into() } else { String::new() },
                    r.12,
                    r.0.to_string(),
                    text_cell(r.14),
                ])?;
            }
        }
        // As you see them: amount owed shown positive for cards and loans.
        "balances" => {
            let rows: Vec<(NaiveDate, String, String, String, i64, Option<i64>, String)> = sqlx::query_as(
                "SELECT b.as_of_date, coalesce(a.display_name, a.source_name), a.institution, a.account_type, b.balance_cents, b.available_cents, b.source
                 FROM balance_snapshots b JOIN accounts a ON a.id = b.account_id AND a.duplicate_of IS NULL
                 WHERE ($1::date IS NULL OR b.as_of_date >= $1) AND ($2::date IS NULL OR b.as_of_date <= $2)
                 ORDER BY b.as_of_date, a.display_order",
            )
            .bind(from)
            .bind(to)
            .fetch_all(&mut *conn)
            .await?;
            w.write_record(["Date", "Account", "Institution", "Type", "Balance", "Available", "Source"])?;
            any |= !rows.is_empty();
            for r in rows {
                w.write_record([
                    r.0.to_string(),
                    text_cell(r.1),
                    text_cell(r.2),
                    models::type_label(&r.3).to_string(),
                    money::to_decimal(models::display_balance(&r.3, r.4)),
                    dec(r.5),
                    r.6,
                ])?;
            }
        }
        "holdings" => {
            type Row = (NaiveDate, String, String, Option<String>, String, String, rust_decimal::Decimal, Option<i64>, i64, Option<i64>);
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT h.as_of_date, coalesce(a.display_name, a.source_name), a.institution, s.symbol, s.name, s.security_type, h.quantity,
                   h.price_cents, h.market_value_cents, h.cost_basis_cents
                 FROM holding_snapshots h JOIN accounts a ON a.id = h.account_id AND a.duplicate_of IS NULL JOIN securities s ON s.id = h.security_id
                 WHERE ($1::date IS NULL OR h.as_of_date >= $1) AND ($2::date IS NULL OR h.as_of_date <= $2)
                 ORDER BY h.as_of_date, a.display_order, s.symbol NULLS LAST, s.name",
            )
            .bind(from)
            .bind(to)
            .fetch_all(&mut *conn)
            .await?;
            w.write_record(["Date", "Account", "Institution", "Symbol", "Name", "Type", "Shares", "Price", "Value", "Cost basis"])?;
            any |= !rows.is_empty();
            for r in rows {
                w.write_record([
                    r.0.to_string(),
                    text_cell(r.1),
                    text_cell(r.2),
                    text_cell(r.3.unwrap_or_default()),
                    text_cell(r.4),
                    models::security_label(&r.5).to_string(),
                    quantities::format(&r.6),
                    dec(r.7),
                    money::to_decimal(r.8),
                    dec(r.9),
                ])?;
            }
        }
        _ => return Err(AppError::NotFound),
    }
    if !any {
        return Ok(ctx.redirect_alert("/settings/export", "There's nothing to download for those dates"));
    }
    let body = w.into_inner().map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let filename = format!("lumaurel-{kind}-{}.csv", ctx.today);
    Ok((
        [(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\""))],
        body,
    )
        .into_response())
}

/// Text from banks (merchant names, notes) could start with = + - @ and run as a
/// formula when the export is opened in Excel or Sheets; a leading ' keeps it text.
fn text_cell(s: String) -> String {
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s }
}

#[cfg(test)]
mod export_tests {
    #[test]
    fn neutralizes_spreadsheet_formulas() {
        assert_eq!(super::text_cell("=HYPERLINK(\"x\")".into()), "'=HYPERLINK(\"x\")");
        assert_eq!(super::text_cell("@SUM(A1)".into()), "'@SUM(A1)");
        assert_eq!(super::text_cell("Trader Joe's".into()), "Trader Joe's");
    }
}
