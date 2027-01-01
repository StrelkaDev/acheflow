pub use crate::layer::{EffectKind, LayerEffect, SourceCrop};
use std::fmt::Write as _;

pub(crate) fn valid_workspace_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("secure random source is unavailable");
    let mut token = String::with_capacity(64);
    for byte in bytes {
        write!(&mut token, "{byte:02x}").expect("write to string");
    }
    token
}
/// Stable editor identity, independent of source identity and stacking order.
pub fn new_entity_id() -> u64 {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).expect("secure random source is unavailable");
    u64::from_le_bytes(bytes).max(1)
}
fn default_input_size() -> Resolution {
    Resolution {
        width: 1280,
        height: 720,
    }
}

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Horizontal,
    Vertical,
}
impl Orientation {
    pub const ALL: [Self; 2] = [Self::Horizontal, Self::Vertical];
    pub fn label(self) -> &'static str {
        match self {
            Self::Horizontal => "Horizontal",
            Self::Vertical => "Vertical",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitrateMode {
    Cbr,
    #[default]
    Vbr,
}
impl BitrateMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cbr => "CBR",
            Self::Vbr => "VBR",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputProtocol {
    #[default]
    Rtmp,
    Srt,
}
impl OutputProtocol {
    pub const ALL: [Self; 2] = [Self::Rtmp, Self::Srt];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rtmp => "RTMP",
            Self::Srt => "SRT",
        }
    }

    pub fn video_codecs(self) -> &'static [&'static str] {
        match self {
            Self::Rtmp => &crate::RTMP_VIDEO_CODECS,
            Self::Srt => &["h264", "hevc"],
        }
    }

    pub fn muxer(self) -> &'static str {
        match self {
            Self::Rtmp => "flv",
            Self::Srt => "mpegts",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    #[serde(default)]
    pub protocol: OutputProtocol,
    pub name: String,
    pub url: String,
    pub key: String,
    pub resolution: Resolution,
    pub quality: String,
    pub codec: String,
    #[serde(default)]
    pub encoder: Option<String>,
    /// Video component, retained for compatibility with saved profiles.
    pub bitrate_kbps: u32,
    #[serde(default = "crate::live::default_audio_bitrate")]
    pub audio_bitrate_kbps: u32,
    #[serde(default)]
    pub bitrate_mode: BitrateMode,
    #[serde(default = "default_keyframe_interval_secs")]
    pub keyframe_interval_secs: u32,
    pub enabled: bool,
    #[serde(default)]
    pub audio: crate::audio::OutputAudio,
}
impl Output {
    pub fn stream_bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps.saturating_add(self.audio_bitrate_kbps)
    }

    pub fn same_encoder_config(&self, other: &Self) -> bool {
        self.protocol == other.protocol
            && self.url == other.url
            && self.key == other.key
            && self.resolution == other.resolution
            && self.codec == other.codec
            && self.encoder == other.encoder
            && self.bitrate_kbps == other.bitrate_kbps
            && self.audio_bitrate_kbps == other.audio_bitrate_kbps
            && self.bitrate_mode == other.bitrate_mode
            && self.keyframe_interval_secs == other.keyframe_interval_secs
    }

    pub fn has_valid_video_profile(&self) -> bool {
        valid_stream_size(&self.resolution)
            && self.protocol.video_codecs().contains(&self.codec.as_str())
            && self
                .encoder
                .as_ref()
                .is_none_or(|name| crate::valid_encoder_name(name))
            && (100..=100000).contains(&self.bitrate_kbps)
            && (64..=320).contains(&self.audio_bitrate_kbps)
            && (1..=20).contains(&self.keyframe_interval_secs)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty()
            || !self.has_valid_video_profile()
            || !["Low", "Standard", "High", "Custom"].contains(&self.quality.as_str())
        {
            return Err("Each output needs a name, valid resolution, compatible codec and encoder, video (100–100000 kbps), audio (64–320 kbps), and keyframe interval (1–20 seconds)".into());
        }
        match self.protocol {
            OutputProtocol::Rtmp
                if !self.url.starts_with("rtmp://") || self.key.trim().is_empty() =>
            {
                return Err("RTMP output requires an rtmp:// URL and a stream key".into());
            }
            OutputProtocol::Srt if !self.url.starts_with("srt://") => {
                return Err("SRT output requires an srt://host:port URL".into());
            }
            _ => {}
        }
        Ok(())
    }
}

