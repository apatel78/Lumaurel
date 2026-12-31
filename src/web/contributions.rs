//! What went into your 401(k)s, IRAs and HSAs for a tax year.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::Json;
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use super::core::*;
use crate::contributions::{self as contrib, Family, Plan, Prefs};
use crate::money;
use crate::state::AppState;
use crate::util::typed_name;

#[derive(Deserialize)]
pub struct Asked {
    kind: Family,
    year: Option<i32>,
}

/// GET /api/v1/contributions?kind=ira|hsa|k401&year=
pub async fn show(State(st): State<AppState>, ctx: Ctx, Query(q): Query<Asked>) -> Res {
    let mut conn = st.db.acquire().await?;
    let limits = contrib::limits(&mut conn, st.http.as_ref(), chrono::Utc::now()).await?;
    let prefs = Prefs::load(&mut conn).await?;
    let years = contrib::years(&mut conn, q.kind, ctx.today).await?;
    let now = ctx.today.year();
    let year = q.year.filter(|y| years.contains(y)).unwrap_or(now);
    let y = contrib::year(&mut conn, q.kind, year, ctx.today, &limits, &prefs).await?;
    // Until the deadline, what still fits in the year before.
    let before = if year == now && ctx.today <= q.kind.deadline(now - 1) {
        let b = contrib::year(&mut conn, q.kind, now - 1, ctx.today, &limits, &prefs).await?;
        b.limit_cents.map(|l| json!({ "year": b.year, "left_cents": l - b.total_cents, "at_least": b.at_least, "deadline": b.deadline })).filter(|b| b["left_cents"].as_i64() > Some(0))
    } else {
        None
    };
    // What the calculator starts from: this year's total, whichever year is shown.
    let calc = if q.kind == Family::K401 {
        let so_far = if year == now { json!({ "cents": y.total_cents, "sure": sure(&y) }) } else {
            let n = contrib::year(&mut conn, q.kind, now, ctx.today, &limits, &prefs).await?;
            json!({ "cents": n.total_cents, "sure": sure(&n) })
        };
        json!({ "plan": prefs.plan, "so_far": so_far, "years": [contrib::k401_limit(&limits, &prefs, now), contrib::k401_limit(&limits, &prefs, now + 1)] })
    } else {
        serde_json::Value::Null
    };
    // An IRA isn't offered in the 401(k)'s settings, nor a 401(k) in the IRAs'.
    let mut accounts = contrib::accounts(&mut conn, q.kind).await?;
    if q.kind != Family::Hsa {
        let other = contrib::accounts(&mut conn, if q.kind == Family::Ira { Family::K401 } else { Family::Ira }).await?;
        accounts.retain(|a| a.kind != "other" || !other.iter().any(|o| o.id == a.id && o.kind != "other"));
    }
    let own = prefs.years.get(&year).cloned().unwrap_or_default();
    Ok(Json(json!({ "today": ctx.today, "years": years, "y": y, "before": before, "accounts": accounts, "birth_year": prefs.birth_year, "own": own, "calc": calc })).into_response())
}

/// Nothing is missing from the year's total, and it's all your own money.
fn sure(y: &contrib::Year) -> bool {
    !y.lines.is_empty() && !y.at_least && !y.lines.iter().any(|l| l.whose)
}

#[derive(Deserialize)]
pub struct Settings {
    kind: Family,
    year: i32,
    #[serde(default)]
    birth_year: String,
    #[serde(default)]
    family: bool,
    /// Empty: the usual limit.
    #[serde(default)]
    limit: String,
    #[serde(default)]
    roth_limit: String,
    /// The accounts whose kind changed.
    #[serde(default)]
    accounts: HashMap<Uuid, String>,
}

/// Dollars above 0 up to a million, or None when left empty.
fn amount(s: &str) -> Result<Option<i64>, ()> {
    if s.trim().is_empty() {
        return Ok(None);
    }
    money::parse_dollars(s).ok().filter(|c| (0..=100_000_000).contains(c)).map(Some).ok_or(())
}

