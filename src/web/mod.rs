//! The web app: pages, forms and the machine endpoints.

pub mod accounts;
pub mod agent;
pub mod api;
pub mod api_pages;
pub mod api_v1;
pub mod organize;
pub mod review;
pub mod rewards;
pub mod auth;
pub mod by_hand;
pub mod contributions;
pub mod core;
pub mod coverage;
pub mod home;
pub mod settings;
pub mod spending;
pub mod transactions;

use tower_http::compression::CompressionLayer;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use axum::Router;
use tower_http::services::ServeDir;

use crate::state::AppState;

/// Largest request body for anything except CSV imports.
const SMALL_BODY_LIMIT: usize = 256 * 1024;

fn import_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(crate::imports::importer::MAX_CSV_BYTES * 3 / 2 + 64 * 1024)
}

/// Every route. Browsers can only send GET and POST from forms, so changes are POSTs
/// to descriptive paths (".../remove", ".../archive").
pub fn router(st: AppState, static_dir: &str) -> Router {
    core::set_asset_version(static_dir);
    let demo = crate::demo::Demo::new(&st);
    let demo_app = owner_routes().with_state(demo.state());
    let owner = owner_routes()
        .route_layer(from_fn_with_state((demo, demo_app), crate::demo::switch))
        // Sign-in for every page above. To skip it while developing locally, set
        // DEV_AUTH_BYPASS=1 in .env (refused in production and off localhost).
        .route_layer(from_fn_with_state(st.clone(), core::require_owner));

    let public = Router::new()
        .route("/login", get(auth::login_page).post(auth::login))
        .route("/login/options", post(auth::login_options))
        .route("/logout", post(auth::logout))
        .route("/setup", get(auth::setup_page).post(auth::setup_create))
        .route("/setup/options", post(auth::setup_options))
        .route("/setup/done", get(auth::setup_done))
        .route("/recover", get(auth::recover_page).post(auth::recover))
        .route("/recover/passkey", get(auth::recover_passkey))
        .route("/enroll", get(auth::enroll_page).post(auth::enroll))
        // A recovery session may add a passkey (that's its only purpose); these check the session themselves.
        .route("/settings/security/passkeys/options", post(auth::passkey_options))
        .route("/settings/security/passkeys", post(auth::add_passkey))
        .route("/api/health", get(api::health))
        .route("/api/sync", post(api::sync))
        ;

    Router::new()
        .merge(owner)
        .merge(public)
        .fallback_service(ServeDir::new(static_dir))
        // Small bodies everywhere (sign-in JSON, forms); only CSV imports get the large limit.
        .layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT))
        .layer(from_fn_with_state(st.clone(), core::csrf))
        // Before the two checks above and every page's own: an agent's token decides alone.
        .layer(from_fn_with_state(st.clone(), agent::guard))
        .layer(axum::middleware::from_fn(core::headers))
        // Phones on slow connections download about a third as much.
        .layer(CompressionLayer::new())
        .with_state(st)
}