pub(crate) fn valid_stream_size(size: &Resolution) -> bool {
    (16..=7680).contains(&size.width)
        && (16..=7680).contains(&size.height)
        && size.width.is_multiple_of(2)
        && size.height.is_multiple_of(2)
}
fn default_keyframe_interval_secs() -> u32 {
    2
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stream {
    pub base: Resolution,
    pub fps: u32,
    pub outputs: Vec<Output>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: u32,
    #[serde(default, skip_serializing_if = "crate::visual::SourceKind::is_rtmp")]
    pub kind: crate::visual::SourceKind,
    pub name: String,
    pub url: String,
    pub key: String,
    /// Manual offline pattern size, used when the source has no fixed camera mode.
    #[serde(default = "default_input_size")]
    pub resolution: Resolution,
}
impl Source {
    /// Validate the ingest URL and stream key for an RTMP source.
    pub fn validate_rtmp(&self) -> Result<(), String> {
        self.rtmp_endpoint().map(|_| ())
    }

    fn rtmp_endpoint(&self) -> Result<url::Url, String> {
        let url = url::Url::parse(&self.url).map_err(|_| "Invalid source RTMP URL")?;
        if !matches!(url.scheme(), "rtmp" | "rtmps")
            || url.host_str().is_none()
            || url.path().trim_matches('/').is_empty()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(
                "Source URL must be rtmp:// or rtmps://host:port/application; put its token in Stream key"
                    .into(),
            );
        }
        if !(8..=256).contains(&self.key.len())
            || !self
                .key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err("Source token must have 8–256 URL-safe characters".into());
        }
        Ok(url)
    }

    pub fn camera_mode_resolution(&self) -> Option<Resolution> {
        match self.kind {
            crate::visual::SourceKind::Camera {
                mode: Some(mode), ..
            } if mode.is_valid() => Some(Resolution {
                width: mode.width,
                height: mode.height,
            }),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    #[serde(default = "new_entity_id")]
    pub id: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub css: String,
    #[serde(default)]
    pub crop: SourceCrop,
    #[serde(default)]
    pub effects: Vec<LayerEffect>,
    pub source_id: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}
impl Default for Layer {
    fn default() -> Self {
        Self {
            id: new_entity_id(),
            css: String::new(),
            crop: SourceCrop::default(),
            effects: vec![],
            source_id: 0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub id: u32,
    pub name: String,
    pub orientation: Orientation,
    pub layers: Vec<Layer>,
    #[serde(default)]
    pub audio: crate::audio::SceneAudio,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spatial: Option<crate::spatial::SpatialScene>,
}
impl Scene {
    pub fn visual_layers(&self) -> impl Iterator<Item = &Layer> {
        self.layers.iter().chain(
            self.spatial
                .iter()
                .flat_map(|s| s.objects.iter())
                .flat_map(|o| match &o.kind {
                    crate::spatial::ObjectKind::Viewport { layers, .. } => layers.as_slice(),
                    _ => &[],
                }),
        )
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionSettings {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub dependencies: acheflow_extension_api::dependency::Locks,
    #[serde(default)]
    pub enabled: bool,
    /// Public extension-defined settings. Integration credentials stay on clients.
    pub config: std::collections::BTreeMap<String, String>,
}
impl<'de> Deserialize<'de> for ExtensionSettings {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default, deny_unknown_fields)]
        struct Saved {
            dependencies: acheflow_extension_api::dependency::Locks,
            enabled: bool,
            config: std::collections::BTreeMap<String, String>,
            client_id: String,
        }
        let mut saved = Saved::deserialize(deserializer)?;
        if !saved.client_id.is_empty() {
            saved
                .config
                .entry("client_id".into())
                .or_insert(saved.client_id);
        }
        Ok(Self {
            dependencies: saved.dependencies,
            enabled: saved.enabled,
            config: saved.config,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    #[serde(default)]
    pub project: crate::projects::ProjectData,
    #[serde(default)]
    pub edit_revision: u64,
    pub id: String,
    pub project_id: crate::server_workspace::ProjectId,
    pub version: u32,
    pub name: String,
    /// HTTP(S) API base. Empty in legacy files: use the UI's startup default.
    #[serde(default)]
    pub server_url: String,
    /// Public callback host for server authorizations. Empty uses Acheflow hosting.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub callback_proxy_url: String,
    /// Device-local callback host; never included in server configuration.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_callback_proxy_url: String,
    #[serde(default)]
    pub extensions: std::collections::BTreeMap<String, ExtensionSettings>,
    /// Local client integrations. Excluded from Apply/Start by server_configuration().
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub client_extensions: std::collections::BTreeMap<String, ExtensionSettings>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub server_integrations:
        std::collections::BTreeMap<String, crate::server_provider::ServerIntegration>,
    /// Stable channel policy. Legacy `client_capabilities` was keyed by broadcasts and is discarded.
    #[serde(
        default,
        rename = "channel_permissions",
        alias = "client_capabilities",
        serialize_with = "save_channel_permissions",
        deserialize_with = "load_channel_permissions"
    )]
    pub client_capabilities: Vec<acheflow_extension_api::client_execution::CapabilityGrant>,
    #[serde(
        default,
        skip_serializing_if = "crate::server_workspace::SharedExecutorRules::is_local"
    )]
    pub executor_rules: crate::server_workspace::SharedExecutorRules,
    pub horizontal: Stream,
    pub vertical: Stream,
    pub sources: Vec<Source>,
    pub scenes: Vec<Scene>,
    pub horizontal_scene: Option<u32>,
    pub vertical_scene: Option<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelPermissions {
    version: u32,
    grants: Vec<acheflow_extension_api::client_execution::CapabilityGrant>,
}
fn save_channel_permissions<S: serde::Serializer>(
    grants: &[acheflow_extension_api::client_execution::CapabilityGrant],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Policy<'a> {
        version: u32,
        grants: &'a [acheflow_extension_api::client_execution::CapabilityGrant],
    }
    Policy { version: 1, grants }.serialize(serializer)
}
fn load_channel_permissions<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<acheflow_extension_api::client_execution::CapabilityGrant>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Channel(ChannelPermissions),
        Legacy(Vec<serde::de::IgnoredAny>),
    }
    match Saved::deserialize(deserializer)? {
        Saved::Channel(policy) if policy.version == 1 => Ok(policy.grants),
        Saved::Channel(_) => Err(serde::de::Error::custom(
            "Unsupported channel permission version",
        )),
        Saved::Legacy(discarded) => {
            drop(discarded);
            Ok(Vec::new())
        }
    }
}
impl Default for Workspace {
    fn default() -> Self {
        Self {
            edit_revision: 0,
            id: new_token(),
            project_id: crate::server_workspace::ProjectId::new(),
            project: Default::default(),
            version: 1,
            name: "My workspace".into(),
            server_url: String::new(),
            callback_proxy_url: String::new(),
            client_callback_proxy_url: String::new(),
            extensions: Default::default(),
            client_extensions: Default::default(),
            server_integrations: Default::default(),
            client_capabilities: Default::default(),
            executor_rules: Default::default(),
            horizontal: Stream {
                base: Resolution {
                    width: 1920,
                    height: 1080,
                },
                fps: 30,
                outputs: vec![],
            },
            vertical: Stream {
                base: Resolution {
                    width: 1080,
                    height: 1920,
                },
                fps: 30,
                outputs: vec![],
            },
            sources: vec![],
            scenes: vec![],
            horizontal_scene: None,
            vertical_scene: None,
        }
    }
}
impl Workspace {
    pub fn same_project(&self, other: &Self) -> bool {
        self.id == other.id && self.project_id == other.project_id
    }

    pub fn target(&self) -> crate::server_workspace::ProjectTarget {
        crate::server_workspace::ProjectTarget {
            workspace_id: self.id.clone(),
            project_id: self.project_id.clone(),
        }
    }

