//! What every handler shares: errors, the request context, flash messages,
//! redirects, rendering, and the middleware for sign-in, CSRF and headers.

use std::net::SocketAddr;

use askama::Template;
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use axum_extra::extract::CookieJar;
use chrono::NaiveDate;
use chrono_tz::Tz;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::json;

use crate::auth::sessions::{self, Session};
use crate::state::AppState;

pub type Res<T = Response> = Result<T, AppError>;

#[derive(Debug)]
pub enum AppError {
    NotFound,
    Internal(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        AppError::Internal(e.into())
    }
}

/// The message behind an error page, so `headers` can answer the React app in JSON instead.
#[derive(Clone)]
pub struct ErrorMessage(pub String);

/// Database errors a person can cause (odd input, two tabs at once) get a plain answer, not a 500.
fn user_error(e: &anyhow::Error) -> Option<&'static str> {
    let db = e.downcast_ref::<sqlx::Error>()?.as_database_error()?;
    Some(match db.code()?.as_ref() {
        "22021" => "Text can't contain control characters",
        "22008" | "22007" => "That date is out of range",
        "23505" => "That already exists",
        "23503" => "Something this uses was just changed or removed. Reload and try again",
        _ => return None,
    })
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, title, text) = match &self {
            AppError::NotFound => (StatusCode::NOT_FOUND, "Not found", "That isn't here. It may have been deleted"),
            AppError::Internal(e) => match user_error(e) {
                Some(text) => {
                    tracing::warn!("request refused: {e:#}");
                    (StatusCode::UNPROCESSABLE_ENTITY, "That didn't work", text)
                }
                None => {
                    tracing::error!("request failed: {e:#}");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong", "The error was logged. Try again in a moment")
                }
            },
        };
        let mut res = (status, Html(simple_page(title, text))).into_response();
        res.extensions_mut().insert(ErrorMessage(text.to_string()));
        res
    }
}

fn simple_page(title: &str, text: &str) -> String {
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta name="viewport" content="width=device-width,initial-scale=1"><title>{title} · Lumaurel</title><link rel="stylesheet" href="/app.css"></head><body><main class="auth"><div class="card"><h1>{title}</h1><p class="muted">{text}</p><p><a href="/">Home</a></p></div></main></body></html>"#
    )
}

pub trait OrNotFound<T> {
    fn or_404(self) -> Res<T>;
}
impl<T> OrNotFound<T> for Option<T> {
    fn or_404(self) -> Res<T> {
        self.ok_or(AppError::NotFound)
    }
}

pub fn render(t: impl Template) -> Res {
    Ok(Html(t.render()?).into_response())
}

pub fn render_status(status: StatusCode, t: impl Template) -> Res {
    Ok((status, Html(t.render()?)).into_response())
}

pub fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

// ---- Flash messages -------------------------------------------------------

pub const FLASH_COOKIE: &str = "lumaurel_flash";
/// Not a secret: just whether to show the demo (see crate::demo). Set by web/src/format.ts.
pub const DEMO_COOKIE: &str = "lumaurel_demo";
/// Set by the "Rounded figures" switch in Settings.
pub const ROUND_COOKIE: &str = "lumaurel_round";

#[derive(Clone, Debug)]
pub struct Flash {
    /// "" for a notice, "error" for an alert.
    pub tone: &'static str,
    pub message: String,
}

fn read_flash(jar: &CookieJar) -> Option<Flash> {
    let raw = jar.get(FLASH_COOKIE)?.value().to_string();
    let decoded = percent_decode_str(&raw).decode_utf8().ok()?.to_string();
    let (kind, msg) = decoded.split_once(':')?;
    Some(Flash { tone: if kind == "a" { "error" } else { "" }, message: msg.chars().take(500).collect() })
}

fn flash_cookie(kind: &str, message: &str, secure: bool) -> String {
    let v = utf8_percent_encode(&format!("{kind}:{message}"), NON_ALPHANUMERIC).to_string();
    format!("{FLASH_COOKIE}={v}; Path=/; HttpOnly; SameSite=Lax; Max-Age=60{}", if secure { "; Secure" } else { "" })
}

