//! Sign in with a passkey, first-time setup, recovery codes, and adding a passkey.

use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use serde::Deserialize;
use serde_json::{json, Value};

use super::core::*;
use crate::auth::owner::{self, SetupStatus};
use crate::auth::{passkeys, policy, rate_limit, sessions};
use crate::state::AppState;

const CEREMONY_COOKIE: &str = "lumaurel_passkey";

fn ceremony_cookie(id: &str, secure: bool) -> String {
    format!("{CEREMONY_COOKIE}={id}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}", passkeys::CHALLENGE_SECONDS, if secure { "; Secure" } else { "" })
}

fn ceremony_id(headers: &axum::http::HeaderMap) -> String {
    axum_extra::extract::CookieJar::from_headers(headers).get(CEREMONY_COOKIE).map(|c| c.value().to_string()).unwrap_or_default()
}

fn options_reply(options: Value, ceremony: &str, secure: bool) -> Response {
    let mut r = Json(json!({ "options": options })).into_response();
    add_cookie(&mut r, &ceremony_cookie(ceremony, secure));
    r
}

fn too_many() -> Response {
    json_error(StatusCode::TOO_MANY_REQUESTS, rate_limit::BLOCKED_MESSAGE)
}

/// Starts a session and replies to the passkey script with where to go next.
async fn signed_in_reply(st: &AppState, ctx: &Ctx, passkey: uuid::Uuid, trusted: bool, to: &str) -> Res {
    let mut conn = st.db.acquire().await?;
    let token = sessions::start(&mut conn, &st.keys.sessions, ctx.user_agent.as_deref(), false, trusted, Some(passkey)).await?;
    let mut r = Json(json!({ "ok": true, "redirect": to })).into_response();
    add_cookie(&mut r, &session_cookie(&token, ctx.secure, trusted));
    Ok(r)
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    l: Layout,
    /// Nobody has made a passkey yet, so there's nothing to sign in with.
    fresh: bool,
}

async fn no_owner_yet(conn: &mut sqlx::PgConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM passkeys)").fetch_one(conn).await
}

pub async fn login_page(State(st): State<AppState>, ctx: Ctx) -> Res {
    if ctx.signed_in() {
        return Ok(redirect("/"));
    }
    // A recovery code or one-time link was just used here: carry on with the passkey it's for.
    if ctx.session.is_some() {
        return Ok(redirect("/recover/passkey"));
    }
    let fresh = no_owner_yet(&mut *st.db.acquire().await?).await?;
    render(LoginPage { l: ctx.layout("Sign in"), fresh })
}

pub async fn login_options(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "login").await? {
        return Ok(too_many());
    }
    match passkeys::authentication_options(&mut conn, &st.webauthn).await {
        Ok((options, id)) => Ok(options_reply(options, &id, ctx.secure)),
        Err(e) => Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string())),
    }
}

#[derive(Deserialize)]
pub struct CredentialBody {
    pub credential: Value,
    pub device_label: Option<String>,
    pub token: Option<String>,
    /// "Keep me signed in on this device"
    #[serde(default)]
    pub remember: bool,
}

pub async fn login(State(st): State<AppState>, ctx: Ctx, headers: axum::http::HeaderMap, Json(body): Json<CredentialBody>) -> Res {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "login").await? {
        return Ok(too_many());
    }
    let ok = passkeys::complete_authentication(&mut conn, &st.webauthn, body.credential, &ceremony_id(&headers)).await?;
    rate_limit::record(&mut conn, &ctx.ip, "login", ok.is_some()).await?;
    let Some(passkey) = ok else {
        return Ok(json_error(StatusCode::UNAUTHORIZED, "That passkey was not accepted. If it was removed, use another one or a recovery code"));
    };
    drop(conn);
    signed_in_reply(&st, &ctx, passkey, body.remember, "/").await
}

