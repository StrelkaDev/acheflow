//! Explicit trusted-server connection. No caller-supplied storage or account identity is trusted.
use super::*;
use acheflow_client::catalog::Installed;
use acheflow_client::server_account::{ServerAccount, authorization};
use acheflow_media_api::{server_provider::*, workspace::Workspace};

fn check(
    access: &Access,
    actor: &Principal,
    workspace: &str,
    revision: u64,
) -> Result<Workspace, Error> {
    let current = Principal(access.registry.current(&actor.0, now())?);
    if !current.server_accounts() {
        return Err(denied());
    }
    let (actual, saved) = access.host.runtime.saved_state();
    if actual != revision {
        return Err(Error(
            409,
            "Workspace changed. Refresh before connecting an account.",
        ));
    }
    saved.filter(|w| w.id == workspace).ok_or(Error(
        409,
        "Select the server workspace before connecting an account.",
    ))
}
pub(super) async fn connect(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(provider): Path<String>,
    Json(mut request): Json<ConnectServerAccount>,
) -> Result<Json<ServerAccountConnected>, Error> {
    if !request.trust_server {
        return Err(Error(
            400,
            "Confirm that you trust this server with the account.",
        ));
    }
    let (installed, mut proposed) = {
        let _command = access.host.command_lock.lock().await;
        let workspace = check(
            &access,
            &principal,
            &request.workspace_id,
            request.expected_revision,
        )?;
        (approved_provider(&access, &provider)?, workspace)
    };
    let selection = installed.manifest.server_channel();
    selection.apply_setting(&request.channel_id, &mut request.config);
    if request.config.len() > 32
        || request.config.iter().any(|(key, value)| {
            installed
                .manifest
                .settings
                .iter()
                .find(|s| s.id == *key)
                .is_none_or(|s| {
                    s.secret || value.len() > s.max_length || value.chars().any(char::is_control)
                })
        })
        || request.expected_account.is_empty()
        || request.expected_account.len() > 128
    {
        return Err(Error(422, "Invalid account settings."));
    }
    if !matches!(
        selection,
        acheflow_extension_api::integration::ServerChannel::Authorized { .. }
    ) && !acheflow_extension_api::integration::valid_id(&request.channel_id, 128)
    {
        return Err(Error(422, "Invalid server channel settings."));
    }
    let installation = provider_identity(&installed)?;
    let verified = verify(
        &access,
        &installed,
        request.config.clone(),
        request.credentials,
        &request.expected_account,
    )
    .await?;
    let channel_id = match selection {
        acheflow_extension_api::integration::ServerChannel::Authorized {
            allow_override: true,
        } if !request.channel_id.is_empty() => tokio::time::timeout(
            std::time::Duration::from_secs(8),
            verified.resolve_channel(&installed.manifest, &request.config, &request.channel_id),
        )
        .await
        .map_err(|_| Error(504, "Channel lookup timed out."))?
        .map_err(|error| Error(422, error))?,
        acheflow_extension_api::integration::ServerChannel::Authorized { .. } => verified
            .channel_id()
            .ok_or(Error(
                422,
                "The platform did not return the authorized channel.",
            ))?
            .to_owned(),
        _ => request.channel_id,
    };
    let binding = ServerIntegration {
        enabled: true,
        application: registry::random(16)?,
        account_id: request.expected_account.clone(),
        channel_id,
        authorized_channel_id: verified.channel_id().map(str::to_owned),
        config: request.config.clone(),
    };
    prepare(&mut proposed, &provider, &binding);
    crate::live::validate(&proposed).map_err(|_| Error(422, "Invalid server channel settings."))?;
    crate::workspace_extensions::validate_public_settings(&access.host, &proposed)
        .map_err(|_| Error(422, "Invalid server provider settings."))?;
    complete(
        &access,
        &principal,
        PendingAccount {
            workspace: request.workspace_id,
            revision: request.expected_revision,
            provider,
            binding,
            installation,
        },
        verified,
        &SystemStore,
    )
    .await
}
// Call while holding command_lock, which also guards package replacement.
fn approved_provider(access: &Access, id: &str) -> Result<Installed, Error> {
    if !access.host.package_execution_allowed(id) {
        return Err(Error(
            403,
            "Approve this server package before authorizing it.",
        ));
    }
    access
        .host
        .provider(id)
        .ok_or(Error(404, "Provider is not installed on this server."))
}