/// Every signed-in page and endpoint.
fn owner_routes() -> Router<AppState> {
    Router::new()
        // The React app (web/, served at /app/) is every main screen; the old page addresses open it.
        .route("/", get(|| async { axum::response::Redirect::to("/app/") }))
        .route("/home", get(to_app("")))
        .route("/welcome", get(auth::welcome))
        .route("/sync", post(home::sync_now))
        .route("/accounts", get(to_app("accounts")).post(accounts::create))
        .route("/accounts/{id}", get(to_app_id("accounts")).post(accounts::update))
        .route("/accounts/{id}/balances", post(accounts::balances))
        .route("/accounts/{id}/balances/delete", post(accounts::delete_balance))
        .route("/accounts/{id}/close", post(accounts::close))
        .route("/accounts/{id}/show", post(accounts::show))
        .route("/accounts/{id}/delete", post(accounts::delete))
        .route("/accounts/{id}/loan", post(accounts::loan_terms))
        .route("/accounts/{id}/apy", post(accounts::set_apy))
        .route("/accounts/{id}/cost", post(accounts::set_cost))
        .route("/accounts/duplicate/add", post(accounts::mark_duplicate))
        .route("/accounts/duplicate/different", post(accounts::different_accounts))
        .route("/accounts/{id}/duplicate/swap", post(accounts::use_this_copy))
        .route("/accounts/{id}/duplicate/separate", post(accounts::not_a_duplicate))
        .route("/investments", get(to_app("investments")))
        .route("/hsa", get(to_app("hsa")))
        .route("/loans", get(to_app("loans")))
        .route("/transactions", get(to_app("transactions")))
        .route("/transactions/bulk_category", post(transactions::bulk_category))
        .route("/transactions/bulk_undo", post(transactions::bulk_undo))
        .route("/transactions/{id}/category", post(transactions::set_category))
        .route("/transactions/{id}/also", post(transactions::set_also))
        .route("/transactions/{id}/splits", post(transactions::save_splits))
        .route("/transactions/{id}/splits/remove", post(transactions::remove_split))
        .route("/transactions/{id}/note", post(transactions::note))
        .route("/spending", get(to_app("spending")))
        .route("/spending/limits", post(spending::set_limit))
        .route("/spending/featured", post(spending::set_featured))
        .route("/spending/budget", post(spending::set_budget))
        .route("/spending/{category_id}", get(to_app_id("spending")))
        .route("/income", get(to_app("income")))
        .route("/income/sources/add", post(spending::add_payer))
        .route("/income/sources/{id}/remove", post(spending::remove_payer))
        .route("/income/sources/{id}/confirm", post(spending::confirm))
        .route("/settings", get(to_app("settings")))
        .route("/settings/connections", get(settings::connections_page).post(settings::connect_simplefin))
        .route("/settings/connections/plaid_link_token", post(settings::plaid_link_token))
        .route("/settings/connections/plaid_exchange", post(settings::plaid_exchange))
        .route("/settings/connections/plaid_keys", post(settings::save_plaid_keys))
        .route("/settings/connections/plaid_keys/remove", post(settings::remove_plaid_keys))
        .route("/settings/coverage", get(coverage::show))
        .route("/settings/coverage/account/{id}/skip", post(coverage::skip))
        .route("/settings/coverage/watch", post(coverage::watch))
        .route("/settings/coverage/watch/{id}/remove", post(coverage::unwatch))
        .route("/settings/connections/{id}/remove", post(settings::remove_connection))
        .route("/settings/connections/{id}/backfill", post(settings::backfill))
        .route("/settings/connections/{id}/reconnected", post(settings::reconnected))
        .route("/plaid-oauth", get(settings::plaid_oauth))
        .route("/settings/categories", get(to_app("settings/categories")).post(settings::create_category))
        .route("/settings/categories/arrange", post(settings::arrange_categories))
        .route("/settings/categories/{id}", post(settings::update_category))
        .route("/settings/categories/{id}/archive", post(settings::archive_category))
        .route("/settings/categories/{id}/delete", post(settings::delete_category))
        .route("/settings/rules", get(to_app("rules")).post(settings::create_rule))
        .route("/settings/rules/rerun", post(settings::rerun_rules))
        .route("/settings/rules/{id}", post(settings::update_rule))
        .route("/settings/rules/{id}/delete", post(settings::delete_rule))
        .route("/settings/security", get(settings::security))
        .route("/settings/security/passkeys/{id}", post(settings::rename_passkey))
        .route("/settings/security/passkeys/{id}/remove", post(settings::remove_passkey))
        .route("/settings/security/sessions/revoke_others", post(settings::revoke_other_sessions))
        .route("/settings/security/sessions/{id}/revoke", post(settings::revoke_session))
        .route("/settings/security/recovery_codes", post(settings::regenerate_codes))
        .route("/settings/security/enroll_link", post(settings::enroll_link))
        .route("/settings/security/agent_tokens", post(settings::create_agent_token))
        .route("/settings/security/agent_tokens/{id}/revoke", post(settings::revoke_agent_token))
        .route("/settings/import", get(settings::import_page).post(settings::run_import).layer(import_limit()))
        .route("/settings/import/inspect", post(settings::inspect_import).layer(import_limit()))
        .route("/settings/import/{id}/undo", post(settings::undo_import))
        .route("/settings/import/{id}/discard", post(settings::discard_import))
        .route("/settings/import/restore", post(settings::restore_backup).layer(DefaultBodyLimit::max(crate::backup::MAX_BYTES + 64 * 1024)))
        .route("/settings/export", get(settings::export_page))
        .route("/settings/export/backup", get(settings::download_backup))
        .route("/settings/export/file", get(settings::export_file))
        .route("/settings/export/{kind}", get(settings::export_download))
        // JSON for the React app in web/ (served from /app/).
        .route("/api/v1/overview", get(api_v1::overview))
        // For a personal assistant with a token; the others it may use are listed in agent.rs.
        .route("/api/v1/agent/new", get(agent::new_transactions))
        .route("/api/v1/transactions", get(api_v1::transactions).post(by_hand::create))
        .route("/api/v1/transactions/{id}", post(by_hand::update))
        .route("/api/v1/transactions/{id}/delete", post(by_hand::delete))
        .route("/api/v1/transactions/{id}/splits", get(transactions::splits))
        .route("/api/v1/transactions/{id}/rename", post(organize::rename))
        .route("/api/v1/trips", get(organize::trips).post(organize::create_trip))
        .route("/api/v1/review", get(review::groups))
        .route("/api/v1/review/ignore", post(review::ignore))
        .route("/api/v1/review/new_ones", post(review::new_ones))
        .route("/api/v1/review/restore", post(review::restore))
        .route("/api/v1/review/undo", post(review::undo_ignore))
        .route("/api/v1/trips/dismiss", post(organize::dismiss_trip))
        .route("/api/v1/trips/remove", post(organize::remove_from_trip))
        .route("/api/v1/trips/{id}", get(organize::trip).post(organize::update_trip))
        .route("/api/v1/trips/{id}/add", post(organize::add_to_trip))
        .route("/api/v1/trips/{id}/delete", post(organize::delete_trip))
        .route("/api/v1/recurring", get(organize::recurring_list).post(organize::create_recurring))
        .route("/api/v1/recurring/dismiss", post(organize::dismiss_recurring))
        .route("/api/v1/recurring/dismiss/undo", post(organize::undo_dismiss_recurring))
        .route("/api/v1/recurring/interest", post(organize::create_interest))
        .route("/api/v1/recurring/{id}", post(organize::update_recurring))
        .route("/api/v1/recurring/{id}/delete", post(organize::delete_recurring))
        .route("/api/v1/recurring/{id}/split", post(organize::split_recurring))
        .route("/api/v1/rules", get(organize::rules))
        .route("/api/v1/spending", get(api_pages::spending))
        .route("/api/v1/spending/{id}", get(api_pages::spending_category))
        .route("/api/v1/income", get(api_pages::income))
        .route("/api/v1/income/year", get(api_pages::income_year))
        .route("/api/v1/spending/year", get(api_pages::spending_year))
        .route("/api/v1/income/{id}", get(api_pages::income_category))
        .route("/api/v1/investments", get(api_pages::investments))
        .route("/api/v1/rebalance", post(api_pages::save_rebalance))
        .route("/api/v1/hsa", get(api_pages::hsa))
        .route("/api/v1/loans", get(api_pages::loans))
        .route("/api/v1/accounts", get(api_pages::accounts))
        .route("/api/v1/accounts/{id}", get(api_pages::account))
        .route("/api/v1/accounts/arrange", post(accounts::arrange))
        .route("/api/v1/cards", get(rewards::cards))
        .route("/api/v1/contributions", get(contributions::show))
        .route("/api/v1/contributions/settings", post(contributions::save_settings))
        .route("/api/v1/contributions/sent/dismiss", post(contributions::dismiss_sent))
        .route("/api/v1/contributions/plan", post(contributions::save_plan))
        .route("/api/v1/contributions/share", post(contributions::save_share))
        .route("/api/v1/contributions/totals", post(contributions::save_total))
        .route("/api/v1/contributions/totals/{id}/delete", post(contributions::delete_total))
        .route("/api/v1/transactions/{id}/contribution/split", post(contributions::split))
        .route("/api/v1/transactions/{id}/contribution", get(contributions::one).post(contributions::choose))
        .route("/api/v1/cards/{id}", post(rewards::save))
        .route("/api/v1/categories", get(api_pages::categories))
        .route("/api/v1/settings", get(api_pages::settings))
        .route("/api/v1/demo/lock", get(auth::demo_lock_status).post(auth::demo_lock_settings))
        .route("/api/v1/demo/lock/start", post(auth::demo_lock_start))
        .route("/api/v1/demo/explore", post(auth::explore))
        .route("/api/v1/demo/leave/options", post(auth::login_options))
        .route("/api/v1/demo/leave", post(auth::demo_leave))
        .route("/api/v1/sidebar", get(api_v1::sidebar))
        .route("/api/v1/rules/{id}/toggle", post(organize::toggle_rule))
}

/// The old server-rendered pages now live in the React app; their addresses
/// (bookmarks, links from the remaining server pages) go to the same screen there.
fn to_app(page: &'static str) -> impl Fn(axum::extract::RawQuery) -> std::future::Ready<axum::response::Redirect> + Clone + Send + Sync + 'static {
    move |q| std::future::ready(axum::response::Redirect::to(&format!("/app/#/{page}{}", q.0.map(|q| format!("?{q}")).unwrap_or_default())))
}

fn to_app_id(page: &'static str) -> impl Fn(axum::extract::Path<String>, axum::extract::RawQuery) -> std::future::Ready<axum::response::Redirect> + Clone + Send + Sync + 'static {
    move |id, q| {
        // Ids are numbers or UUIDs; anything else goes to the list.
        let id = Some(id.0).filter(|i| i.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).map(|i| format!("/{i}")).unwrap_or_default();
        std::future::ready(axum::response::Redirect::to(&format!("/app/#/{page}{id}{}", q.0.map(|q| format!("?{q}")).unwrap_or_default())))
    }
}
