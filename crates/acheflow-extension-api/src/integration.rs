//! Provider-neutral extension/domain contracts. See docs/extension-contract.md.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub help: String,
    #[serde(default = "setting_limit")]
    pub max_length: usize,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub toggle: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub live_options: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}
impl Default for Setting {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            help: String::new(),
            max_length: setting_limit(),
            secret: false,
            toggle: false,
            hidden: false,
            live_options: false,
            default_value: None,
        }
    }
}
fn setting_limit() -> usize {
    8192
}
/// Execution authority is explicit; server logic never receives provider I/O.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionSide {
    #[default]
    Server,
    Client,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestManifest {
    #[serde(default, skip_serializing_if = "crate::dependency::Contract::empty")]
    pub dependencies: crate::dependency::Contract,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contributions: Vec<crate::contributions::Definition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_types: Vec<crate::visual::SourceType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<crate::registration::Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_presentation: Option<ChatPresentation>,
    pub api_version: u32,
    #[serde(default)]
    pub module: String,
    #[serde(default = "crate::parts::default_entry_point")]
    pub entry_point: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<crate::parts::ExtensionParts>,
    #[serde(skip)]
    pub(crate) selected_host: Option<crate::parts::ExecutionHost>,
    #[serde(default)]
    pub execution_side: ExecutionSide,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub descriptors: Vec<crate::discovery::Descriptor>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported_actions: Option<Vec<String>>,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub secret_fields: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub subscriptions: Vec<String>,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub unique_viewers: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authentication: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application_setup: Option<crate::application_setup::ApplicationSetup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwarding: Vec<crate::forwarding::ForwardAction>,
}
/// How a provider selects the channel for a shared server connection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerChannel {
    #[default]
    Manual,
    Authorized {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_override: bool,
    },
    Setting {
        id: String,
    },
}

impl ServerChannel {
    pub fn setting_id(&self) -> Option<&str> {
        match self {
            Self::Setting { id } => Some(id),
            _ => None,
        }
    }

    pub fn apply_setting(
        &self,
        channel: &str,
        config: &mut std::collections::BTreeMap<String, String>,
    ) {
        if let Some(id) = self.setting_id() {
            config.insert(id.to_owned(), channel.to_owned());
        }
    }

    fn is_manual(&self) -> bool {
        matches!(self, Self::Manual)
    }
}

/// Bounded, inert presentation metadata; SVG markup and external assets are forbidden.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatPresentation {
    pub icon_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_origin: Option<String>,
    #[serde(default, skip_serializing_if = "ServerChannel::is_manual")]
    pub server_channel: ServerChannel,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server_channel_hint: String,
    #[serde(default)]
    pub help: String,
}
impl ChatPresentation {
    fn validate(&self) -> Result<(), String> {
        if self.icon_path.is_empty()
            || self.icon_path.len() > 4096
            || !self
                .icon_path
                .bytes()
                .all(|b| b.is_ascii_digit() || b"MmLlHhVvCcSsQqTtAaZz.,-+ ".contains(&b))
            || [&self.help, &self.server_channel_hint]
                .into_iter()
                .any(|text| text.len() > 1024 || text.chars().any(char::is_control))
            || self.player_origin.as_ref().is_some_and(|origin| {
                player_url(origin).is_none_or(|url| url.origin().ascii_serialization() != *origin)
            })
        {
            return Err("invalid chat presentation".into());
        }
        Ok(())
    }
}
impl GuestManifest {
    pub fn allows_player_url(&self, value: &str) -> bool {
        let Some(url) = player_url(value) else {
            return false;
        };
        self.chat_presentation
            .as_ref()
            .and_then(|chat| chat.player_origin.as_deref())
            == Some(url.origin().ascii_serialization().as_str())
    }

    pub fn target_channel_lookup(&self) -> Option<TargetChannelLookup> {
        let value = self.authentication.as_ref()?.get("target_channel")?;
        serde_json::from_value(value.clone()).ok()
    }

    pub fn server_channel(&self) -> ServerChannel {
        self.chat_presentation
            .as_ref()
            .map(|chat| chat.server_channel.clone())
            .unwrap_or_default()
    }