fn provider_identity(installed: &Installed) -> Result<[u8; 32], Error> {
    let manifest = serde_json::to_vec(&installed.manifest)
        .map_err(|_| Error(503, "Cannot identify the installed provider."))?;
    let mut fingerprint = openssl::sha::Sha256::new();
    fingerprint.update(&openssl::sha::sha256(&manifest));
    fingerprint.update(&installed.module);
    Ok(fingerprint.finish())
}

async fn verify(
    access: &Access,
    installed: &Installed,
    config: std::collections::BTreeMap<String, String>,
    credentials: std::collections::BTreeMap<String, String>,
    expected_account: &str,
) -> Result<authorization::AuthorizedAccount, Error> {
    if config.len() > 32
        || config.iter().any(|(key, value)| {
            installed
                .manifest
                .settings
                .iter()
                .find(|s| s.id == *key)
                .is_none_or(|s| {
                    s.secret || value.len() > s.max_length || value.chars().any(char::is_control)
                })
        })
        || !acheflow_extension_api::integration::valid_id(expected_account, 128)
    {
        return Err(Error(422, "Invalid account settings."));
    }
    let _validation = access
        .account_checks
        .try_acquire()
        .map_err(|_| Error(429, "Another account is being checked. Try again shortly."))?;
    let verified = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        authorization::authorize(
            installed.manifest.clone(),
            &installed.module,
            config,
            credentials,
        ),
    )
    .await
    .map_err(|_| Error(504, "Account validation timed out."))?
    .map_err(|_| {
        Error(
            422,
            "The server could not verify this account. Reauthorize it and check its permissions.",
        )
    })?;
    if verified.account_id() != expected_account {
        return Err(Error(
            422,
            "The platform confirmed a different account. Reauthorize and try again.",
        ));
    }
    Ok(verified)
}
struct PendingAccount {
    workspace: String,
    revision: u64,
    provider: String,
    binding: ServerIntegration,
    installation: [u8; 32],
}
trait AccountStore: Sync {
    fn save(
        &self,
        account: &authorization::AuthorizedAccount,
        server: &str,
        pending: &PendingAccount,
    ) -> Result<(), String>;
    fn remove(
        &self,
        server: &str,
        workspace: &str,
        provider: &str,
        binding: &ServerIntegration,
    ) -> Result<(), String>;
}
struct SystemStore;
impl AccountStore for SystemStore {
    fn save(
        &self,
        account: &authorization::AuthorizedAccount,
        server: &str,
        pending: &PendingAccount,
    ) -> Result<(), String> {
        account.save(
            server,
            &pending.workspace,
            &pending.provider,
            &pending.binding.application,
        )
    }
    fn remove(
        &self,
        server: &str,
        workspace: &str,
        provider: &str,
        binding: &ServerIntegration,
    ) -> Result<(), String> {
        ServerAccount::remove(
            server,
            workspace,
            provider,
            &binding.application,
            &binding.account_id,
        )
    }
}
async fn complete(
    access: &Access,
    principal: &Principal,
    pending: PendingAccount,
    verified: authorization::AuthorizedAccount,
    store: &impl AccountStore,
) -> Result<Json<ServerAccountConnected>, Error> {
    let _command = access.host.command_lock.lock().await;
    let previous = check(access, principal, &pending.workspace, pending.revision)?;
    let installed = approved_provider(access, &pending.provider)?;
    if provider_identity(&installed)? != pending.installation {
        return Err(Error(
            409,
            "Server package changed. Reauthorize this account.",
        ));
    }
    if verified.account_id() != pending.binding.account_id {
        return Err(Error(
            422,
            "The verified account does not match this binding.",
        ));
    }
    let server = access.registry.server_id();
    store.save(&verified, &server, &pending)
        .map_err(|_| Error(503, "Cannot save the account in the server credential store. The local account is unchanged."))?;
    let saved = access
        .host
        .runtime
        .update_workspace(&pending.workspace, |workspace| {
            if workspace.edit_revision != pending.revision {
                return Err("conflict: workspace changed".into());
            }
            prepare(workspace, &pending.provider, &pending.binding);
            Ok(())
        });
    if saved.is_err() {
        if store
            .remove(
                &server,
                &pending.workspace,
                &pending.provider,
                &pending.binding,
            )
            .is_err()
        {
            eprintln!("Unused server account slot could not be removed");
        }
        return Err(Error(
            503,
            "Cannot save the server workspace. The previous account is unchanged.",
        ));
    }
    // Reconcile fences and joins the old collector before it can use new credentials.
    access.host.providers.reconcile(&access.host).await;
    if let Some(old) = previous.server_integrations.get(&pending.provider) {
        // Older slots are retained if the OS vault cannot remove them; never roll back a live replacement.
        if store
            .remove(&server, &pending.workspace, &pending.provider, old)
            .is_err()
        {
            eprintln!("Retired server account slot could not be removed");
        }
    }
    Ok(Json(ServerAccountConnected {
        revision: access.host.runtime.saved_state().0,
        binding: pending.binding,
    }))
}
fn prepare(workspace: &mut Workspace, provider: &str, binding: &ServerIntegration) {
    let old = workspace
        .server_integrations
        .insert(provider.into(), binding.clone());
    if let Some(old) = old
        .filter(|old| old.account_id != binding.account_id || old.channel_id != binding.channel_id)
    {
        workspace.client_capabilities.retain(|grant| {
            grant.provider != provider
                || grant.account_id != old.account_id
                || grant.channel_id != old.channel_id
        });
    }
}
pub(super) async fn disconnect(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(provider): Path<String>,
    Json(request): Json<DisconnectServerAccount>,
) -> Result<StatusCode, Error> {
    disconnect_with(&access, &principal, &provider, request, &SystemStore).await
}
async fn disconnect_with(
    access: &Access,
    principal: &Principal,
    provider: &str,
    request: DisconnectServerAccount,
    store: &impl AccountStore,
) -> Result<StatusCode, Error> {
    let _command = access.host.command_lock.lock().await;
    let workspace = check(
        access,
        principal,
        &request.workspace_id,
        request.expected_revision,
    )?;
    let old = workspace
        .server_integrations
        .get(provider)
        .ok_or(Error(404, "Server account is not connected."))?;
    access
        .host
        .providers
        .stop_provider(&access.host, provider)
        .await;
    if let Err(error) = check(
        access,
        principal,
        &request.workspace_id,
        request.expected_revision,
    ) {
        access.host.providers.reconcile(&access.host).await;
        return Err(error);
    }
    let result = store.remove(&access.registry.server_id(), &workspace.id, provider, old);
    // Keep the server-owned binding reserved; disconnect must not restart a client's collector.
    access.host.providers.reconcile(&access.host).await;
    result.map_err(|_| {
        Error(
            503,
            "Cannot remove the account from the server credential store.",
        )
    })?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;

/// Only public declarations and approved WASM, never persisted account state.
pub(super) async fn catalog(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Vec<acheflow_extension_api::integration::GuestManifest>>, Error> {
    let current = access.registry.current(&principal.0, now())?;
    if !current.device.permissions.contains(&P::ExtensionsConfigure) {
        return Err(denied());
    }
    Ok(Json(
        access
            .host
            .provider_catalog
            .read()
            .unwrap()
            .installed
            .values()
            .map(|p| p.manifest.clone())
            .collect(),
    ))
}
pub(super) async fn module(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(provider): Path<String>,
) -> Result<axum::response::Response, Error> {
    let _command = access.host.command_lock.lock().await;
    let current = Principal(access.registry.current(&principal.0, now())?);
    if !current.server_accounts() {
        return Err(denied());
    }
    let installed = approved_provider(&access, &provider)?;
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/wasm")],
        installed.module,
    )
        .into_response())
}