    /// Upgrade legacy composition containers without changing layer identities,
    /// image geometry, orientation selection or scene-scoped audio routing.
    pub fn migrate_spatial(&mut self) {
        for scene in &mut self.scenes {
            if scene.spatial.is_none() {
                let size = match scene.orientation {
                    Orientation::Horizontal => &self.horizontal.base,
                    Orientation::Vertical => &self.vertical.base,
                };
                scene.spatial = Some(crate::spatial::SpatialScene::from_canvas(size));
            }
        }
    }
    pub fn stream(&self, o: Orientation) -> &Stream {
        match o {
            Orientation::Horizontal => &self.horizontal,
            Orientation::Vertical => &self.vertical,
        }
    }
    pub fn stream_mut(&mut self, o: Orientation) -> &mut Stream {
        match o {
            Orientation::Horizontal => &mut self.horizontal,
            Orientation::Vertical => &mut self.vertical,
        }
    }
    pub fn active(&self, o: Orientation) -> Option<u32> {
        match o {
            Orientation::Horizontal => self.horizontal_scene,
            Orientation::Vertical => self.vertical_scene,
        }
    }
    pub fn set_active(&mut self, o: Orientation, id: Option<u32>) {
        match o {
            Orientation::Horizontal => self.horizontal_scene = id,
            Orientation::Vertical => self.vertical_scene = id,
        }
    }
    pub fn add_source(&mut self) {
        let id = (1..=u32::MAX)
            .find(|id| !self.sources.iter().any(|s| s.id == *id))
            .expect("source IDs exhausted");
        self.sources.push(Source {
            id,
            kind: Default::default(),
            name: format!("Source {id}"),
            url: "rtmp://localhost:1935/live".into(),
            key: new_token(),
            resolution: default_input_size(),
        });
    }
    pub fn remove_source(&mut self, id: u32) {
        self.sources.retain(|s| s.id != id);
        // IDs are reused, so an unrelated new input must not drive this indicator.
        for source in &mut self.sources {
            if let crate::visual::SourceKind::AudioIndicator(indicator) = &mut source.kind
                && indicator.audio_source_id == Some(id)
            {
                indicator.audio_source_id = None;
                indicator.track_id = 0;
            }
        }
        for scene in &mut self.scenes {
            scene.layers.retain(|l| l.source_id != id);
            if let Some(spatial) = &mut scene.spatial {
                for object in &mut spatial.objects {
                    if let crate::spatial::ObjectKind::Viewport { layers, .. } = &mut object.kind {
                        layers.retain(|l| l.source_id != id);
                    }
                }
            }
            scene.audio.strips.retain(|strip| strip.source_id != id);
        }
    }
    pub fn add_scene(&mut self, o: Orientation) -> u32 {
        let id = (1..=u32::MAX)
            .find(|id| !self.scenes.iter().any(|s| s.id == *id))
            .expect("scene IDs exhausted");
        self.scenes.push(Scene {
            id,
            name: format!("Scene {id}"),
            orientation: o,
            layers: vec![],
            audio: crate::audio::SceneAudio::default(),
            spatial: None,
        });
        if self.active(o).is_none() {
            self.set_active(o, Some(id));
        }
        id
    }
    pub fn remove_scene(&mut self, id: u32) {
        self.scenes.retain(|s| s.id != id);
        for o in Orientation::ALL {
            for output in &mut self.stream_mut(o).outputs {
                output.audio.scene_buses.remove(&id);
            }
        }
        for o in Orientation::ALL {
            if self.active(o) == Some(id) {
                let next = self
                    .scenes
                    .iter()
                    .find(|s| s.orientation == o)
                    .map(|s| s.id);
                self.set_active(o, next);
            }
        }
    }
    pub fn add_layer(&mut self, scene_id: u32, source_id: u32) {
        if !self
            .sources
            .iter()
            .any(|s| s.id == source_id && !s.kind.is_audio_only())
        {
            return;
        }
        if let Some(o) = self
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .map(|s| s.orientation)
        {
            let size = self.stream(o).base.clone();
            let size = self
                .sources
                .iter()
                .find(|source| source.id == source_id && !source.kind.is_video_input())
                .map(|source| Resolution {
                    width: source.resolution.width.min(size.width),
                    height: source.resolution.height.min(size.height),
                })
                .unwrap_or(size);
            self.scenes
                .iter_mut()
                .find(|s| s.id == scene_id)
                .unwrap()
                .layers
                .push(Layer {
                    source_id,
                    x: 0,
                    y: 0,
                    width: size.width,
                    height: size.height,
                    ..Layer::default()
                });
        }
    }
    /// Index zero is the back; the last layer is the front.
    pub fn move_layer(&mut self, scene_id: u32, from: usize, to: usize) -> bool {
        let Some(scene) = self.scenes.iter_mut().find(|s| s.id == scene_id) else {
            return false;
        };
        if from >= scene.layers.len() || to >= scene.layers.len() {
            return false;
        }
        let layer = scene.layers.remove(from);
        scene.layers.insert(to, layer);
        true
    }
    pub fn resize_base(&mut self, o: Orientation, size: Resolution) {
        fn scale(value: u32, old: u32, new: u32) -> u32 {
            // An unfinished local draft can have a zero-sized canvas axis.
            (u64::from(value) * u64::from(new))
                .checked_div(u64::from(old))
                .map_or(value, |scaled| u32::try_from(scaled).unwrap_or(u32::MAX))
        }

        let old = self.stream(o).base.clone();
        for scene in self.scenes.iter_mut().filter(|s| s.orientation == o) {
            for layer in &mut scene.layers {
                layer.x = scale(layer.x, old.width, size.width);
                layer.y = scale(layer.y, old.height, size.height);
                layer.width = scale(layer.width, old.width, size.width).max(1);
                layer.height = scale(layer.height, old.height, size.height).max(1);
            }
        }
        self.stream_mut(o).base = size;
    }
    /// Encoding/transport changes require a restart; audio controls are live.
    pub fn same_output_profile(&self, other: &Self, orientation: Orientation) -> bool {
        let strip_audio = |stream: &Stream| {
            let mut stream = stream.clone();
            for output in &mut stream.outputs {
                output.audio = Default::default();
            }
            stream
        };
        strip_audio(self.stream(orientation)) == strip_audio(other.stream(orientation))
    }
    pub fn validate_audio(&self) -> Result<(), String> {
        let sources = self.sources.iter().map(|s| s.id).collect::<Vec<_>>();
        for scene in &self.scenes {
            scene.audio.validate(&sources)?;
        }
        for orientation in Orientation::ALL {
            for output in &self.stream(orientation).outputs {
                if output.audio.gain > 200 {
                    return Err("Destination audio gain must be 0–200 percent".into());
                }
                for (scene, bus) in &output.audio.scene_buses {
                    if !self.scenes.iter().any(|s| {
                        s.id == *scene
                            && s.orientation == orientation
                            && s.audio.buses.iter().any(|b| b.id == *bus)
                    }) {
                        return Err(
                            "Destination audio route refers to a missing scene or bus".into()
                        );
                    }
                }
            }
        }
        Ok(())
    }
    pub fn remove_audio_bus(&mut self, scene_id: u32, bus_id: u32) {
        if bus_id == crate::audio::PROGRAM_BUS {
            return;
        }
        if let Some(scene) = self.scenes.iter_mut().find(|s| s.id == scene_id) {
            scene.audio.buses.retain(|b| b.id != bus_id);
            for strip in &mut scene.audio.strips {
                strip.sends.remove(&bus_id);
            }
        }
        for orientation in Orientation::ALL {
            for output in &mut self.stream_mut(orientation).outputs {
                if output.audio.scene_buses.get(&scene_id) == Some(&bus_id) {
                    output.audio.scene_buses.remove(&scene_id);
                }
            }
        }
    }
    fn validate_extensions(&self) -> Result<(), String> {
        if self.server_integrations.len() > 8
            || self.server_integrations.iter().any(|(provider, b)| {
                !acheflow_extension_api::integration::valid_provider_id(provider)
                    || !acheflow_extension_api::integration::valid_id(&b.account_id, 128)
                    || !acheflow_extension_api::integration::valid_id(&b.channel_id, 128)
                    || b.application.len() > 256
                    || b.application.chars().any(char::is_control)
                    || b.config.len() > 32
                    || b.config.values().any(|v| v.len() > 8192)
            })
        {
            return Err("Invalid server integration binding.".into());
        }

        if self.extensions.len() > 8
            || self.client_extensions.len() > 8
            || self
                .extensions
                .iter()
                .chain(&self.client_extensions)
                .any(|(id, settings)| {
                    id.is_empty()
                        || id.len() > 64
                        || !id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                        || settings.dependencies.len() > 32
                        || settings.dependencies.iter().any(|(key, b)| {
                            key.len() > 128
                                || b.provider.len() > 128
                                || b.release.len() > 128
                                || b.api.iter().chain(&b.capability).any(|s| s.len() > 128)
                        })
                        || settings.config.len() > 32
                        || settings.config.iter().any(|(key, value)| {
                            !acheflow_extension_api::integration::valid_id(key, 64)
                                || value.len() > 8192
                        })
                })
        {
            return Err("Invalid workspace extension settings".into());
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<(), String> {
        self.validate_media_configuration()?;
        for orientation in Orientation::ALL {
            for output in &self.stream(orientation).outputs {
                output.validate()?;
            }
        }
        Ok(())
    }

    /// Validate the workspace and audio routing independently of output destinations.
    pub fn validate_media_configuration(&self) -> Result<(), String> {
        self.validate_metadata()?;
        self.validate_sources()?;
        self.validate_scenes()?;
        self.validate_audio()
    }

    fn validate_metadata(&self) -> Result<(), String> {
        self.validate_extensions()?;
        self.executor_rules.validate()?;
        if !self.server_url.is_empty() {
            normalize_server_url(&self.server_url)?;
        }
        normalize_callback_proxy_url(&self.callback_proxy_url)?;
        normalize_callback_proxy_url(&self.client_callback_proxy_url)?;
        if !valid_workspace_id(&self.id) {
            return Err("Invalid workspace identity".into());
        }
        if self.version != 1 {
            return Err("Unsupported workspace version".into());
        }
        if self.name.trim().is_empty() {
            return Err("Workspace name is required".into());
        }
        for o in Orientation::ALL {
            let s = self.stream(o);
            if !valid_stream_size(&s.base) || !(1..=120).contains(&s.fps) {
                return Err("Invalid base resolution or FPS".into());
            }
        }
        Ok(())
    }

    fn validate_sources(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        let mut endpoints = std::collections::HashSet::new();
        let mut srt_ports = std::collections::HashSet::new();
        let mut cameras = std::collections::HashSet::new();
        let mut microphones = std::collections::HashSet::new();
        let mut applications = std::collections::HashSet::new();
        for source in &self.sources {
            source.kind.validate()?;
            if let crate::visual::SourceKind::AudioIndicator(config) = &source.kind
                && let Some(id) = config.audio_source_id
                && !self.sources.iter().any(|s| {
                    s.id == id
                        && s.kind.has_audio_input()
                        && (!s.kind.is_audio_only() || config.track_id == 0)
                })
            {
                return Err("Invalid indicator audio input".into());
            }
            if source.id == 0 || !ids.insert(source.id) || source.name.trim().is_empty() {
                return Err("Invalid or duplicate source".into());
            }
            if source.kind.is_rtmp() {
                let url = source.rtmp_endpoint()?;
                if !endpoints.insert((url.path().trim_matches('/').to_owned(), &source.key)) {
                    return Err("Each source needs a unique token for its RTMP application".into());
                }
            }
            if let crate::visual::SourceKind::Srt { port } = source.kind {
                if !srt_ports.insert(port) {
                    return Err("Each SRT source needs a different UDP port".into());
                }
                if !(10..=64).contains(&source.key.len())
                    || !source
                        .key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
                {
                    return Err("SRT passphrase must have 10–64 URL-safe characters".into());
                }
            }
            if let crate::visual::SourceKind::Camera { device_id, .. } = &source.kind
                && !cameras.insert(device_id)
            {
                return Err(
                    "A camera can only be added once. Reuse its source in other scenes.".into(),
                );
            }
            if let crate::visual::SourceKind::Microphone { device_id, .. } = &source.kind
                && !microphones.insert(device_id)
            {
                return Err(
                    "A microphone can only be added once. Route it in each scene mixer.".into(),
                );
            }
            if let crate::visual::SourceKind::ApplicationAudio { bundle_id } = &source.kind
                && !applications.insert(bundle_id)
            {
                return Err(
                    "An application can only be added once. Route it in each scene mixer.".into(),
                );
            }
            if !source.kind.is_audio_only()
                && (!valid_stream_size(&source.resolution)
                    || source.resolution.width as u64 * source.resolution.height as u64
                        > 1920 * 1080)
            {
                return Err("Offline source preview must be at most 1920 × 1080 pixels (portrait also supported)".into());
            }
        }
        Ok(())
    }

    fn validate_scenes(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        let visual_sources: Vec<_> = self
            .sources
            .iter()
            .filter(|source| !source.kind.is_audio_only())
            .map(|source| source.id)
            .collect();
        for scene in &self.scenes {
            if scene.id == 0 || !ids.insert(scene.id) || scene.name.trim().is_empty() {
                return Err("Invalid or duplicate scene".into());
            }
            if let Some(spatial) = &scene.spatial {
                spatial.validate(&visual_sources)?;
            }
            let base = &self.stream(scene.orientation).base;
            let mut layer_ids = std::collections::HashSet::new();
            for l in &scene.layers {
                if l.id == 0 || !layer_ids.insert(l.id) {
                    return Err("Invalid or duplicate layer identity".into());
                }
                crate::appearance::validate_css(&l.css)?;
                crate::layer::validate_effects(&l.effects)?;
                // The incoming size is known only at runtime. Reject impossible
                // insets here; the renderer checks the actual decoded image.
                if !l.crop.valid(&Resolution {
                    width: 7680,
                    height: 7680,
                }) {
                    return Err("Source crop exceeds the maximum input dimensions".into());
                }
                if !visual_sources.contains(&l.source_id)
                    || l.width == 0
                    || l.height == 0
                    || (l.css.is_empty()
                        && (l.x.saturating_add(l.width) > base.width
                            || l.y.saturating_add(l.height) > base.height))
                {
                    return Err(
                        "Scene layer references a missing source or is outside its base canvas"
                            .into(),
                    );
                }
            }
        }
        for o in Orientation::ALL {
            if let Some(id) = self.active(o)
                && !self.scenes.iter().any(|s| s.id == id && s.orientation == o)
            {
                return Err("Invalid studio scene selection".into());
            }
        }
        Ok(())
    }
    pub fn server_configuration(&self) -> Self {
        let mut server = self.clone();
        server.client_extensions.clear();
        server.client_callback_proxy_url.clear();
        server
    }
    pub fn migrate_client_extensions<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        for id in ids {
            if let Some(saved) = self.extensions.remove(id) {
                self.client_extensions.entry(id.into()).or_insert(saved);
            }
        }
    }
    pub fn json(&self) -> Result<String, String> {
        self.validate()?;
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if json.len() > 2 * 1024 * 1024 {
            return Err("Workspace exceeds 2 MiB".into());
        }
        Ok(json)
    }
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 2 * 1024 * 1024 {
            return Err("Workspace exceeds 2 MiB".into());
        }
        let project: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        project.validate()?;
        Ok(project)
    }
}