/// POST /api/v1/contributions/settings
pub async fn save_settings(State(st): State<AppState>, ctx: Ctx, Json(b): Json<Settings>) -> Res {
    let refuse = |why: &str| Ok(ctx.redirect_alert("/investments", why));
    let now = ctx.today.year();
    let birth_year = match b.birth_year.trim() {
        "" => None,
        s => match s.parse::<i32>() {
            Ok(y) if (now - 120..=now).contains(&y) => Some(y),
            _ => return refuse("Enter the year you were born, like 1990"),
        },
    };
    let (Ok(limit), Ok(roth)) = (amount(&b.limit), amount(&b.roth_limit)) else { return refuse("Enter each limit as an amount, like 7,500") };
    if !(now - 21..=now + 1).contains(&b.year) {
        return refuse("Pick a year");
    }
    if !b.accounts.values().all(|k| b.kind.kinds().contains(&k.as_str())) {
        return refuse("Pick what each account is");
    }
    let mut tx = st.db.begin().await?;
    // Two saves at once don't lose each other's.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('contributions'))").execute(&mut *tx).await?;
    let mut prefs = Prefs::load(&mut tx).await?;
    prefs.birth_year = birth_year;
    let was_family = prefs.family(b.year);
    let y = prefs.years.entry(b.year).or_default();
    match b.kind {
        Family::Ira => (y.ira_cents, y.roth_cents) = (limit, roth),
        Family::Hsa => {
            y.hsa_cents = limit;
            if was_family != b.family {
                y.hsa_family = Some(b.family);
            }
        }
        Family::K401 => y.k401_cents = limit,
    }
    prefs.save(&mut tx).await?;
    for (id, kind) in &b.accounts {
        // On its other copies too, so there's one answer whichever is shown.
        sqlx::query("UPDATE accounts SET tax_kind = $2 WHERE account_type = $3 AND (id = $1 OR duplicate_of = $1)").bind(id).bind(kind).bind(b.kind.account_type()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(ctx.redirect_notice("/investments", "Saved"))
}

#[derive(Deserialize)]
pub struct Total {
    /// The one being changed.
    id: Option<i64>,
    /// None: an account that isn't linked, by name.
    account_id: Option<Uuid>,
    #[serde(default)]
    name: String,
    kind: String,
    year: i32,
    amount: String,
    /// What your employer put into a 401(k) besides. Empty: not said.
    #[serde(default)]
    employer: String,
    as_of: NaiveDate,
}

/// POST /api/v1/contributions/totals: what an account had taken for a year, as of a day.
pub async fn save_total(State(st): State<AppState>, ctx: Ctx, Json(b): Json<Total>) -> Res {
    let refuse = |why: &str| Ok(ctx.redirect_alert("/investments", why));
    let Ok(Some(cents)) = amount(&b.amount) else { return refuse("Enter how much went in, like 3,000 (0 if nothing)") };
    let Ok(employer) = amount(&b.employer) else { return refuse("Enter what your employer put in as an amount, like 1,500") };
    let employer = employer.filter(|_| b.kind == "k401");
    let family = match b.kind.as_str() {
        "hsa" => Family::Hsa,
        "k401" => Family::K401,
        _ => Family::Ira,
    };
    if !["roth", "traditional", "hsa", "k401"].contains(&b.kind.as_str()) {
        return refuse("Pick what kind of account it is");
    }
    if !(ctx.today.year() - 21..=ctx.today.year()).contains(&b.year) {
        return refuse("Pick a year");
    }
    // The day before the year starts says nothing went in earlier than what's here.
    if b.as_of > ctx.today || b.as_of.year() < b.year {
        return refuse(&format!("Pick a day in {} or after, up to today", b.year));
    }
    let mut tx = st.db.begin().await?;
    let name: String = match b.account_id {
        Some(id) => {
            let found: Option<String> = sqlx::query_scalar("SELECT left(coalesce(display_name, source_name), 100) FROM accounts WHERE id = $1 AND account_type = $2").bind(id).bind(family.account_type()).fetch_optional(&mut *tx).await?;
            match found {
                Some(n) => n,
                None => return refuse("That account no longer exists"),
            }
        }
        None => typed_name(&b.name).chars().take(100).collect(),
    };
    if name.is_empty() {
        return refuse("Give the account a name");
    }
    if let Some(account) = b.account_id {
        // The latest you typed is the one that counts, whichever copy it was typed on.
        sqlx::query("DELETE FROM contribution_totals WHERE year = $2 AND account_id IN (SELECT id FROM accounts WHERE id = $1 OR duplicate_of = $1)").bind(account).bind(b.year as i16).execute(&mut *tx).await?;
    } else if let Some(id) = b.id {
        let n = sqlx::query("UPDATE contribution_totals SET name = $2, kind = $3, cents = $4, as_of = $5, employer_cents = $6 WHERE id = $1 AND account_id IS NULL")
            .bind(id)
            .bind(&name)
            .bind(&b.kind)
            .bind(cents)
            .bind(b.as_of)
            .bind(employer)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if n == 0 {
            return refuse("That one no longer exists");
        }
        tx.commit().await?;
        return Ok(ctx.redirect_notice("/investments", "Saved"));
    }
    sqlx::query("INSERT INTO contribution_totals (account_id, name, kind, year, cents, as_of, employer_cents) VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(b.account_id)
        .bind(&name)
        .bind(&b.kind)
        .bind(b.year as i16)
        .bind(cents)
        .bind(b.as_of)
        .bind(employer)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/investments", "Saved"))
}

/// POST /api/v1/contributions/totals/{id}/delete
pub async fn delete_total(State(st): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Res {
    sqlx::query("DELETE FROM contribution_totals WHERE id = $1").bind(id).execute(&st.db).await?;
    Ok(ctx.redirect_notice("/investments", "Removed"))
}

/// POST /api/v1/contributions/plan: what's typed in the 401(k) calculator, for next time.
pub async fn save_plan(State(st): State<AppState>, ctx: Ctx, Json(b): Json<Plan>) -> Res {
    if !b.fine() {
        return Ok(ctx.redirect_alert("/investments", "Check the amounts you typed"));
    }
    let mut tx = st.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('contributions'))").execute(&mut *tx).await?;
    let mut prefs = Prefs::load(&mut tx).await?;
    prefs.plan = Some(b);
    prefs.save(&mut tx).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/investments", "Saved"))
}

#[derive(Deserialize)]
pub struct Share {
    account_id: Uuid,
    /// Hundredths of a percent; None: not said.
    own_share: Option<i64>,
    /// The first day it's shared this way. None: always.
    from: Option<NaiveDate>,
}

/// POST /api/v1/contributions/share: how much of a 401(k)'s deposits is your own money.
pub async fn save_share(State(st): State<AppState>, ctx: Ctx, Json(b): Json<Share>) -> Res {
    if b.own_share.is_some_and(|s| !(0..=10_000).contains(&s)) {
        return Ok(ctx.redirect_alert("/investments", "Your part can't be more than the whole deposit"));
    }
    let mut tx = st.db.begin().await?;
    contrib::set_share(&mut tx, b.account_id, b.own_share.map(|share| contrib::Share { from: b.from, share })).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/investments", "Saved"))
}

#[derive(Deserialize)]
pub struct Dismissed {
    ids: Vec<Uuid>,
}

/// POST /api/v1/contributions/sent/dismiss: don't mention these transfers to an account that isn't linked again.
pub async fn dismiss_sent(State(st): State<AppState>, ctx: Ctx, Json(b): Json<Dismissed>) -> Res {
    sqlx::query(
        "UPDATE transactions t SET contribution_year = 0, updated_at = now() FROM accounts a
         WHERE a.id = t.account_id AND t.id = ANY($1) AND t.amount_cents < 0 AND a.account_type NOT IN ('retirement', 'hsa')",
    )
    .bind(&b.ids)
    .execute(&st.db)
    .await?;
    Ok(ctx.redirect_notice("/investments", "Dismissed"))
}

/// GET /api/v1/transactions/{id}/contribution: null when it isn't money into a 401(k), IRA or HSA.
pub async fn one(State(st): State<AppState>, Path(id): Path<Uuid>) -> Res {
    let mut conn = st.db.acquire().await?;
    Ok(Json(json!({ "deposit": contrib::deposit(&mut conn, id).await? })).into_response())
}

#[derive(Deserialize)]
pub struct Split {
    /// Your own part in dollars. None: the account's split again.
    own: Option<String>,
}

/// POST /api/v1/transactions/{id}/contribution/split: how much of one 401(k) deposit is yours; the rest is your employer's.
pub async fn split(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Json(b): Json<Split>) -> Res {
    let refuse = |why: &str| Ok(ctx.redirect_alert("/investments", why));
    let mut tx = st.db.begin().await?;
    let Some(d) = contrib::deposit(&mut tx, id).await?.filter(|d| d.splits) else { return refuse("That isn't a deposit into a 401(k)") };
    let own = match b.own.as_deref().map(amount) {
        None => None,
        Some(Ok(Some(c))) if c <= d.cents => Some(c),
        _ => return refuse("Your part can't be more than the whole deposit"),
    };
    sqlx::query("UPDATE transactions SET contribution_own_cents = $2, updated_at = now() WHERE id = $1").bind(id).bind(own).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/investments", "Saved"))
}

#[derive(Deserialize)]
pub struct Choice {
    /// 0: not a contribution. None: worked out again.
    year: Option<i32>,
}

/// POST /api/v1/transactions/{id}/contribution
pub async fn choose(State(st): State<AppState>, ctx: Ctx, Path(id): Path<Uuid>, Json(b): Json<Choice>) -> Res {
    let mut tx = st.db.begin().await?;
    let Some(d) = contrib::deposit(&mut tx, id).await? else { return Ok(ctx.redirect_alert("/investments", "That isn't a deposit into a 401(k), IRA or HSA")) };
    if b.year.is_some_and(|y| y != 0 && !d.years.contains(&y)) {
        return Ok(ctx.redirect_alert("/investments", "It can't count for that year"));
    }
    sqlx::query("UPDATE transactions SET contribution_year = $2, updated_at = now() WHERE id = $1").bind(id).bind(b.year.map(|y| y as i16)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(ctx.redirect_notice("/investments", "Saved"))
}
