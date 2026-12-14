use super::*;
use futures_util::{StreamExt, stream};

async fn fetch(
    client: &reqwest::Client,
    token: &str,
    endpoint: &str,
) -> Result<RecoveryPublication, Error> {
    let response = client
        .get(format!("{endpoint}{DIRECTORY_RECOVERY_CERTIFICATE_PATH}"))
        .timeout(Duration::from_secs(2))
        .header(DIRECTORY_MANAGED_ROLES_HEADER, "4")
        .header(DIRECTORY_VOTER_AUTHORITY_HEADER, "1")
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| offline())?;
    if !response.status().is_success() {
        return Err(offline());
    }
    read_limited_reply(response, MAX_DISCOVERY_REPLY).await
}

fn install(
    access: &Access,
    token: &str,
    anchor: &str,
    endpoint: &str,
    publication: RecoveryPublication,
) -> Result<DirectoryRecoveryStatus, Error> {
    let revision = publication.checkpoint.roster.revision;
    if access
        .registry
        .accept_recovered_directory(token, anchor, endpoint, publication)?
    {
        crate::desktop::log(format_args!(
            "Read-only network directory recovered through an anchor"
        ));
    }
    Ok(DirectoryRecoveryStatus {
        anchor_id: anchor.into(),
        endpoint: endpoint.into(),
        roster_revision: revision,
    })
}

pub(super) async fn read(
    access: &Access,
    token: &str,
    anchor: &str,
    endpoint: &str,
) -> Result<DirectoryRecoveryStatus, Error> {
    let publication = fetch(&access.membership_link.client, token, endpoint).await?;
    install(access, token, anchor, endpoint, publication)
}

pub(super) async fn discover(
    access: &Access,
    attempted: Option<&str>,
) -> Option<DirectoryRecoveryStatus> {
    let upstream = access
        .registry
        .upstream()
        .filter(|upstream| !upstream.revoked)?;
    let mut roster = upstream
        .roster
        .filter(|roster| roster.directory_quorum_active)?;
    if let Some(anchor) = attempted {
        roster.anchors.remove(anchor);
    }

    // Use only addresses already published by the pinned directory issuer.
    // The HTTP client also disables redirects, so an anchor cannot forward credentials.
    let client = access.membership_link.client.clone();
    let token = upstream.token.clone();
    let requests = stream::iter(roster.anchors)
        .map(move |(anchor, endpoint)| {
            let client = client.clone();
            let token = token.clone();
            async move {
                let publication = fetch(&client, &token, &endpoint).await;
                (anchor, endpoint, publication)
            }
        })
        .buffer_unordered(4);
    futures_util::pin_mut!(requests);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut selected = None;
    while let Ok(Some((anchor, endpoint, publication))) =
        tokio::time::timeout_at(deadline, requests.next()).await
    {
        let Ok(publication) = publication else {
            continue;
        };
        if let Ok(status) = install(access, &upstream.token, &anchor, &endpoint, publication) {
            selected = Some(status);
        }
    }
    selected
}