pub(super) async fn configure(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(provider): Path<String>,
    Json(request): Json<ConfigureServerIntegration>,
) -> Result<Json<ServerAccountConnected>, Error> {
    let mut _command = access.host.command_lock.lock().await;
    let current = Principal(access.registry.current(&principal.0, now())?);
    if !current.allows(P::ExtensionsConfigure) {
        return Err(denied());
    }
    let (revision, saved) = access.host.runtime.saved_state();
    if revision != request.expected_revision {
        return Err(Error(409, "Server settings changed."));
    }
    let mut workspace = saved
        .filter(|w| w.id == request.workspace_id)
        .ok_or(Error(409, "The server workspace changed."))?;
    let previous = workspace
        .server_integrations
        .get(&provider)
        .ok_or(Error(404, "Connect a server account first."))?;
    let target = request
        .channel_id
        .as_deref()
        .map(|channel| {
            if channel.is_empty() {
                previous.authorized_channel_id.as_deref().ok_or(Error(
                    422,
                    "Reconnect the server account to select its authorized channel.",
                ))
            } else {
                Ok(channel)
            }
        })
        .transpose()?;
    let installed = access.host.provider(&provider);
    let resolve_target = target.is_some_and(|target| {
        installed
            .as_ref()
            .and_then(|provider| provider.manifest.target_channel_lookup())
            .is_some_and(|lookup| !lookup.is_channel_id(target))
    });
    let channel_changed =
        resolve_target || target.is_some_and(|channel| channel != previous.channel_id);
    if (previous.enabled != request.enabled || channel_changed) && !current.allows(P::ExtensionsRun)
    {
        return Err(denied());
    }
    if request.enabled && !previous.enabled && !access.host.package_execution_allowed(&provider) {
        return Err(denied());
    }
    let mut binding = previous.clone();
    // Application identity chooses a credential slot and cannot be changed by a
    // settings write. Reauthorization is required for a different application.
    let selection = installed
        .as_ref()
        .map(|provider| provider.manifest.server_channel())
        .unwrap_or_default();
    if channel_changed
        && !matches!(
            &selection,
            acheflow_extension_api::integration::ServerChannel::Authorized {
                allow_override: true
            } | acheflow_extension_api::integration::ServerChannel::Setting { .. }
                | acheflow_extension_api::integration::ServerChannel::Manual
        )
    {
        return Err(Error(422, "This account determines the monitored channel."));
    }
    let setup = installed
        .as_ref()
        .and_then(|provider| provider.manifest.application_setup.as_ref());
    let application_changed = binding.config.get("client_id") != request.config.get("client_id")
        || setup.is_some_and(|app| {
            app.settings
                .iter()
                .any(|id| binding.config.get(id) != request.config.get(id))
        });
    if application_changed {
        return Err(Error(
            409,
            "Reauthorize the server account after changing its application settings.",
        ));
    }
    if let Some(channel) = target
        && channel_changed
    {
        binding.channel_id = if resolve_target {
            let installed = approved_provider(&access, &provider)?;
            let fingerprint = provider_identity(&installed)?;
            let account = ServerAccount::load(
                &access.registry.server_id(),
                &request.workspace_id,
                &provider,
                &binding.application,
                &binding.account_id,
            )
            .map_err(|_| Error(503, "Cannot open the server credential store."))?
            .ok_or(Error(
                422,
                "Reconnect the server account to look up this channel.",
            ))?;
            let _validation = access
                .account_checks
                .try_acquire()
                .map_err(|_| Error(429, "Another account is being checked. Try again shortly."))?;
            drop(_command);
            let resolved = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                account.resolve_channel(&installed.manifest, &binding.config, channel),
            )
            .await
            .map_err(|_| Error(504, "Channel lookup timed out."))?
            .map_err(|error| Error(422, error))?;
            _command = access.host.command_lock.lock().await;
            check(
                &access,
                &principal,
                &request.workspace_id,
                request.expected_revision,
            )?;
            if provider_identity(&approved_provider(&access, &provider)?)? != fingerprint {
                return Err(Error(409, "Server package changed. Try again."));
            }
            resolved
        } else {
            if !acheflow_extension_api::integration::valid_id(channel, 128) {
                return Err(Error(422, "Invalid server channel settings."));
            }
            channel.to_owned()
        };
    }
    binding.enabled = request.enabled;
    binding.config = request.config;
    selection.apply_setting(&binding.channel_id, &mut binding.config);
    let result = binding;
    prepare(&mut workspace, &provider, &result);
    crate::providers::validate(&access.host, &workspace)
        .map_err(|_| Error(422, "Invalid server provider settings."))?;
    crate::live::validate(&workspace).map_err(|_| Error(422, "Invalid server settings."))?;
    access
        .host
        .runtime
        .update_workspace(&request.workspace_id, |w| {
            prepare(w, &provider, &result);
            Ok(())
        })
        .map_err(|_| Error(409, "Server settings changed."))?;
    access.host.providers.reconcile(&access.host).await;
    Ok(Json(ServerAccountConnected {
        revision: access.host.runtime.saved_state().0,
        binding: result,
    }))
}

pub(super) async fn settings(
    State(access): State<Arc<Access>>,
    Extension(principal): Extension<Principal>,
    Path(provider): Path<String>,
) -> Result<Json<ServerIntegrationSettings>, Error> {
    let current = access.registry.current(&principal.0, now())?;
    if !current.device.permissions.contains(&P::ExtensionsConfigure) {
        return Err(denied());
    }
    if access.host.provider(&provider).is_none() {
        return Err(Error(404, "Provider is not installed on this server."));
    }
    let (revision, workspace) = access.host.runtime.saved_state();
    Ok(Json(ServerIntegrationSettings {
        workspace_id: workspace.as_ref().map(|w| w.id.clone()),
        revision,
        binding: workspace.and_then(|w| w.server_integrations.get(&provider).cloned()),
    }))
}