pub async fn logout(State(st): State<AppState>, ctx: Ctx) -> Res {
    if let Some(t) = &ctx.session_token {
        let mut conn = st.db.acquire().await?;
        sessions::end_token(&mut conn, &st.keys.sessions, t).await?;
    }
    let mut r = ctx.redirect_notice("/login", "Signed out");
    add_cookie(&mut r, &clear_session_cookie(ctx.secure));
    Ok(r)
}

// ---- Setup -----------------------------------------------------------------

#[derive(Template)]
#[template(path = "setup.html")]
struct SetupPage {
    l: Layout,
    open: bool,
    fresh: bool,
    extra_json: String,
}

#[derive(Deserialize)]
pub struct TokenQuery {
    token: Option<String>,
}

fn clip(s: Option<&str>, n: usize) -> String {
    s.unwrap_or("").chars().take(n).collect()
}

pub async fn setup_page(State(st): State<AppState>, ctx: Ctx, Query(q): Query<TokenQuery>) -> Res {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "setup").await? {
        return Ok(ctx.redirect_alert("/login", rate_limit::BLOCKED_MESSAGE));
    }
    let token = clip(q.token.as_deref(), 200);
    let status = owner::setup_status(&mut conn, &st.cfg, &token).await?;
    if status == SetupStatus::BadToken && !token.is_empty() {
        rate_limit::record(&mut conn, &ctx.ip, "setup", false).await?;
    }
    let fresh = no_owner_yet(&mut conn).await?;
    render(SetupPage { l: ctx.layout("Set up"), fresh, open: status == SetupStatus::Open, extra_json: json!({ "token": token }).to_string() })
}

#[derive(Deserialize, Default)]
pub struct SetupOptionsBody {
    token: Option<String>,
}

/// Setup's options and verify steps both need the open setup link.
async fn setup_open(st: &AppState, ctx: &Ctx, token: Option<&str>) -> Res<Option<Response>> {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "setup").await? {
        return Ok(Some(too_many()));
    }
    let token = clip(token, 200);
    let status = owner::setup_status(&mut conn, &st.cfg, &token).await?;
    if status == SetupStatus::Open {
        return Ok(None);
    }
    if status == SetupStatus::BadToken && !token.is_empty() {
        rate_limit::record(&mut conn, &ctx.ip, "setup", false).await?;
    }
    Ok(Some(json_error(StatusCode::FORBIDDEN, "Setup is closed")))
}

pub async fn setup_options(State(st): State<AppState>, ctx: Ctx, Json(body): Json<SetupOptionsBody>) -> Res {
    if let Some(r) = setup_open(&st, &ctx, body.token.as_deref()).await? {
        return Ok(r);
    }
    let mut conn = st.db.acquire().await?;
    let (options, id) = passkeys::registration_options(&mut conn, &st.webauthn).await?;
    Ok(options_reply(options, &id, ctx.secure))
}

pub async fn setup_create(State(st): State<AppState>, ctx: Ctx, headers: axum::http::HeaderMap, Json(body): Json<CredentialBody>) -> Res {
    if let Some(r) = setup_open(&st, &ctx, body.token.as_deref()).await? {
        return Ok(r);
    }
    let label = body.device_label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| policy::device_label(ctx.user_agent.as_deref()).into());
    let mut tx = st.db.begin().await?;
    let added = passkeys::complete_registration(&mut tx, &st.webauthn, body.credential, &ceremony_id(&headers), &label).await?;
    let Some(added) = added else {
        return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, "Passkey could not be verified. Please try again"));
    };
    // Break-glass (a new SETUP_TOKEN after setup) means something may be compromised:
    // keep only the passkey just created, so one an attacker added doesn't survive.
    sqlx::query("DELETE FROM passkeys WHERE id <> $1").bind(added).execute(&mut *tx).await?;
    // First passkey (or break-glass): lock setup, sign out everything else, issue fresh recovery codes.
    owner::mark_setup_token_used(&mut tx, &st.cfg).await?;
    rate_limit::record(&mut tx, &ctx.ip, "setup", true).await?;
    sqlx::query("DELETE FROM owner_sessions").execute(&mut *tx).await?;
    let codes = owner::replace_recovery_codes(&mut tx, &st.keys.recovery).await?;
    let token = sessions::start(&mut tx, &st.keys.sessions, ctx.user_agent.as_deref(), false, body.remember, Some(added)).await?;
    tx.commit().await?;
    let mut r = Json(json!({ "ok": true, "redirect": "/setup/done" })).into_response();
    add_cookie(&mut r, &session_cookie(&token, ctx.secure, body.remember));
    add_cookie(&mut r, &codes_cookie(&st, &codes, ctx.secure));
    Ok(r)
}