// ---- The request context ----------------------------------------------------

/// Everything a page needs to know about the request.
pub struct Ctx {
    pub flash: Option<Flash>,
    pub wants_json: bool,
    pub ip: String,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub session: Option<Session>,
    pub session_token: Option<String>,
    pub today: NaiveDate,
    pub tz: Tz,
    pub secure: bool,
    pub origin: String,
    /// Demo mode (set by the React app): everything shown is made up.
    pub demo: bool,
    pub rounded: bool,
}

/// The shared page frame (title, toasts, demo mode).
pub struct Layout {
    pub title: String,
    pub flash: Option<Flash>,
    pub today: NaiveDate,
    pub tz: Tz,
    pub demo: bool,
    pub rounded: bool,
}

impl Layout {
    pub fn money(&self, cents: &i64) -> String {
        crate::money::shown(*cents, self.rounded)
    }
}

static ASSET_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Fingerprints the stylesheet and scripts once at startup. Page templates add it to their
/// URLs (`/app.css?v=…`), so a browser or the offline cache never shows an old copy after a deploy.
pub fn set_asset_version(static_dir: &str) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for f in ["app.css", "app.js", "app/shell.js"] {
        std::fs::read(std::path::Path::new(static_dir).join(f)).unwrap_or_default().hash(&mut h);
    }
    let _ = ASSET_VERSION.set(format!("{:x}", h.finish()));
}

/// See [`set_asset_version`].
pub fn asset_version() -> &'static str {
    ASSET_VERSION.get().map(String::as_str).unwrap_or("0")
}

impl Ctx {
    pub fn layout(&self, title: impl Into<String>) -> Layout {
        Layout { title: title.into(), flash: self.flash.clone(), today: self.today, tz: self.tz, demo: self.demo, rounded: self.rounded }
    }

    pub fn signed_in(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.restricted)
    }

    /// A redirect that shows a message on the next page. The React app (which
    /// asks for JSON) gets the message and where the page would have gone instead.
    pub fn redirect_notice(&self, to: &str, message: &str) -> Response {
        if self.wants_json {
            return Json(json!({ "ok": true, "message": message, "location": to })).into_response();
        }
        redirect_flash(to, "n", message, self.secure)
    }
    pub fn redirect_alert(&self, to: &str, message: &str) -> Response {
        if self.wants_json {
            return json_error(StatusCode::UNPROCESSABLE_ENTITY, message);
        }
        redirect_flash(to, "a", message, self.secure)
    }

    /// The page you came from (same site only), or fallback.
    pub fn back_or(&self, fallback: &str) -> String {
        if let Some(r) = &self.referer
            && let Some(rest) = r.strip_prefix(&self.origin)
                && rest.starts_with('/') && !rest.starts_with("//") && !rest.contains('\\') {
                    return rest.to_string();
                }
        fallback.to_string()
    }
}

pub fn redirect(to: &str) -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_string())]).into_response()
}

fn redirect_flash(to: &str, kind: &str, message: &str, secure: bool) -> Response {
    let mut r = redirect(to);
    if let Ok(v) = HeaderValue::from_str(&flash_cookie(kind, message, secure)) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    r
}

/// Sets a flash for the page a script navigates to next (passkey and Plaid replies).
pub fn with_flash(r: Response, message: &str, secure: bool) -> Response {
    with_flash_kind(r, message, false, secure)
}

/// `with_flash`, in red when `alert`.
pub fn with_flash_kind(mut r: Response, message: &str, alert: bool, secure: bool) -> Response {
    if let Ok(v) = HeaderValue::from_str(&flash_cookie(if alert { "a" } else { "n" }, message, secure)) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    r
}

/// The client address, for the per-IP sign-in rate limit. The socket peer by default; the last
/// `X-Forwarded-For` entry only when `trust_proxy` is set, since a client can forge that header
/// otherwise. On Lambda the peer is already the address AWS saw (src/lambda.rs rewrites it).
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>, trust_proxy: bool) -> String {
    if trust_proxy
        && let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
        && let Some(last) = xff.split(',').map(str::trim).rfind(|s| !s.is_empty()) {
            return last.chars().take(64).collect();
        }
    peer.map(|p| p.ip().to_string()).unwrap_or_else(|| "unknown".into())
}

