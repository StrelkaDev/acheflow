//! Public server execution configuration. Credentials never belong in these DTOs.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerIntegration {
    pub enabled: bool,
    pub application: String,
    pub account_id: String,
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized_channel_id: Option<String>,
    #[serde(default)]
    pub config: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ServerProviderStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub provider: String,
    pub name: String,
    pub state: String,
    pub account_id: Option<String>,
    pub channel_id: Option<String>,
    pub generation: u64,
    #[serde(default)]
    pub server_owned: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub setting_options: BTreeMap<String, Vec<acheflow_extension_api::SettingOption>>,
}

// Intentionally no Debug: credentials are submitted only to an explicitly trusted server.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectServerAccount {
    pub workspace_id: String,
    pub expected_revision: u64,
    pub trust_server: bool,
    pub expected_account: String,
    pub channel_id: String,
    pub config: BTreeMap<String, String>,
    pub credentials: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisconnectServerAccount {
    pub workspace_id: String,
    pub expected_revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerAccountConnected {
    pub revision: u64,
    pub binding: ServerIntegration,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigureServerIntegration {
    pub workspace_id: String,
    pub expected_revision: u64,
    pub enabled: bool,
    /// Omit to keep the current target. An empty value selects the verified account's channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    pub config: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ServerIntegrationSettings {
    pub workspace_id: Option<String>,
    pub revision: u64,
    pub binding: Option<ServerIntegration>,
}