// ---- New recovery codes, shown once ---------------------------------------------

const CODES_COOKIE: &str = "lumaurel_codes";

/// The new codes travel to the next page in an encrypted, short-lived cookie.
pub fn codes_cookie(st: &AppState, codes: &[String], secure: bool) -> String {
    use axum_extra::extract::cookie::{Cookie, PrivateCookieJar};
    let jar = PrivateCookieJar::new(st.keys.cookies.clone()).add(Cookie::new(CODES_COOKIE, codes.join(",")));
    // PrivateCookieJar encrypts on output; build the Set-Cookie header from its delta.
    let encrypted = jar
        .into_response()
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::to_string)
        .unwrap_or_default();
    format!("{encrypted}; Path=/; HttpOnly; SameSite=Strict; Max-Age=600{}", if secure { "; Secure" } else { "" })
}

/// Takes the codes (and clears the cookie).
pub fn take_codes(st: &AppState, headers: &axum::http::HeaderMap) -> Option<Vec<String>> {
    use axum_extra::extract::cookie::PrivateCookieJar;
    let jar = PrivateCookieJar::from_headers(headers, st.keys.cookies.clone());
    let v = jar.get(CODES_COOKIE)?.value().to_string();
    let codes: Vec<String> = v.split(',').filter(|c| !c.is_empty()).map(String::from).collect();
    if codes.is_empty() { None } else { Some(codes) }
}

pub fn clear_codes_cookie(secure: bool) -> String {
    format!("{CODES_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}", if secure { "; Secure" } else { "" })
}

#[derive(Template)]
#[template(path = "setup_done.html")]
struct SetupDonePage {
    l: Layout,
    codes: Vec<String>,
}

/// Pages showing new codes keep them (for ten minutes) until you say you saved them, so a reload doesn't lose them.
#[derive(Deserialize)]
pub struct SavedQuery {
    pub saved: Option<String>,
}

pub async fn setup_done(State(st): State<AppState>, ctx: Ctx, Query(q): Query<SavedQuery>, headers: axum::http::HeaderMap) -> Res {
    if !ctx.signed_in() {
        return Ok(redirect("/login"));
    }
    // Whoever was handed a locked demo mustn't find codes that sign in.
    if in_locked_demo(&st, &ctx).await? {
        return Ok(redirect("/"));
    }
    let Some(codes) = take_codes(&st, &headers) else { return Ok(redirect("/")) };
    if q.saved.is_some() {
        let mut r = redirect("/welcome");
        add_cookie(&mut r, &clear_codes_cookie(ctx.secure));
        return Ok(r);
    }
    render(SetupDonePage { l: ctx.layout("Recovery codes"), codes })
}

// ---- First visit --------------------------------------------------------------------

#[derive(Template)]
#[template(path = "welcome.html")]
struct WelcomePage {
    l: Layout,
}

/// Right after setup: look around with sample data, or start with your own. Skipped once there are accounts.
pub async fn welcome(State(st): State<AppState>, ctx: Ctx) -> Res {
    let started: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts)").fetch_one(&st.db).await?;
    if started {
        return Ok(redirect("/"));
    }
    render(WelcomePage { l: ctx.layout("Welcome") })
}