    pub fn settings_config(
        &self,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> std::collections::BTreeMap<String, String> {
        let mut config: std::collections::BTreeMap<_, _> = self
            .settings
            .iter()
            .filter_map(|s| s.default_value.clone().map(|v| (s.id.clone(), v)))
            .collect();
        config.extend(overrides.clone());
        config
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(version) = &self.version
            && (version.len() > 128 || semver::Version::parse(version).is_err())
        {
            return Err("invalid extension release version".into());
        }
        if self.parts.is_some() {
            return crate::parts::validate_package(self);
        }
        if self.parts_version.is_some() {
            return Err("parts_version requires declared extension parts".into());
        }
        if !crate::parts::valid_entry_point(&self.entry_point) {
            return Err("invalid WASM entry point".into());
        }
        self.dependencies.validate(self)?;
        self.validate_entries()?;
        crate::contributions::validate(self)?;
        crate::discovery::validate_part(self)?;
        crate::parts::validate_actions(self.supported_actions.as_deref())?;
        if self.source_types.len() > 16
            || (!self.source_types.is_empty() && self.execution_side != ExecutionSide::Server)
        {
            return Err("visual source types require a server logic extension".into());
        }
        let mut source_ids = std::collections::BTreeSet::new();
        for source in &self.source_types {
            source.validate()?;
            if !source_ids.insert(&source.id) {
                return Err("duplicate visual source type".into());
            }
        }
        if let Some(chat) = &self.chat_presentation {
            chat.validate()?;
            if let Some(id) = chat.server_channel.setting_id()
                && !self
                    .settings
                    .iter()
                    .any(|setting| setting.id == id && !setting.secret && !setting.toggle)
            {
                return Err("server channel must reference a public text setting".into());
            }
        }
        if self.api_version != crate::API_VERSION {
            return Err("unsupported extension API version".into());
        }
        if self.execution_side == ExecutionSide::Server
            && (!self.services.is_empty()
                || self.authentication.is_some()
                || !self.secret_fields.is_empty()
                || self.settings.iter().any(|s| s.secret)
                || self.capabilities.iter().any(|c| client_only_capability(c)))
        {
            return Err(
                "server logic extensions cannot request provider transport or credentials".into(),
            );
        }
        if matches!(self.id.as_str(), "acheflow" | "ui")
            || !valid_id(&self.id, 64)
            || self.id.contains([':', '.'])
            || self.name.is_empty()
            || self.name.len() > 128
        {
            return Err("invalid extension identity".into());
        }
        if self.module.is_empty() || self.module.contains(['/', '\\']) || self.module.contains("..")
        {
            return Err("extension module must be a local file name".into());
        }
        if self.capabilities.len() > 24
            || self.services.len() > 16
            || self.settings.len() > 32
            || self.subscriptions.len() > 32
            || self.secret_fields.len() > 32
        {
            return Err("extension manifest limit reached".into());
        }
        for capability in &self.capabilities {
            if !client_only_capability(capability)
                && !matches!(
                    capability.as_str(),
                    "chat"
                        | "service_call"
                        | "service_reply"
                        | "audience"
                        | "delete"
                        | "delivery"
                        | "device_action"
                        | "reward"
                        | "failure"
                        | "entry"
                        | "panel"
                        | "scene"
                        | "source"
                        | "channel"
                        | "poll"
                        | "donation"
                        | "interaction"
                        | "status"
                        | "storage"
                        | "read.chat"
                        | "read.audience"
                        | "read.poll"
                        | "read.donation"
                        | "read.interaction"
                )
            {
                return Err("unknown extension capability".into());
            }
        }
        if self
            .secret_fields
            .iter()
            .any(|(key, path)| !valid_id(key, 64) || !path.starts_with('/') || path.len() > 256)
        {
            return Err("invalid secret capture declaration".into());
        }
        self.validate_forwarding()?;
        let mut ids = std::collections::BTreeSet::new();
        for setting in &self.settings {
            if !valid_id(&setting.id, 64)
                || !ids.insert(&setting.id)
                || setting.label.len() > 128
                || setting.help.len() > 1024
                || setting.default_value.as_ref().is_some_and(|value| {
                    setting.secret
                        || value.len() > setting.max_length
                        || value.chars().any(char::is_control)
                        || (setting.toggle && !matches!(value.as_str(), "true" | "false"))
                })
                || !(1..=8192).contains(&setting.max_length)
            {
                return Err("invalid extension setting".into());
            }
        }
        self.validate_application_setup()?;
        for topic in &self.subscriptions {
            if !matches!(
                topic.as_str(),
                "chat.send"
                    | "chat.delete"
                    | "user.timeout"
                    | "interaction.trigger"
                    | "poll.create"
                    | "poll.close"
                    | "interaction.triggered"
                    | "interaction.registered"
                    | "chat.message"
                    | "donation.received"
                    | "audience.updated"
                    | "poll.updated"
                    | "chat.deleted"
                    | "chat.delivery"
                    | "channel.updated"
            ) {
                return Err("unknown extension subscription".into());
            }
            let read = match topic.as_str() {
                "chat.message" | "chat.deleted" | "chat.delivery" => Some("read.chat"),
                "audience.updated" => Some("read.audience"),
                "poll.updated" => Some("read.poll"),
                "donation.received" => Some("read.donation"),
                "interaction.triggered" | "interaction.registered" => Some("read.interaction"),
                _ => None,
            };
            if read.is_some_and(|cap| !self.capabilities.iter().any(|c| c == cap)) {
                return Err("subscription read capability is not granted".into());
            }
        }
        Ok(())
    }
    fn validate_forwarding(&self) -> Result<(), String> {
        use crate::forwarding::{ForwardMode, valid_forward_action};
        if self.forwarding.len() > 16 {
            return Err("extension manifest limit reached".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for action in &self.forwarding {
            if !valid_forward_action(&action.id) || !ids.insert(&action.id) {
                return Err("invalid or duplicate forwarding action".into());
            }
            if action.mode != ForwardMode::Callback {
                continue;
            }
            if self.execution_side != ExecutionSide::Client {
                return Err("callback forwarding belongs to client extensions".into());
            }
            if !["crypto", "forward_wait"]
                .iter()
                .all(|required| self.capabilities.iter().any(|c| c == required))
            {
                return Err(
                    "callback forwarding requires crypto and forward_wait capabilities".into(),
                );
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetChannelLookup {
    pub url: String,
    pub parameter: String,
    pub path: String,
    pub id_prefix: Option<String>,
    pub id_length: Option<usize>,
    pub client_id_header: Option<String>,
    #[serde(default)]
    pub query: std::collections::BTreeMap<String, String>,
}

impl TargetChannelLookup {
    pub fn is_channel_id(&self, value: &str) -> bool {
        valid_id(value, 128)
            && self.id_length.is_none_or(|length| value.len() == length)
            && match &self.id_prefix {
                Some(prefix) => {
                    value.starts_with(prefix)
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
                }
                None => value.bytes().all(|byte| byte.is_ascii_digit()),
            }
    }
}
fn client_only_capability(capability: &str) -> bool {
    matches!(
        capability,
        "http"
            | "http_stream"
            | "websocket"
            | "crypto"
            | "browser"
            | "browser_module"
            | "secret_clear"
            | "secret_begin"
            | "secret_commit"
            | "secret_discard"
            | "forward_wait"
    )
}

pub fn valid_provider_id(id: &str) -> bool {
    valid_id(id, 64) && !id.contains([':', '.']) && !matches!(id, "acheflow" | "ui")
}
pub fn valid_id(id: &str, max: usize) -> bool {
    !id.is_empty()
        && id.len() <= max
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub id: String,
    /// Temporary broadcast context; `id` remains the stable permission target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    /// Public HTTPS embed URL, validated against the publishing part's declared origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_url: Option<String>,
    #[serde(default)]
    pub extension_id: String,
    pub label: String,
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub constraints: std::collections::BTreeMap<String, u64>,
}
pub fn player_url(value: &str) -> Option<url::Url> {
    if value.len() > 2048 || value.chars().any(char::is_control) {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let domain = url.domain()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && domain.contains('.')
        && !domain.ends_with(".localhost")
        && !domain.ends_with(".local"))
    .then_some(url)
}

impl Channel {
    pub fn key(&self) -> String {
        format!("{}:{}", self.extension_id, self.id)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub channel: String,
    pub state: String,
    pub error: Option<String>,
    pub external_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollTarget {
    pub channel: String,
    pub external_id: Option<String>,
    pub state: String,
    pub votes: Vec<u64>,
    pub error: Option<String>,
    pub updated_at_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollUpdate {
    pub poll_id: u64,
    pub channel_id: String,
    pub external_id: Option<String>,
    pub state: String,
    pub votes: Vec<u64>,
    pub error: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Donation {
    pub id: String,
    #[serde(default)]
    pub extension_id: String,
    pub channel_id: String,
    pub display_name: String,
    pub amount_minor: u64,
    pub currency: String,
    #[serde(default = "two")]
    pub decimal_places: u8,
    pub message: String,
    pub occurred_at_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAction {
    pub scene_id: u32,
    pub object_id: u64,
    pub rotation: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interaction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub action: Option<SceneAction>,
    #[serde(default = "yes")]
    pub enabled: bool,
}
fn yes() -> bool {
    true
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub api_version: u32,
    pub workspace_id: String,
    pub extension_id: String,
    pub instance_id: String,
    pub request_id: String,
    pub now_ms: u64,
    #[serde(flatten)]
    pub payload: Value,
}

fn two() -> u8 {
    2
}

#[cfg(test)]
mod chat_presentation_tests {
    use super::ChatPresentation;
    #[test]
    fn accepts_inert_paths_and_rejects_markup_urls_and_oversized_help() {
        let mut presentation = ChatPresentation {
            icon_path: "M2 3h20v14H2Z".into(),
            player_origin: None,
            help: "Selected live broadcast".into(),
            server_channel: Default::default(),
            server_channel_hint: String::new(),
        };
        assert!(presentation.validate().is_ok());
        for invalid in [
            "<svg onload='alert(1)'>",
            "https://example.org/icon.svg",
            "M0 0;script",
            "",
        ] {
            presentation.icon_path = invalid.into();
            assert!(presentation.validate().is_err());
        }
        presentation.icon_path = "M0 0Z".into();
        presentation.help = "x".repeat(1025);
        assert!(presentation.validate().is_err());
    }
}