/// Keep an optional reverse-proxy path while rejecting ambiguous API bases.
pub const DEFAULT_CALLBACK_PROXY_URL: &str = "https://app.acheflow.com";

pub fn normalize_callback_proxy_url(address: &str) -> Result<String, String> {
    if address.trim().is_empty() {
        return Ok(String::new());
    }
    let address = normalize_server_url(address)?;
    let parsed = url::Url::parse(&address).map_err(|_| "Invalid callback proxy URL.")?;
    if parsed.scheme() != "https" || !matches!(parsed.path(), "" | "/") {
        return Err("Callback proxy URL must be an HTTPS origin without a path.".into());
    }
    Ok(address)
}

pub fn callback_proxy_uri(address: &str) -> Result<String, String> {
    let base = normalize_callback_proxy_url(address)?;
    Ok(format!(
        "{}/callback/",
        if base.is_empty() {
            DEFAULT_CALLBACK_PROXY_URL
        } else {
            &base
        }
    ))
}

pub fn normalize_server_url(address: &str) -> Result<String, String> {
    let invalid =
        || "Enter an HTTP(S) server address without credentials, query or fragment.".to_owned();
    let url = url::Url::parse(address.trim()).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(invalid());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_broadcast_permissions_are_discarded_but_channel_permissions_round_trip() {
        use acheflow_extension_api::client_execution::{Capability, CapabilityGrant};
        let grant = CapabilityGrant {
            provider: "alpha".into(),
            account_id: "account".into(),
            channel_id: "channel".into(),
            capabilities: [Capability::ChatRead].into(),
        };
        let mut saved = serde_json::to_value(Workspace::default()).unwrap();
        saved.as_object_mut().unwrap().remove("channel_permissions");
        saved["client_capabilities"] = serde_json::json!([grant.clone()]);
        let mut workspace: Workspace = serde_json::from_value(saved).unwrap();
        assert!(workspace.client_capabilities.is_empty());
        workspace.client_capabilities.push(grant.clone());
        let saved = serde_json::to_value(&workspace).unwrap();
        assert!(saved.get("client_capabilities").is_none());
        assert_eq!(
            saved["channel_permissions"],
            serde_json::json!({"version":1,"grants":[grant]})
        );
        assert_eq!(
            serde_json::from_value::<Workspace>(saved).unwrap(),
            workspace
        );
    }

    use super::*;

    #[test]
    fn extension_preferences_roundtrip_and_legacy_defaults_are_disabled() {
        let mut legacy = serde_json::to_value(Workspace::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("extensions");
        let mut configured = legacy.clone();
        configured["extensions"] = serde_json::json!({
            "twitch": {"enabled": true, "client_id": "publicapplication123"},
            "sample": {"enabled": false}
        });
        let workspace = Workspace::from_json(&serde_json::to_vec(&configured).unwrap()).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&workspace.json().unwrap()).unwrap();
        assert_eq!(saved["extensions"]["twitch"]["enabled"], true);
        assert_eq!(
            saved["extensions"]["twitch"]["config"]["client_id"],
            "publicapplication123"
        );
        assert_eq!(saved["extensions"]["sample"]["enabled"], false);
        let restored = Workspace::from_json(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(
            serde_json::to_value(restored).unwrap()["extensions"]
                .as_object()
                .is_none_or(|e| e.is_empty())
        );
    }

    #[test]
    fn server_address_survives_export_and_legacy_workspaces_still_load() {
        let workspace = Workspace {
            server_url: "https://studio.example:8443/acheflow".into(),
            ..Workspace::default()
        };
        assert_eq!(
            Workspace::from_json(workspace.json().unwrap().as_bytes()).unwrap(),
            workspace
        );
        let mut legacy = serde_json::to_value(&workspace).unwrap();
        legacy.as_object_mut().unwrap().remove("server_url");
        assert!(
            Workspace::from_json(&serde_json::to_vec(&legacy).unwrap())
                .unwrap()
                .server_url
                .is_empty()
        );
    }

    #[test]
    fn server_addresses_require_http_without_credentials_query_or_fragment() {
        for address in [
            "",
            "localhost:21295",
            "rtmp://host/live",
            "https://user:pass@host",
            "https://host/?token=secret",
            "https://host/#fragment",
            "http://host:0",
        ] {
            assert!(normalize_server_url(address).is_err(), "{address}");
        }
        assert_eq!(
            normalize_server_url(" https://host:8443/prefix/ ").unwrap(),
            "https://host:8443/prefix"
        );
        assert_eq!(
            normalize_server_url("http://[::1]:21295/").unwrap(),
            "http://[::1]:21295"
        );
    }
    #[test]
    fn import_rejects_invalid_rtmp_sources_and_duplicate_application_tokens() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.add_source();
        let import =
            |workspace: &Workspace| Workspace::from_json(&serde_json::to_vec(workspace).unwrap());
        for url in [
            "rtmp:///live",
            "rtmp://localhost",
            "rtmp://localhost/live?key=secret",
            "rtmp://localhost/live#hidden",
            "rtmp://name@localhost/live",
            "rtmp://:password@localhost/live",
            "https://localhost/live",
        ] {
            workspace.sources[0].url = url.into();
            assert!(import(&workspace).is_err(), "{url}");
        }
        workspace.sources[0].url = "rtmps://localhost:1936/live/".into();
        assert!(import(&workspace).is_ok());
        let key = workspace.sources[1].key.clone();
        workspace.sources[1].key = "not valid".into();
        assert!(import(&workspace).is_err());
        workspace.sources[1].key = workspace.sources[0].key.clone();
        assert!(import(&workspace).is_err());
        workspace.sources[1].key = key;
        assert!(import(&workspace).is_ok());
    }

    #[test]
    fn primary_and_additional_viewports_validate_the_same_effects() {
        use crate::spatial::{ObjectKind, SpatialScene};

        let mut workspace = Workspace::default();
        workspace.add_source();
        let scene_id = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene_id, 1);
        let mut layer = workspace.scenes[0].layers.pop().unwrap();
        let mut wgsl = LayerEffect::new(EffectKind::Wgsl);
        wgsl.enabled = false;
        layer.effects = vec![wgsl.clone()];
        let canvas = workspace.horizontal.base.clone();
        let mut spatial = SpatialScene::from_canvas(&canvas);
        let mut additional = spatial.objects[0].clone();
        additional.id = 2;
        spatial.objects.push(additional);
        for use_primary in [true, false] {
            for effects in [
                vec![wgsl.clone()],
                vec![wgsl.clone(), wgsl.clone()],
                vec![LayerEffect {
                    id: 0,
                    ..wgsl.clone()
                }],
                vec![LayerEffect {
                    shader: "invalid WGSL".into(),
                    ..wgsl.clone()
                }],
                vec![LayerEffect {
                    kind: EffectKind::Blur,
                    ..wgsl.clone()
                }],
            ] {
                layer.effects = effects;
                workspace.scenes[0].layers = if use_primary {
                    vec![layer.clone()]
                } else {
                    vec![]
                };
                spatial.objects[1].kind = ObjectKind::Viewport {
                    primary: false,
                    canvas: canvas.clone(),
                    layers: if use_primary {
                        vec![]
                    } else {
                        vec![layer.clone()]
                    },
                };
                workspace.scenes[0].spatial = Some(spatial.clone());
                assert_eq!(
                    workspace.validate().is_ok(),
                    layer.effects == [wgsl.clone()],
                    "primary viewport: {use_primary}, effects: {:?}",
                    layer.effects
                );
            }
        }
    }

    #[test]
    fn native_crop_is_independent_of_offline_pattern_size() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.sources[0].resolution = Resolution {
            width: 64,
            height: 64,
        };
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene, 1);
        workspace.scenes[0].layers[0].crop.left = 100;
        let json = workspace.json().unwrap();
        assert_eq!(Workspace::from_json(json.as_bytes()).unwrap(), workspace);
    }
    #[test]
    fn layer_and_effect_identity_survives_reorder_and_legacy_import() {
        let mut w = Workspace::default();
        w.add_source();
        let scene = w.add_scene(Orientation::Horizontal);
        w.add_layer(scene, 1);
        w.add_layer(scene, 1);
        w.scenes[0].layers[0]
            .effects
            .push(LayerEffect::new(EffectKind::Wgsl));
        let before = serde_json::to_value(&w).unwrap();
        let first = &before["scenes"][0]["layers"][0];
        let second = &before["scenes"][0]["layers"][1];
        assert!(first["id"].as_u64().is_some_and(|id| id != 0));
        assert_ne!(first["id"], second["id"]);
        assert!(w.move_layer(scene, 0, 1));
        let after = serde_json::to_value(&w).unwrap();
        assert_eq!(after["scenes"][0]["layers"][1], *first);
        let mut legacy = before;
        for layer in legacy["scenes"][0]["layers"].as_array_mut().unwrap() {
            layer.as_object_mut().unwrap().remove("id");
            for effect in layer["effects"].as_array_mut().unwrap() {
                effect.as_object_mut().unwrap().remove("id");
            }
        }
        let migrated = Workspace::from_json(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        let saved = migrated.json().unwrap();
        assert_eq!(Workspace::from_json(saved.as_bytes()).unwrap(), migrated);
    }
    #[test]
    fn legacy_layers_crop_effects_and_reordering_roundtrip() {
        let mut p = Workspace::default();
        p.add_source();
        p.add_source();
        let id = p.add_scene(Orientation::Horizontal);
        p.add_layer(id, 1);
        p.add_layer(id, 2);
        let mut legacy = serde_json::to_value(&p).unwrap();
        for l in legacy["scenes"][0]["layers"].as_array_mut().unwrap() {
            let obj = l.as_object_mut().unwrap();
            obj.remove("crop");
            obj.remove("effects");
        }
        let restored = Workspace::from_json(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(restored, p);
        p.scenes[0].layers[0].crop.left = 100;
        p.scenes[0].layers[0]
            .effects
            .push(LayerEffect::new(EffectKind::Opacity));
        let first = p.scenes[0].layers[0].clone();
        assert!(p.move_layer(id, 0, 1));
        assert_eq!(p.scenes[0].layers[1], first);
        assert!(!p.move_layer(id, 7, 0));
        assert_eq!(
            Workspace::from_json(p.json().unwrap().as_bytes()).unwrap(),
            p
        );
        p.scenes[0].layers[1].crop.left = u32::MAX;
        assert!(p.validate().is_err());
        p.scenes[0].layers[1].crop = SourceCrop::default();
        p.scenes[0].layers[1].effects[0].amount = 101;
        assert!(p.validate().is_err());
        p.scenes[0].layers[1].effects = vec![LayerEffect::new(EffectKind::Blur); 9];
        assert!(p.validate().is_err());
    }
    #[test]
    fn css_and_custom_shader_survive_workspace_export() {
        let mut p = Workspace::default();
        p.add_source();
        let scene = p.add_scene(Orientation::Horizontal);
        p.add_layer(scene, 1);
        p.scenes[0].layers[0].css="left:10%;top:16px;width:50%;height:300px;--crop-left:10%;object-fit:cover;border:3px solid red;".into();
        p.scenes[0].layers[0]
            .effects
            .push(LayerEffect::new(EffectKind::Wgsl));
        assert_eq!(
            Workspace::from_json(p.json().unwrap().as_bytes()).unwrap(),
            p
        );
    }
    #[test]
    fn scene_audio_routes_validate_roundtrip_and_cleanup() {
        use crate::audio::*;
        let mut p = Workspace::default();
        p.add_source();
        let scene = p.add_scene(Orientation::Horizontal);
        p.add_layer(scene, 1);
        p.horizontal.outputs.push(Output {
            protocol: Default::default(),
            name: "Audio test".into(),
            url: "rtmp://example.com/live".into(),
            key: "test-key".into(),
            resolution: p.horizontal.base.clone(),
            quality: "Standard".into(),
            codec: "h264".into(),
            encoder: None,
            bitrate_kbps: 4500,
            bitrate_mode: Default::default(),
            audio_bitrate_kbps: 128,
            keyframe_interval_secs: 2,
            enabled: true,
            audio: Default::default(),
        });
        let legacy = {
            let mut value = serde_json::to_value(&p).unwrap();
            value["scenes"][0].as_object_mut().unwrap().remove("audio");
            value["horizontal"]["outputs"][0]
                .as_object_mut()
                .unwrap()
                .remove("audio");
            value
        };
        assert_eq!(
            Workspace::from_json(&serde_json::to_vec(&legacy).unwrap()).unwrap(),
            p
        );
        let second = p.add_scene(Orientation::Horizontal);
        p.scenes[0].audio.buses.push(AudioBus {
            id: 2,
            name: "Clean".into(),
            ..AudioBus::default()
        });
        p.scenes[0].audio.strips.push(AudioStrip {
            sends: std::collections::BTreeMap::from([(2, 100)]),
            ..AudioStrip::new(
                TrackKey {
                    source_id: 1,
                    track_id: 1,
                },
                false,
            )
        });
        p.horizontal.outputs[0].audio.scene_buses.insert(scene, 2);
        assert_eq!(
            Workspace::from_json(p.json().unwrap().as_bytes()).unwrap(),
            p
        );
        assert_eq!(p.scenes[1].audio, SceneAudio::default());
        let mut changed = p.clone();
        changed.horizontal.outputs[0].audio.muted = true;
        assert!(p.same_output_profile(&changed, Orientation::Horizontal));
        changed.horizontal.outputs[0].bitrate_kbps += 1;
        assert!(!p.same_output_profile(&changed, Orientation::Horizontal));
        changed.horizontal.outputs[0].name.clear();
        assert!(changed.validate_media_configuration().is_ok());
        assert!(changed.validate().is_err());
        p.horizontal.outputs[0].audio.scene_buses.insert(second, 2);
        assert!(p.validate_audio().is_err());
        assert!(p.validate_media_configuration().is_err());
        p.horizontal.outputs[0].audio.scene_buses.remove(&second);
        p.remove_audio_bus(scene, 1);
        assert_eq!(p.scenes[0].audio.buses.len(), 2);
        p.remove_audio_bus(scene, 2);
        assert!(p.horizontal.outputs[0].audio.scene_buses.is_empty());
        assert!(p.scenes[0].audio.strips[0].sends.is_empty());
        p.remove_source(1);
        assert!(p.scenes[0].audio.strips.is_empty());
        p.horizontal.outputs[0].audio.scene_buses.insert(second, 1);
        p.remove_scene(second);
        assert!(p.horizontal.outputs[0].audio.scene_buses.is_empty());
        assert!(p.validate().is_ok());
    }
    #[test]
    fn legacy_video_rate_and_custom_aac_roundtrip() {
        let old = serde_json::json!({"name":"test","url":"rtmp://example.com/live","key":"test-key","resolution":{"width":1280,"height":720},"quality":"Custom","codec":"h264","bitrate_kbps":12000,"enabled":true});
        let mut out: Output = serde_json::from_value(old).unwrap();
        assert_eq!(out.stream_bitrate_kbps(), 12128);
        let mut profile = crate::live::OutputProfile::of(&out);
        profile.audio_bitrate_kbps = 192;
        profile.bitrate_kbps = 11808;
        profile.apply(&mut out);
        assert_eq!(out.stream_bitrate_kbps(), 12000);
        assert!(out.validate().is_ok());
        let saved = serde_json::to_value(&out).unwrap();
        assert_eq!(serde_json::from_value::<Output>(saved).unwrap(), out);
        let previous = out.clone();
        for audio in [63, 321] {
            out.audio_bitrate_kbps = audio;
            assert!(!out.same_encoder_config(&previous));
            assert!(out.validate().is_err());
        }
        out.audio_bitrate_kbps = 128;
        out.bitrate_kbps = 99;
        assert!(out.validate().is_err());
    }

    #[test]
    fn roundtrip_both_formats_and_scene_layers() {
        let mut p = Workspace::default();
        p.add_source();
        let id = p.add_scene(Orientation::Vertical);
        p.add_layer(id, 1);
        p.vertical.outputs.push(Output {
            protocol: Default::default(),
            name: "Vertical channel".into(),
            url: "rtmp://example.com/live".into(),
            key: "test-key".into(),
            resolution: p.vertical.base.clone(),
            quality: "High".into(),
            codec: "h264".into(),
            encoder: None,
            bitrate_kbps: 6000,
            bitrate_mode: Default::default(),
            audio_bitrate_kbps: 128,
            keyframe_interval_secs: 2,
            enabled: true,
            audio: Default::default(),
        });
        assert_eq!(
            Workspace::from_json(p.json().unwrap().as_bytes()).unwrap(),
            p
        );
    }
    #[test]
    fn resize_scales_layers_and_removing_source_cleans_scenes() {
        let mut p = Workspace::default();
        p.add_source();
        let id = p.add_scene(Orientation::Horizontal);
        p.add_layer(id, 1);
        p.resize_base(
            Orientation::Horizontal,
            Resolution {
                width: 1280,
                height: 720,
            },
        );
        assert_eq!(p.scenes[0].layers[0].width, 1280);
        p.remove_source(1);
        assert!(p.scenes[0].layers.is_empty());
        assert!(p.validate().is_ok());
    }
    #[test]
    fn resize_recovers_a_draft_with_an_empty_canvas_axis() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        let scene_id = workspace.add_scene(Orientation::Horizontal);
        workspace.add_layer(scene_id, 1);
        workspace.horizontal.base.width = 0;
        workspace.scenes[0].layers[0].x = 20;

        let size = Resolution {
            width: 2000,
            height: 720,
        };
        workspace.resize_base(Orientation::Horizontal, size.clone());
        let layer = &workspace.scenes[0].layers[0];
        assert_eq!((layer.x, layer.width, layer.height), (20, 1920, 720));
        assert_eq!(workspace.horizontal.base, size);
        assert!(workspace.validate().is_ok());
    }

    #[test]
    fn rejects_broken_references_and_versions() {
        let mut p = Workspace {
            horizontal_scene: Some(50),
            ..Workspace::default()
        };
        assert!(p.json().is_err());
        p.horizontal_scene = None;
        p.version = 2;
        assert!(Workspace::from_json(serde_json::to_string(&p).unwrap().as_bytes()).is_err());
    }
    #[test]
    fn imported_maximum_ids_do_not_break_creation() {
        let mut p = Workspace::default();
        p.add_source();
        p.sources[0].id = u32::MAX;
        p.add_source();
        assert_eq!(p.sources[1].id, 1);
        p.add_scene(Orientation::Horizontal);
        p.scenes[0].id = u32::MAX;
        p.horizontal_scene = Some(u32::MAX);
        assert_eq!(p.add_scene(Orientation::Horizontal), 1);
        assert!(p.validate().is_ok());
    }

    #[test]
    fn preserves_encoder_and_independent_fps_with_legacy_workspace_import() {
        let mut p = Workspace::default();
        p.horizontal.fps = 60;
        p.vertical.fps = 24;
        p.horizontal.outputs.push(Output {
            protocol: Default::default(),
            name: "Encoder test".into(),
            url: "rtmp://example.com/live".into(),
            key: "test-key".into(),
            resolution: p.horizontal.base.clone(),
            quality: "Standard".into(),
            codec: "hevc".into(),
            encoder: Some("hevc_videotoolbox".into()),
            bitrate_kbps: 4500,
            bitrate_mode: Default::default(),
            audio_bitrate_kbps: 128,
            keyframe_interval_secs: 2,
            enabled: true,
            audio: Default::default(),
        });
        assert_eq!(
            Workspace::from_json(p.json().unwrap().as_bytes()).unwrap(),
            p
        );
        let mut legacy = serde_json::to_value(&p).unwrap();
        legacy["horizontal"]["outputs"][0]
            .as_object_mut()
            .unwrap()
            .remove("encoder");
        legacy["horizontal"]["outputs"][0]
            .as_object_mut()
            .unwrap()
            .remove("bitrate_mode");
        legacy["horizontal"]["outputs"][0]
            .as_object_mut()
            .unwrap()
            .remove("keyframe_interval_secs");
        let restored = Workspace::from_json(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&restored).unwrap()["horizontal"]["outputs"][0]["keyframe_interval_secs"],
            2
        );
        let mut configured = serde_json::to_value(&restored).unwrap();
        configured["horizontal"]["outputs"][0]["keyframe_interval_secs"] = 3.into();
        let changed = Workspace::from_json(&serde_json::to_vec(&configured).unwrap()).unwrap();
        assert!(!changed.same_output_profile(&restored, Orientation::Horizontal));
        assert_eq!(
            Workspace::from_json(changed.json().unwrap().as_bytes()).unwrap(),
            changed
        );
        for invalid in [0, 21] {
            configured["horizontal"]["outputs"][0]["keyframe_interval_secs"] = invalid.into();
            assert!(Workspace::from_json(&serde_json::to_vec(&configured).unwrap()).is_err());
        }
        assert_eq!(
            restored.horizontal.outputs[0].bitrate_mode,
            BitrateMode::Vbr
        );
        let mut cbr = restored.clone();
        cbr.horizontal.outputs[0].bitrate_mode = BitrateMode::Cbr;
        assert!(!cbr.same_output_profile(&restored, Orientation::Horizontal));
        assert_eq!(
            Workspace::from_json(cbr.json().unwrap().as_bytes()).unwrap(),
            cbr
        );
        assert_eq!(restored.horizontal.outputs[0].encoder, None);
        assert_eq!(restored.horizontal.fps, 60);
        assert_eq!(restored.vertical.fps, 24);
    }
}