/// "Explore with sample data": demo mode, which keeps its made-up accounts in a database of their own.
pub async fn explore(State(st): State<AppState>, ctx: Ctx) -> Res {
    demo_lock_start(State(st), ctx).await?;
    let mut r = redirect("/app/");
    add_cookie(&mut r, &demo_cookie());
    Ok(r)
}

fn demo_cookie() -> String {
    format!("{DEMO_COOKIE}=1; Path=/; Max-Age=31536000; SameSite=Lax")
}

// ---- Recovery ---------------------------------------------------------------------

#[derive(Template)]
#[template(path = "recover.html")]
struct RecoverPage {
    l: Layout,
    error: Option<String>,
}

pub async fn recover_page(ctx: Ctx) -> Res {
    render(RecoverPage { l: ctx.layout("Recovery code"), error: None })
}

#[derive(Deserialize)]
pub struct CodeForm {
    code: Option<String>,
}

pub async fn recover(State(st): State<AppState>, ctx: Ctx, Form(f): Form<CodeForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "recovery").await? {
        return render_status(StatusCode::TOO_MANY_REQUESTS, RecoverPage { l: ctx.layout("Recovery code"), error: Some(rate_limit::BLOCKED_MESSAGE.into()) });
    }
    let code = clip(f.code.as_deref(), 64);
    let ok = owner::consume_recovery_code(&mut conn, &st.keys.recovery, &code).await?;
    rate_limit::record(&mut conn, &ctx.ip, "recovery", ok).await?;
    if !ok {
        return render_status(
            StatusCode::UNPROCESSABLE_ENTITY,
            RecoverPage { l: ctx.layout("Recovery code"), error: Some("That recovery code is not valid or was already used".into()) },
        );
    }
    let token = sessions::start(&mut conn, &st.keys.sessions, ctx.user_agent.as_deref(), true, false, None).await?;
    let mut r = redirect("/recover/passkey");
    add_cookie(&mut r, &session_cookie(&token, ctx.secure, false));
    Ok(r)
}

#[derive(Template)]
#[template(path = "recover_passkey.html")]
struct RecoverPasskeyPage {
    l: Layout,
}

pub async fn recover_passkey(ctx: Ctx) -> Res {
    match &ctx.session {
        None => Ok(redirect("/login")),
        Some(s) if !s.restricted => Ok(redirect("/")),
        Some(_) => render(RecoverPasskeyPage { l: ctx.layout("New passkey") }),
    }
}

// ---- One-time link from a signed-in device ------------------------------------------

#[derive(Template)]
#[template(path = "enroll.html")]
struct EnrollPage {
    l: Layout,
    token: String,
    error: Option<String>,
}

/// Opening the link shows a button; only the POST uses it up, so link previews can't.
pub async fn enroll_page(ctx: Ctx, Query(q): Query<TokenQuery>) -> Res {
    render(EnrollPage { l: ctx.layout("Add this device"), token: clip(q.token.as_deref(), 100), error: None })
}

#[derive(Deserialize)]
pub struct EnrollForm {
    token: Option<String>,
}

pub async fn enroll(State(st): State<AppState>, ctx: Ctx, Form(f): Form<EnrollForm>) -> Res {
    let mut conn = st.db.acquire().await?;
    let page = |error: &str| EnrollPage { l: ctx.layout("Add this device"), token: String::new(), error: Some(error.into()) };
    if rate_limit::blocked(&mut conn, &ctx.ip, "enroll").await? {
        return render_status(StatusCode::TOO_MANY_REQUESTS, page(rate_limit::BLOCKED_MESSAGE));
    }
    let token = clip(f.token.as_deref(), 100);
    let ok = crate::auth::enroll::consume(&mut conn, &st.keys.enroll, &token, chrono::Utc::now()).await?;
    rate_limit::record(&mut conn, &ctx.ip, "enroll", ok).await?;
    if !ok {
        return render_status(
            StatusCode::UNPROCESSABLE_ENTITY,
            page("That link has expired or was already used. Make a new one on your signed-in device, under Settings → Security"),
        );
    }
    let token = sessions::start(&mut conn, &st.keys.sessions, ctx.user_agent.as_deref(), true, false, None).await?;
    let mut r = redirect("/recover/passkey");
    add_cookie(&mut r, &session_cookie(&token, ctx.secure, false));
    Ok(r)
}

