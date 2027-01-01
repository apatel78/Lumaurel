//! Runs the app on AWS Lambda. Two kinds of event reach the function: web
//! requests through its public Function URL, and the daily and catch-up syncs, which
//! EventBridge Scheduler sends straight to the function.

use std::net::{IpAddr, SocketAddr};

use axum::Router;
use axum::extract::ConnectInfo;
use axum::http::HeaderName;
use lambda_http::request::{LambdaRequest, RequestContext};
use lambda_http::{Adapter, RequestExt};
use lambda_runtime::{Error, LambdaEvent, service_fn};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::state::AppState;
use crate::sync::daily;
use crate::sync::policy::Trigger;
use crate::sync::runner::Runner;
use crate::web;

const FORWARDED_FOR: HeaderName = HeaderName::from_static("x-forwarded-for");

/// Answers events until Lambda shuts the instance down.
pub async fn run(st: AppState, static_dir: &str) -> Result<(), Error> {
    let app = web::router(st.clone(), static_dir);
    lambda_runtime::run(service_fn(move |event: LambdaEvent<Value>| handle(st.clone(), app.clone(), event))).await
}

pub async fn handle(st: AppState, app: Router, event: LambdaEvent<Value>) -> Result<Value, Error> {
    let (payload, context) = event.into_parts();
    // AWS adds requestContext to everything that comes through the public address,
    // whatever the visitor sends, so a web request can never pass for the sync event.
    if payload.get("requestContext").is_some() {
        let request: LambdaRequest = serde_json::from_value(payload)?;
        let app = app.map_request(trust_only_aws_for_the_address);
        let reply = Adapter::from(app).oneshot(LambdaEvent::new(request, context)).await?;
        return Ok(serde_json::to_value(reply)?);
    }
    let catch_up = payload == json!({ "task": "sync", "only": "behind" });
    if catch_up || payload == json!({ "task": "sync" }) {
        let runner = Runner::new(st.db.clone(), st.cfg.clone(), st.http.clone());
        // Awaited here, so the work is done before the invocation ends (Lambda freezes the instance
        // after it answers). If Lambda's time limit cuts it off anyway, every window already written
        // stays, the history download resumes from there, and its claims go stale in a few minutes.
        let result = if catch_up {
            let late = daily::behind(&st.db, 0).await?;
            if late.is_empty() {
                return Ok(json!({ "status": "skipped", "note": "Nothing is behind" }));
            }
            runner.run_only(Trigger::CatchUp, Some(&late)).await?
        } else {
            runner.run(Trigger::Cron).await?
        };
        // Not an error for Lambda: it would run everything again, and the run has already tried again itself.
        // (A database that can't be reached is one, above, and Lambda does retry that.)
        if !result.errors.is_empty() {
            tracing::error!("Sync {}: {}", result.status, result.errors.join("; "));
        }
        return Ok(serde_json::to_value(result)?);
    }
    Err("Unknown event".into())
}

/// Sign-in rate limits count attempts per address. X-Forwarded-For can carry
/// whatever a visitor typed, so drop it and use the address AWS saw.
fn trust_only_aws_for_the_address(mut req: lambda_http::Request) -> lambda_http::Request {
    let ip = match req.request_context_ref() {
        Some(RequestContext::ApiGatewayV2(c)) => c.http.source_ip.as_deref().and_then(|ip| ip.parse::<IpAddr>().ok()),
        _ => None,
    };
    req.headers_mut().remove(FORWARDED_FOR);
    if let Some(ip) = ip {
        req.extensions_mut().insert(ConnectInfo(SocketAddr::new(ip, 0)));
    }
    req
}