#[cfg(test)]
mod client_extension_tests {
    use super::*;
    #[test]
    fn callback_proxy_settings_are_https_and_keep_device_preferences_local() {
        assert_eq!(
            callback_proxy_uri("").unwrap(),
            "https://app.acheflow.com/callback/"
        );
        assert_eq!(
            callback_proxy_uri("https://callbacks.example/").unwrap(),
            "https://callbacks.example/callback/"
        );
        for invalid in [
            "http://callbacks.example",
            "https://user:password@callbacks.example",
            "https://callbacks.example/path",
            "https://callbacks.example?token=fixture",
            "https://callbacks.example/#fragment",
        ] {
            assert!(normalize_callback_proxy_url(invalid).is_err());
        }
        let local = Workspace {
            callback_proxy_url: "https://server-callback.example".into(),
            client_callback_proxy_url: "https://device-callback.example".into(),
            ..Default::default()
        };
        let server = local.server_configuration();
        assert_eq!(server.callback_proxy_url, local.callback_proxy_url);
        assert!(server.client_callback_proxy_url.is_empty());
        assert!(
            !serde_json::to_string(&server)
                .unwrap()
                .contains("device-callback")
        );
    }
    #[test]
    fn local_provider_settings_migrate_and_persist_but_never_enter_server_configuration() {
        let mut workspace = Workspace::default();
        workspace.extensions.insert(
            "sample".into(),
            ExtensionSettings {
                enabled: true,
                ..Default::default()
            },
        );
        workspace.extensions.insert(
            "alpha".into(),
            ExtensionSettings {
                enabled: true,
                dependencies: Default::default(),
                config: std::collections::BTreeMap::from([(
                    "application".into(),
                    "local-app".into(),
                )]),
            },
        );
        workspace.migrate_client_extensions(["alpha"]);
        assert!(!workspace.extensions.contains_key("alpha"));
        assert!(workspace.client_extensions["alpha"].enabled);
        let local = Workspace::from_json(workspace.json().unwrap().as_bytes()).unwrap();
        assert_eq!(local.client_extensions, workspace.client_extensions);
        let server = local.server_configuration();
        let payload = serde_json::to_value(&server).unwrap();
        assert!(server.client_extensions.is_empty());
        assert!(payload.get("client_extensions").is_none());
        assert!(!payload.to_string().contains("local-app"));
        assert!(server.extensions["sample"].enabled);
        workspace.extensions.insert(
            "alpha".into(),
            ExtensionSettings {
                enabled: false,
                ..Default::default()
            },
        );
        workspace.migrate_client_extensions(["alpha"]);
        assert!(
            workspace.client_extensions["alpha"].enabled,
            "new local settings take precedence over old-format entries"
        );
        assert!(!workspace.extensions.contains_key("alpha"));
    }
}