// ---- Adding a passkey (signed in, or with a recovery session) ----------------------------

const TOOK_TOO_LONG: &str = "This took too long, so you were signed out. Use another recovery code or a new link";

pub async fn passkey_options(State(st): State<AppState>, ctx: Ctx) -> Res {
    if ctx.session.is_none() {
        return Ok(json_error(StatusCode::UNAUTHORIZED, TOOK_TOO_LONG));
    }
    if ctx.session.as_ref().is_some_and(|s| s.demo_locked) {
        return Ok(json_error(StatusCode::FORBIDDEN, "Leave demo mode with your passkey first"));
    }
    let mut conn = st.db.acquire().await?;
    let (options, id) = passkeys::registration_options(&mut conn, &st.webauthn).await?;
    Ok(options_reply(options, &id, ctx.secure))
}

pub async fn add_passkey(State(st): State<AppState>, ctx: Ctx, headers: axum::http::HeaderMap, Json(body): Json<CredentialBody>) -> Res {
    let Some(session) = &ctx.session else { return Ok(json_error(StatusCode::UNAUTHORIZED, TOOK_TOO_LONG)) };
    if session.demo_locked {
        return Ok(json_error(StatusCode::FORBIDDEN, "Leave demo mode with your passkey first"));
    }
    let label = body.device_label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| policy::device_label(ctx.user_agent.as_deref()).into());
    let mut conn = st.db.acquire().await?;
    let Some(added) = passkeys::complete_registration(&mut conn, &st.webauthn, body.credential, &ceremony_id(&headers), &label).await? else {
        return Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, "Passkey could not be verified. Please try again"));
    };
    let mut r = Json(json!({ "ok": true, "redirect": "/settings/security" })).into_response();
    if session.restricted {
        // Swap the limited session for a new full one (new token), rather than upgrading it in place.
        sqlx::query("DELETE FROM owner_sessions WHERE id = $1").bind(&session.id).execute(&mut *conn).await?;
        let token = sessions::start(&mut conn, &st.keys.sessions, ctx.user_agent.as_deref(), false, body.remember, Some(added)).await?;
        add_cookie(&mut r, &session_cookie(&token, ctx.secure, body.remember));
    }
    // After a recovery code or a new device is when an old one may be lost.
    let said = if session.restricted { "Passkey added. If you lost a device, remove its passkey here: that signs it out too" } else { "Passkey added" };
    Ok(with_flash(r, said, ctx.secure))
}

// ---- Demo mode lock ----------------------------------------------------------
//
// "Require a passkey to turn off demo mode": a session that starts demo mode while this is on is
// locked into it on the server. Clearing cookies or storage doesn't help; only a passkey does.

const DEMO_LOCK_SETTING: &str = "demo_requires_passkey";

async fn lock_setting(conn: &mut sqlx::PgConnection) -> sqlx::Result<bool> {
    Ok(crate::models::settings::get(conn, DEMO_LOCK_SETTING).await?.and_then(|v| v.as_bool()).unwrap_or(false))
}

/// Whether only a passkey gets this session out of demo mode.
async fn in_locked_demo(st: &AppState, ctx: &Ctx) -> sqlx::Result<bool> {
    match &ctx.session {
        Some(s) if s.demo_locked => Ok(true),
        Some(s) if ctx.demo => crate::demo::lock_if_required(&st.db, &s.id).await,
        _ => Ok(false),
    }
}

fn session_id(ctx: &Ctx) -> Option<&str> {
    ctx.session.as_ref().map(|s| s.id.as_str())
}

/// GET: whether the setting is on, and whether this session is locked into demo mode.
pub async fn demo_lock_status(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let required = lock_setting(&mut conn).await?;
    let locked = in_locked_demo(&st, &ctx).await?;
    Ok(Json(json!({ "required": required, "locked": locked })).into_response())
}

