use super::*;
use crate::access::tests::Directory;
use serde_json::{Value, json};
use tower::ServiceExt;

fn setup() -> (Directory, Arc<Access>, Router, String) {
    let dir = Directory::new();
    let access = Access::open(dir.path(), crate::control::ControlHost::infrastructure()).unwrap();
    let owner = dir.owner();
    let app = access.protect(access.routes());
    (dir, access, app, owner)
}

async fn post_json(
    app: &Router,
    path: &str,
    body: Value,
    browser: Option<(&str, &str)>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("host", "coordinator.example")
        .header("content-type", "application/json")
        .header("x-acheflow-request", "1");
    if let Some((token, origin)) = browser {
        request = request
            .header("cookie", format!("{COOKIE}={token}"))
            .header("origin", origin);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    assert!(response.headers().get(header::SET_COOKIE).is_none());
    if status.is_success() {
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn browser_login_requires_explicit_same_origin_approval_and_single_use_secret() {
    let (_dir, access, app, owner) = setup();
    let now = now();
    let registry = &access.registry;
    let admin = registry.authenticate(&owner, now).unwrap();
    let grants = BTreeSet::from([P::AccessManage, P::ChatRead]);
    let invite = registry.invite(&admin, grants.clone(), now).unwrap();
    let browser = registry.pair(&invite.code, "Browser", "peer", now).unwrap();
    let token = browser.token.unwrap();
    let same = Some((token.as_str(), "https://coordinator.example"));
    let request = json!({"server_id":access.server_id(), "name":"New desktop"});
    assert_eq!(
        post_json(&app, START, request.clone(), same).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, login) = post_json(&app, START, request, None).await;
    assert_eq!(status, StatusCode::OK);
    let review = json!({"id":login["id"]});
    assert_eq!(
        post_json(&app, REVIEW, review.clone(), None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json(
            &app,
            REVIEW,
            review.clone(),
            Some((&token, "https://other.example"))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, details) = post_json(&app, REVIEW, review, same).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(details["profile"], browser.session.user.name);
    assert_eq!(details["name"], "New desktop");
    assert!(details.get("secret").is_none());
    assert_eq!(
        post_json(&app, POLL, login.clone(), None).await,
        (StatusCode::OK, Value::Null)
    );
    let approve = json!({"id":login["id"], "device_id":details["device_id"], "decision":true});
    assert_eq!(
        post_json(
            &app,
            REVIEW,
            approve.clone(),
            Some((&owner, "https://coordinator.example"))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_json(&app, REVIEW, approve.clone(), same).await.0,
        StatusCode::OK
    );
    assert_eq!(
        post_json(&app, REVIEW, approve, same).await.0,
        StatusCode::GONE
    );
    let mut wrong = login.clone();
    wrong["secret"] = json!("ab".repeat(32));
    assert_eq!(post_json(&app, POLL, wrong, None).await.0, StatusCode::GONE);
    let (status, paired) = post_json(&app, POLL, login.clone(), None).await;
    assert_eq!(status, StatusCode::OK);
    let session = registry
        .authenticate(paired["token"].as_str().unwrap(), now)
        .unwrap();
    assert_eq!(session.user, browser.session.user);
    assert_eq!(session.device.permissions, grants);
    assert_ne!(session.device.id, browser.session.device.id);
    assert_eq!(post_json(&app, POLL, login, None).await.0, StatusCode::GONE);
}

#[test]
fn browser_login_rechecks_authority_decline_expiry_and_limits() {
    let (_dir, access, _app, owner) = setup();
    let now = now();
    let registry = &access.registry;
    let admin = registry.authenticate(&owner, now).unwrap();
    let begin = || {
        registry.begin_login(
            BrowserLoginRequest {
                name: "Desktop".into(),
                server_id: access.server_id(),
            },
            "desktop",
            now,
        )
    };
    let device = |permission| {
        let invite = registry
            .invite(&admin, BTreeSet::from([permission]), now)
            .unwrap();
        registry
            .pair(&invite.code, "Browser", "browser", now)
            .unwrap()
            .session
    };
    let reader = device(P::ChatRead);
    let manager = device(P::AccessManage);
    let first = begin().unwrap();
    assert!(
        registry
            .review_login(&reader, &first.id, Some(true), now)
            .is_err()
    );
    registry
        .review_login(&manager, &first.id, Some(false), now)
        .unwrap();
    assert!(registry.poll_login(first, now).is_err());
    let second = begin().unwrap();
    registry
        .review_login(&manager, &second.id, Some(true), now)
        .unwrap();
    registry.revoke(&admin, &manager.device.id, now).unwrap();
    assert!(registry.poll_login(second, now).is_err());
    let third = begin().unwrap();
    registry
        .review_login(&admin, &third.id, Some(true), now)
        .unwrap();
    assert!(registry.poll_login(third, now + 300_000).is_err());
    for _ in 3..10 {
        begin().unwrap();
    }
    assert_eq!(begin().err().unwrap().status(), 429);
}
