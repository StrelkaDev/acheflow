use super::{
    super::{get_session, pair_device, restore_session},
    NetworkContent,
};
use crate::{
    localization::{tr, tr_text},
    server_settings::ActionButton,
};
use acheflow_media_api::{
    access::{Permission, Session},
    server_membership::ServerConnection,
};
use dioxus_native::prelude::*;

fn can_manage(session: &Session, coordinator_id: &str) -> bool {
    session.server_id == coordinator_id
        && session
            .device
            .permissions
            .contains(&Permission::AccessManage)
}

#[component]
pub(super) fn CoordinatorAccess(
    url: String,
    expected_id: String,
    endpoint: String,
    local_id: String,
    section: &'static str,
    current: ServerConnection,
    stale: bool,
    onchanged: Callback<()>,
    ondevices: Callback<()>,
) -> Element {
    let mut session = use_signal(|| None::<Session>);
    let mut finished_probe = use_signal(|| false);
    let mut probe_error = use_signal(String::new);
    let mut login_error = use_signal(String::new);
    let mut name = use_signal(String::new);
    let mut code = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut login_generation = use_signal(|| 0u64);
    let access_url = format!("{url}/api/access");
    let session_url = format!("{access_url}/session");
    let probe_id = expected_id.clone();
    use_resource(move || {
        let endpoint = session_url.clone();
        let expected_id = probe_id.clone();
        async move {
            let restore_error = restore_session(endpoint.clone()).await;
            loop {
                let generation = *login_generation.peek();
                if !*busy.peek() {
                    let result = get_session(&endpoint).await;
                    if generation == *login_generation.peek() && !*busy.peek() {
                        match result {
                            Ok(Some(found)) if found.server_id != expected_id => {
                                session.set(None);
                                probe_error.set(
                                    "The coordinator identity does not match the saved server."
                                        .into(),
                                );
                            }
                            Ok(found) => {
                                if *session.peek() != found {
                                    session.set(found);
                                }
                                probe_error.set(restore_error.clone().unwrap_or_default());
                            }
                            Err(error) => {
                                session.set(None);
                                probe_error.set(error.message);
                            }
                        }
                        finished_probe.set(true);
                    }
                }
                crate::scene_preview::pause(5000).await;
            }
        }
    });

    let pair_url = format!("{access_url}/pair");
    let pair_id = expected_id.clone();
    let sign_in = move |_| {
        if *busy.peek() {
            return;
        }
        let endpoint = pair_url.clone();
        let expected_id = pair_id.clone();
        let code_value = code.peek().trim().to_owned();
        let device_name = name.peek().trim().to_owned();
        code.set(String::new());
        login_error.set(String::new());
        busy.set(true);
        *login_generation.write() += 1;
        spawn(async move {
            match pair_device(&endpoint, code_value, device_name, Some(&expected_id)).await {
                Ok(authorized) => {
                    probe_error.set(String::new());
                    session.set(Some(authorized));
                    finished_probe.set(true);
                }
                Err(error) => login_error.set(error),
            }
            busy.set(false);
        });
    };

    #[cfg(not(target_arch = "wasm32"))]
    let browser_login = super::super::browser_login::use_browser_login(
        url.clone(),
        expected_id.clone(),
        name,
        busy,
        login_generation,
        login_error,
        session,
    );
    #[cfg(target_arch = "wasm32")]
    let browser_login = rsx! {};
    let observed = session();
    let manager = observed
        .as_ref()
        .is_some_and(|session| can_manage(session, &expected_id));
    rsx! {
        if section=="Devices" {
            section {class:"access-card access-servers-card network-card",
                div {class:"access-card-heading",
                    h3 {{tr("Coordinator access")}}
                    p {"{url}"}
                }
                if manager {
                    p {role:"status", {tr("Signed in to the coordinator with access management permission.")}}
                } else {
                    if !finished_probe() {
                        p {role:"status", {tr("Checking coordinator access…")}}
                    } else {
                        div {class:"access-connect-form",
                            if observed.is_some() {
                                p {role:"status", {tr("Your coordinator session cannot manage access.")}}
                            }
                            label {class:"field", span {{tr("Device name")}}
                                input {r#type:"text", maxlength:80, value:name(), disabled:busy(),
                                    oninput:move |event| name.set(event.value())}
                            }
                            {browser_login}
                            strong {{tr("Sign in with an invitation code")}}
                            ol {class:"network-sign-in-steps",
                                li {{tr("Open the coordinator at the address above and sign in as an administrator.")}}
                                li {{tr("On the coordinator, open Network → Participants → Invite a participant. Under Customize permissions, enable Manage device access and create an invitation.")}}
                                li {{tr("Return here, enter a name for this device and paste the invitation code.")}}
                            }
                            label {class:"field", span {{tr("Coordinator device invitation")}}
                                input {r#type:"password", maxlength:64, autocomplete:"off", value:code(), disabled:busy(),
                                    oninput:move |event| code.set(event.value())}
                            }
                            ActionButton {class:"primary",
                                disabled:busy() || name.read().trim().is_empty() || code.read().trim().is_empty(),
                                onclick:sign_in, {tr("Sign in to coordinator")}
                            }
                        }
                    }
                    if !probe_error.read().is_empty() {
                        p {class:"access-error", role:"alert", {tr_text(probe_error())}}
                    }
                    if !login_error.read().is_empty() {
                        p {class:"access-error", role:"alert", {tr_text(login_error())}}
                    }
                }
            }
        }
        NetworkContent {
            endpoint, local_id, section, current, stale,
            coordinator:Some(url.clone()),
            coordinator_manager:manager.then(||format!("{url}/api/server-membership")),
            onchanged, ondevices,
        }
    }
}