#[derive(Deserialize)]
pub struct LockSetting {
    required: bool,
    /// A passkey answer, needed to turn the setting off.
    credential: Option<Value>,
}

/// POST: turns the setting on, or off (with a passkey). While locked into demo mode it can't be changed.
pub async fn demo_lock_settings(State(st): State<AppState>, ctx: Ctx, headers: axum::http::HeaderMap, Json(body): Json<LockSetting>) -> Res {
    if ctx.session.as_ref().is_some_and(|s| s.demo_locked) {
        return Ok(json_error(StatusCode::FORBIDDEN, "Leave demo mode with your passkey first"));
    }
    let mut conn = st.db.acquire().await?;
    // Turning the protection off takes a passkey too, or whoever has the device could just do that first.
    if !body.required && lock_setting(&mut conn).await? {
        if rate_limit::blocked(&mut conn, &ctx.ip, "login").await? {
            return Ok(too_many());
        }
        let ok = match body.credential {
            Some(credential) => passkeys::complete_authentication(&mut conn, &st.webauthn, credential, &ceremony_id(&headers)).await?.is_some(),
            None => false,
        };
        rate_limit::record(&mut conn, &ctx.ip, "login", ok).await?;
        if !ok {
            return Ok(json_error(StatusCode::UNAUTHORIZED, "Use your passkey to turn this off"));
        }
    }
    crate::models::settings::set(&mut conn, DEMO_LOCK_SETTING, &json!(body.required)).await?;
    // Turned on from inside demo mode: that's the session about to be handed over, so it's locked now.
    let locked = body.required && ctx.demo && session_id(&ctx).is_some();
    if locked {
        sqlx::query("UPDATE owner_sessions SET demo_locked = true WHERE id = $1").bind(session_id(&ctx)).execute(&mut *conn).await?;
    }
    Ok(Json(json!({ "ok": true, "required": body.required, "locked": locked })).into_response())
}

/// POST: demo mode was just turned on. With the setting on, this session is locked into it.
pub async fn demo_lock_start(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    let required = lock_setting(&mut conn).await?;
    if required && let Some(id) = session_id(&ctx) {
        sqlx::query("UPDATE owner_sessions SET demo_locked = true WHERE id = $1").bind(id).execute(&mut *conn).await?;
    }
    Ok(Json(json!({ "locked": required && session_id(&ctx).is_some() })).into_response())
}

/// POST: a passkey challenge for leaving a locked demo.
pub async fn demo_leave_options(State(st): State<AppState>, ctx: Ctx) -> Res {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "login").await? {
        return Ok(too_many());
    }
    match passkeys::authentication_options(&mut conn, &st.webauthn).await {
        Ok((options, id)) => Ok(options_reply(options, &id, ctx.secure)),
        Err(e) => Ok(json_error(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string())),
    }
}

/// POST: the passkey's answer. If it checks out, this session leaves demo mode for good.
pub async fn demo_leave(State(st): State<AppState>, ctx: Ctx, headers: axum::http::HeaderMap, Json(body): Json<CredentialBody>) -> Res {
    let mut conn = st.db.acquire().await?;
    if rate_limit::blocked(&mut conn, &ctx.ip, "login").await? {
        return Ok(too_many());
    }
    let ok = passkeys::complete_authentication(&mut conn, &st.webauthn, body.credential, &ceremony_id(&headers)).await?;
    rate_limit::record(&mut conn, &ctx.ip, "login", ok.is_some()).await?;
    if ok.is_none() {
        return Ok(json_error(StatusCode::UNAUTHORIZED, "That passkey was not accepted"));
    }
    if let Some(id) = session_id(&ctx) {
        sqlx::query("UPDATE owner_sessions SET demo_locked = false, demo_left_at = now() WHERE id = $1").bind(id).execute(&mut *conn).await?;
    }
    Ok(Json(json!({ "ok": true })).into_response())
}
