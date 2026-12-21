//! Browser approval never returns a credential. Only the requesting desktop can redeem it.
use super::*;
use acheflow_media_api::access::{BrowserLogin, BrowserLoginRequest, PairResponse};
use axum::response::Html;

pub(super) const START: &str = "/api/access/browser-login/start";
pub(super) const POLL: &str = "/api/access/browser-login/poll";
pub(super) const REVIEW: &str = "/api/access/browser-login/review";

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new()
        .route("/device-login", get(page))
        .route("/device-login.js", get(script))
        .route(START, post(start))
        .route(POLL, post(poll))
        .route(REVIEW, post(review))
        .layer(axum::extract::DefaultBodyLimit::max(1024))
}

async fn page() -> impl IntoResponse {
    (
        [
            ("cache-control", "no-store"),
            ("referrer-policy", "no-referrer"),
            (
                "content-security-policy",
                "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            ),
        ],
        Html(include_str!("device_login.html")),
    )
}

async fn script() -> impl IntoResponse {
    (
        [
            ("content-type", "text/javascript; charset=utf-8"),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
        ],
        include_str!("device_login.js"),
    )
}

async fn start(
    State(access): State<Arc<Access>>,
    peer: Result<ConnectInfo<SocketAddr>, axum::extract::rejection::ExtensionRejection>,
    Json(request): Json<BrowserLoginRequest>,
) -> Result<Json<BrowserLogin>, Error> {
    let peer = peer
        .ok()
        .map(|p| p.0.ip().to_string())
        .unwrap_or_else(|| "local".into());
    access.registry.begin_login(request, &peer, now()).map(Json)
}

async fn poll(
    State(access): State<Arc<Access>>,
    Json(login): Json<BrowserLogin>,
) -> Result<Json<Option<PairResponse>>, Error> {
    access.registry.poll_login(login, now()).map(Json)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    id: String,
    decision: Option<bool>,
    device_id: Option<String>,
}

async fn review(
    State(access): State<Arc<Access>>,
    Extension(actor): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<Review>,
) -> Result<Json<serde_json::Value>, Error> {
    // Limit approval to a same-origin cookie session. Never accept a bearer
    // token or an unrelated configured UI origin for this operation.
    if headers.contains_key(header::AUTHORIZATION)
        || !headers.contains_key(header::ORIGIN)
        || !origin_allowed(&headers, &BTreeSet::new())
        || headers
            .get("sec-fetch-site")
            .is_some_and(|value| value != "same-origin")
        || (request.decision.is_some() && request.device_id.as_ref() != Some(&actor.0.device.id))
    {
        return Err(denied());
    }
    let name = access
        .registry
        .review_login(&actor.0, &request.id, request.decision, now())?;
    Ok(Json(serde_json::json!({
        "name": name, "profile": actor.0.user.name, "device_id": actor.0.device.id,
    })))
}

#[cfg(test)]
mod tests;
