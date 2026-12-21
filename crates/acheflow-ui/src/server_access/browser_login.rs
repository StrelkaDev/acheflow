//! Approval and polling use distinct channels. Only the public request ID reaches the browser.
use super::{ActionButton, P, PairResponse, Session, decode, tr, trf};
use acheflow_media_api::access::{BrowserLogin, BrowserLoginRequest};
use dioxus_native::prelude::*;
use std::time::Duration;

fn approval_url(base: &str, expected: &str, login: &BrowserLogin) -> Result<String, String> {
    if login.server_id != expected
        || login.id.len() != 32
        || !login.id.bytes().all(|b| b.is_ascii_hexdigit())
        || login.secret.len() != 64
        || !login.secret.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid coordinator sign-in request.".into());
    }
    Ok(format!("{base}/device-login#{}", login.id))
}

async fn sign_in(
    url: String,
    expected: String,
    name: String,
    mut challenge: Signal<String>,
) -> Result<Session, String> {
    let base = acheflow_client::access::base(&format!("{url}/api/access"))?;
    let client = acheflow_client::access::client()?;
    let post = |action: &str| {
        client
            .post(format!("{base}/api/access/browser-login/{action}"))
            .header("x-acheflow-request", "1")
            .timeout(Duration::from_secs(8))
    };
    let login: BrowserLogin = decode(
        post("start")
            .json(&BrowserLoginRequest {
                server_id: expected.clone(),
                name,
            })
            .send()
            .await
            .map_err(|_| "Cannot reach the server.")?,
    )
    .await?;
    let browser = approval_url(&base, &expected, &login)?;
    challenge.set(login.id[..8].to_ascii_uppercase());
    tokio::task::spawn_blocking(move || acheflow_client::browser::open(&browser))
        .await
        .map_err(|_| "Could not open the system browser.")??;
    let paired: PairResponse = tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let response = post("poll")
                .json(&login)
                .send()
                .await
                .map_err(|_| "Cannot reach the server.")?;
            if let Some(result) = decode::<Option<PairResponse>>(response).await? {
                return Ok::<_, String>(result);
            }
        }
    })
    .await
    .map_err(|_| "Browser sign-in was declined or expired.")??;
    challenge.set(String::new());
    if paired.session.server_id != expected
        || !paired.session.device.permissions.contains(&P::AccessManage)
    {
        return Err("Invalid coordinator sign-in request.".into());
    }
    let token = paired.token.ok_or("Invalid coordinator sign-in request.")?;
    crate::native_credentials::run(move || acheflow_client::access::remember(&base, &token))
        .await?;
    Ok(paired.session)
}

// Keep the task in the parent scope so switching network tabs does not
// leave manual sign-in disabled after a browser request is cancelled.
pub(super) fn use_browser_login(
    url: String,
    expected: String,
    name: Signal<String>,
    mut busy: Signal<bool>,
    mut generation: Signal<u64>,
    mut error: Signal<String>,
    mut session: Signal<Option<Session>>,
) -> Element {
    let mut challenge = use_signal(String::new);
    let mut pending = use_signal(|| None::<dioxus_core::Task>);
    let start = move |_| {
        if *busy.peek() {
            return;
        }
        let name = name.peek().trim().to_owned();
        let url = url.clone();
        let expected = expected.clone();
        error.set(String::new());
        busy.set(true);
        *generation.write() += 1;
        pending.set(Some(spawn(async move {
            match sign_in(url, expected, name, challenge).await {
                Ok(authorized) => session.set(Some(authorized)),
                Err(message) => error.set(message),
            }
            challenge.set(String::new());
            busy.set(false);
            pending.set(None);
        })));
    };
    rsx! {
        ActionButton {class:"primary", disabled:busy() || name.read().trim().is_empty(),
            onclick:start, {tr("Sign in with browser")}
        }
        if !challenge.read().is_empty() {
            p {role:"status", {trf("Compare this code in your browser and approve sign-in within five minutes. Code {0}", &[&challenge()])}}
            ActionButton {onclick:move |_| {
                if let Some(task) = pending.take() {
                    task.cancel();
                    challenge.set(String::new());
                    busy.set(false);
                }
            }, {tr("Cancel browser sign-in")}}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_login_exposes_only_the_public_id_and_pins_the_coordinator() {
        let mut login = BrowserLogin {
            id: "ab".repeat(16),
            secret: "cd".repeat(32),
            server_id: "saved".into(),
        };
        let base = "https://coordinator.example/studio";
        assert_eq!(
            approval_url(base, "saved", &login).unwrap(),
            format!("{base}/device-login#{}", login.id)
        );
        assert!(approval_url(base, "foreign", &login).is_err());
        login.id = "invalid#request".into();
        assert!(approval_url(base, "saved", &login).is_err());
    }
}