fn header_str(h: &HeaderMap, name: header::HeaderName) -> Option<String> {
    h.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
}

impl FromRequestParts<AppState> for Ctx {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let secure = st.cfg.secure_cookies();
        let token = jar.get(sessions::cookie_name(secure)).map(|c| c.value().to_string());
        // The sign-in middleware already looked the session up for protected pages.
        let session = match parts.extensions.get::<Session>() {
            Some(s) => Some(s.clone()),
            None => match &token {
                Some(t) => {
                    let mut conn = st.db.acquire().await?;
                    sessions::from_token(&mut conn, &st.keys.sessions, t).await?
                }
                None => None,
            },
        };
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
        let accept = header_str(&parts.headers, header::ACCEPT).unwrap_or_default();
        Ok(Ctx {
            flash: read_flash(&jar),
            demo: jar.get(DEMO_COOKIE).is_some_and(|c| c.value() == "1"),
            rounded: jar.get(ROUND_COOKIE).is_some_and(|c| c.value() == "1"),
            wants_json: accept.contains("application/json"),
            ip: client_ip(&parts.headers, peer, st.cfg.trust_proxy),
            user_agent: header_str(&parts.headers, header::USER_AGENT),
            referer: header_str(&parts.headers, header::REFERER),
            session,
            session_token: token,
            today: st.cfg.today(),
            tz: st.cfg.tz,
            secure,
            origin: st.cfg.origin().to_string(),
        })
    }
}

// ---- Session cookies ----------------------------------------------------------

pub fn session_cookie(token: &str, secure: bool, trusted: bool) -> String {
    format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
        sessions::cookie_name(secure),
        crate::auth::policy::max_age_days(trusted) * 86_400,
        if secure { "; Secure" } else { "" }
    )
}

pub fn clear_session_cookie(secure: bool) -> String {
    format!("{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}", sessions::cookie_name(secure), if secure { "; Secure" } else { "" })
}

pub fn add_cookie(r: &mut Response, cookie: &str) {
    if let Ok(v) = HeaderValue::from_str(cookie) {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
}

// ---- Middleware -------------------------------------------------------------------

/// Every page behind this needs your passkey session. A session started with a
/// recovery code is "restricted": it can only add a new passkey.
pub async fn require_owner(State(st): State<AppState>, mut req: Request, next: Next) -> Response {
    // Its token was accepted for this very route (agent::guard).
    if req.extensions().get::<super::agent::Agent>().is_some() {
        return next.run(req).await;
    }
    // Local development only; Config::check refuses this flag in production and off localhost.
    if st.cfg.dev_auth_bypass {
        return next.run(req).await;
    }
    let secure = st.cfg.secure_cookies();
    let jar = CookieJar::from_headers(req.headers());
    let token = jar.get(sessions::cookie_name(secure)).map(|c| c.value().to_string());
    let session = match token {
        Some(t) => match st.db.acquire().await {
            Ok(mut conn) => match sessions::from_token(&mut conn, &st.keys.sessions, &t).await {
                Ok(s) => s,
                Err(e) => return AppError::from(e).into_response(),
            },
            Err(e) => return AppError::from(e).into_response(),
        },
        None => None,
    };
    match session {
        Some(s) if !s.restricted => {
            req.extensions_mut().insert(s);
            next.run(req).await
        }
        other => {
            let to = if other.is_some() { "/recover/passkey" } else { "/login" };
            let accept = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).unwrap_or("");
            if req.headers().contains_key("hx-request") {
                (StatusCode::OK, [("hx-redirect", to)]).into_response()
            } else if accept.contains("application/json") || req.uri().path().starts_with("/api/") {
                json_error(StatusCode::UNAUTHORIZED, "Not signed in")
            } else {
                redirect(to)
            }
        }
    }
}

/// Blocks cross-site form posts: a browser request that changes something must
/// come from this app's own pages. Machine calls with a bearer secret are exempt
/// (they can't carry your cookies). The session cookie is also SameSite=Strict.
pub async fn csrf(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let m = req.method();
    if m == Method::GET || m == Method::HEAD || m == Method::OPTIONS {
        return next.run(req).await;
    }
    // An agent's token was accepted for this route, and its cookies are gone (agent::guard).
    if req.extensions().get::<super::agent::Agent>().is_some() {
        return next.run(req).await;
    }
    let h = req.headers();
    // Only the machine endpoint may skip this, and only with a real secret header
    // (browsers can't add these cross-site without a CORS preflight, which is never answered).
    let machine_path = req.uri().path() == "/api/sync";
    let bearer = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("Bearer "));
    if machine_path && (bearer || h.contains_key(super::api::SECRET_HEADER)) {
        return next.run(req).await;
    }
    let origin = st.cfg.origin();
    let ok = if let Some(o) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        o == origin
    } else if let Some(site) = h.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        site == "same-origin"
    } else if let Some(r) = h.get(header::REFERER).and_then(|v| v.to_str().ok()) {
        r.strip_prefix(origin).is_some_and(|rest| rest.starts_with('/'))
    } else {
        false
    };
    if ok {
        next.run(req).await
    } else {
        json_error(StatusCode::FORBIDDEN, "Cross-site request blocked")
    }
}

/// Security headers on every response, no caching of private pages, and the
/// flash message cleared once a full page has shown it.
pub async fn headers(req: Request, next: Next) -> Response {
    let had_flash = CookieJar::from_headers(req.headers()).get(FLASH_COOKIE).is_some();
    let is_static = is_static_path(req.uri().path());
    // The React build names each file after its contents, so a copy never goes out of date.
    let is_hashed = req.uri().path().starts_with("/app/assets/");
    let secure = req.uri().scheme_str() == Some("https") || req.headers().get("x-forwarded-proto").is_some_and(|v| v == "https");
    let wants_json = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains("application/json"));
    let mut res = next.run(req).await;
    // The React app reads errors as JSON, like every other answer it gets.
    if wants_json && let Some(ErrorMessage(m)) = res.extensions().get::<ErrorMessage>().cloned() {
        res = json_error(res.status(), &m);
    }
    let res_ok = res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED;
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(k, HeaderValue::from_static(v));
    };
    set(
        h,
        "content-security-policy",
        "default-src 'self'; script-src 'self' https://cdn.plaid.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: https://*.plaid.com; \
         frame-src https://cdn.plaid.com; connect-src 'self' https://*.plaid.com; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'",
    );
    set(h, "x-frame-options", "DENY");
    set(h, "x-content-type-options", "nosniff");
    set(h, "referrer-policy", "same-origin");
    set(h, "permissions-policy", "camera=(), microphone=(), geolocation=(), payment=()");
    set(h, "x-robots-tag", "noindex, nofollow");
    set(h, "cross-origin-opener-policy", "same-origin");
    if secure {
        set(h, "strict-transport-security", "max-age=63072000; includeSubDomains");
    }
    if is_hashed && res_ok {
        set(h, "cache-control", "public, max-age=31536000, immutable");
    } else if is_static {
        set(h, "cache-control", "public, max-age=3600");
    } else {
        set(h, "cache-control", "no-store");
    }
    let is_html = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/html"));
    let sets_flash = h.get_all(header::SET_COOKIE).iter().any(|v| v.to_str().is_ok_and(|s| s.starts_with(FLASH_COOKIE)));
    if had_flash && is_html && res.status() == StatusCode::OK && !sets_flash {
        add_cookie(&mut res, &format!("{FLASH_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"));
    }
    res
}

fn is_static_path(p: &str) -> bool {
    matches!(p, "/app.css" | "/app.js" | "/theme.js" | "/icon.svg" | "/apple-touch-icon.png" | "/manifest.webmanifest" | "/robots.txt" | "/offline.html")
        || p.starts_with("/icons/")
        || p.starts_with("/splash/")
}

/// Turns a form body's repeated keys into a list (for checkboxes named "ids").
pub fn all_values(pairs: &[(String, String)], key: &str) -> Vec<String> {
    pairs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.clone()).collect()
}

pub fn first_value(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}
