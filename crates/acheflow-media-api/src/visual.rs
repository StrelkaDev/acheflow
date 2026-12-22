//! Built-in and extension visual source configuration, shared by Studio and output.
use acheflow_extension_api::interaction::ChatEntry;
pub use acheflow_extension_api::visual::{SourceDocument, SourceNode, SourceTag};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceKind {
    #[default]
    Rtmp,
    Srt {
        port: u16,
    },
    Camera {
        device_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<CameraMode>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mirrored: bool,
    },
    Microphone {
        device_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<MicrophoneMode>,
    },
    ApplicationAudio {
        bundle_id: String,
    },
    Arcade,
    StaticImage(StaticImageSource),
    AudioIndicator(AudioIndicatorSource),
    Chat(ChatSource),
    Extension(ExtensionSource),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticImageSource {
    pub image_data: std::sync::Arc<str>,
}

impl StaticImageSource {
    pub const MAX_DATA: usize = 360_000;

    pub fn dimensions(&self) -> Option<(u32, u32)> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        if self.image_data.len() > Self::MAX_DATA {
            return None;
        }
        let data = self.image_data.strip_prefix("data:image/png;base64,")?;
        let header = STANDARD.decode(data.get(..32)?).ok()?;
        if !header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
            return None;
        }
        let width = u32::from_be_bytes(header[16..20].try_into().ok()?);
        let height = u32::from_be_bytes(header[20..24].try_into().ok()?);
        ((1..=1024).contains(&width) && (1..=1024).contains(&height)).then_some((width, height))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioIndicatorSource {
    pub audio_source_id: Option<u32>,
    pub track_id: u8,
    pub threshold_db: i16,
    pub release_ms: u32,
}

impl Default for AudioIndicatorSource {
    fn default() -> Self {
        Self {
            audio_source_id: None,
            track_id: 0,
            threshold_db: -35,
            release_ms: 250,
        }
    }
}

impl SourceKind {
    pub fn is_rtmp(&self) -> bool {
        matches!(self, Self::Rtmp)
    }
    pub fn is_video_input(&self) -> bool {
        matches!(self, Self::Rtmp | Self::Srt { .. } | Self::Camera { .. })
    }
    pub fn is_audio_only(&self) -> bool {
        matches!(
            self,
            Self::Microphone { .. } | Self::ApplicationAudio { .. }
        )
    }
    pub fn is_media_input(&self) -> bool {
        self.is_video_input() || self.is_audio_only()
    }
    pub fn has_audio_input(&self) -> bool {
        matches!(
            self,
            Self::Arcade
                | Self::Rtmp
                | Self::Srt { .. }
                | Self::Microphone { .. }
                | Self::ApplicationAudio { .. }
        )
    }
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Arcade | Self::Rtmp => Ok(()),
            Self::Srt { port } if *port >= 1024 => Ok(()),
            Self::Srt { .. } => Err("SRT port must be between 1024 and 65535".into()),
            Self::Camera {
                device_id, mode, ..
            } => {
                if device_id.is_empty()
                    || device_id.len() > 512
                    || device_id.chars().any(char::is_control)
                {
                    return Err("Invalid camera device identity".into());
                }
                if mode.is_some_and(|mode| !mode.is_valid()) {
                    return Err("Invalid camera capture mode".into());
                }
                Ok(())
            }
            Self::Microphone { device_id, mode } => {
                if device_id.is_empty()
                    || device_id.len() > 512
                    || device_id.chars().any(char::is_control)
                {
                    return Err("Invalid microphone device identity".into());
                }
                if mode.is_some_and(|mode| !mode.is_valid()) {
                    return Err("Invalid microphone capture mode".into());
                }
                Ok(())
            }
            Self::ApplicationAudio { bundle_id } => {
                if bundle_id.is_empty()
                    || bundle_id.len() > 512
                    || bundle_id
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace())
                {
                    return Err("Invalid application bundle identity".into());
                }
                Ok(())
            }
            Self::StaticImage(config) => config
                .dimensions()
                .map(|_| ())
                .ok_or_else(|| "Invalid static image".into()),
            Self::AudioIndicator(config) => {
                if !(-70..=-5).contains(&config.threshold_db)
                    || !(50..=2000).contains(&config.release_ms)
                {
                    return Err("Invalid audio indicator settings".into());
                }
                Ok(())
            }
            Self::Chat(config) => config.validate(),
            Self::Extension(config) => {
                if !acheflow_extension_api::integration::valid_id(&config.extension_id, 64)
                    || !acheflow_extension_api::integration::valid_id(&config.type_id, 64)
                    || config.settings.len() > 32
                    || config
                        .settings
                        .iter()
                        .any(|(k, v)| k.len() > 64 || v.len() > 8192)
                {
                    return Err("invalid extension source identity or settings".into());
                }
                crate::appearance::validate_css(&config.css)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MicrophoneMode {
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_depth: u32,
}

impl MicrophoneMode {
    pub fn is_valid(self) -> bool {
        (1_000..=768_000).contains(&self.sample_rate)
            && (1..=32).contains(&self.channels)
            && (1..=64).contains(&self.bit_depth)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraMode {
    pub width: u32,
    pub height: u32,
    pub duration_value: u32,
    pub duration_scale: u32,
}

impl CameraMode {
    pub fn fps(self) -> f64 {
        f64::from(self.duration_scale) / f64::from(self.duration_value)
    }

    pub fn is_valid(self) -> bool {
        (1..=7680).contains(&self.width)
            && (1..=7680).contains(&self.height)
            && u64::from(self.width) * u64::from(self.height) <= 8_294_400
            && self.duration_scale <= i32::MAX as u32
            && (1.0..=240.0).contains(&self.fps())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExtensionSource {
    pub extension_id: String,
    pub type_id: String,
    pub settings: BTreeMap<String, String>,
    pub css: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatSource {
    pub channels: Vec<String>,
    pub max_messages: u32,
    pub lifetime_ms: u64,
    pub enter_ms: u64,
    pub exit_ms: u64,
    pub css: String,
}
impl Default for ChatSource {
    fn default() -> Self {
        Self {
            channels: vec![],
            max_messages: 20,
            lifetime_ms: 15000,
            enter_ms: 250,
            exit_ms: 300,
            css: DEFAULT_CHAT_CSS.into(),
        }
    }
}
impl ChatSource {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=50).contains(&self.max_messages)
            || !(1000..=3600000).contains(&self.lifetime_ms)
            || self.enter_ms > 10000
            || self.exit_ms > 10000
            || self.channels.len() > 64
            || self.channels.iter().any(|s| s.len() > 256)
        {
            return Err("invalid chat source limits".into());
        }
        crate::appearance::validate_css(&self.css)
    }
    pub fn document(&self, entries: &[ChatEntry], now: u64) -> SourceDocument {
        let selected = entries
            .iter()
            .rev()
            .filter(|entry| {
                !entry.deleted
                    && entry.merged_into.is_none()
                    && now
                        < entry
                            .message
                            .occurred_at_ms
                            .saturating_add(self.lifetime_ms)
                            .saturating_add(self.exit_ms)
                    && entry.message.occurred_at_ms <= now
                    && (self.channels.is_empty()
                        || self.channels.contains(&format!(
                            "{}:{}",
                            entry.message.platform, entry.message.channel_id
                        ))
                        || entry
                            .delivery
                            .iter()
                            .any(|d| self.channels.contains(&d.channel)))
            })
            .take(self.max_messages as usize)
            .collect::<Vec<_>>();
        let mut children = vec![];
        for entry in selected.into_iter().rev() {
            let message = &entry.message;
            let mut classes = "chat-message".to_owned();
            for role in ["broadcaster", "moderator"] {
                if message.roles.iter().any(|r| r == role) {
                    classes.push(' ');
                    classes.push_str(role);
                }
            }
            let node = |tag, classes: &str, text: &str| SourceNode {
                tag,
                classes: classes.into(),
                text: bounded_text(text, 3072),
                ..Default::default()
            };
            children.push(SourceNode {
                classes,
                animation_at_ms: Some(message.occurred_at_ms),
                exit_at_ms: Some(message.occurred_at_ms.saturating_add(self.lifetime_ms)),
                remove_at_ms: Some(
                    message
                        .occurred_at_ms
                        .saturating_add(self.lifetime_ms)
                        .saturating_add(self.exit_ms),
                ),
                children: vec![
                    node(SourceTag::Span, "chat-platform", &message.platform),
                    node(SourceTag::Strong, "chat-author", &message.display_name),
                    node(SourceTag::Span, "chat-body", &message.text),
                ],
                ..Default::default()
            });
        }
        SourceDocument {
            css: format!(
                ":root{{--chat-enter-duration:{}ms;--chat-exit-duration:{}ms;}}\n{}",
                self.enter_ms, self.exit_ms, self.css
            ),
            nodes: vec![SourceNode {
                classes: "chat".into(),
                children,
                ..Default::default()
            }],
        }
    }
}
fn bounded_text(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}
pub const DEFAULT_CHAT_CSS: &str = r#"
.chat {display:flex;flex-direction:column;justify-content:flex-end;gap:8px;height:100%;padding:12px;box-sizing:border-box;font-family:sans-serif;font-size:22px;color:white;}
.chat-message {padding:10px 14px;border-radius:12px;background:#10151de6;overflow-wrap:anywhere;}
.chat-platform {font-size:13px;color:#ff9944;margin-right:8px;}
.chat-author {font-weight:700;margin-right:8px;}
.chat-body {white-space:pre-wrap;}
.entering {animation:chat-enter var(--chat-enter-duration) ease-out both;}
.leaving {animation:chat-exit var(--chat-exit-duration) ease-in both;}
@keyframes chat-enter {from {opacity:0;transform:translateX(24px);}to {opacity:1;transform:translateX(0px);}}
@keyframes chat-exit {from {opacity:1;transform:translateX(0px);}to {opacity:0;transform:translateX(-24px);}}
"#;

pub fn source_documents(
    sources: &[crate::workspace::Source],
    chat: &[ChatEntry],
    frames: &[acheflow_extension_api::visual::VisualSourceFrame],
    now: u64,
) -> std::collections::HashMap<u32, SourceDocument> {
    sources
        .iter()
        .filter_map(|source| {
            let document = match &source.kind {
                SourceKind::Rtmp
                | SourceKind::Srt { .. }
                | SourceKind::Camera { .. }
                | SourceKind::Arcade
                | SourceKind::StaticImage(_)
                | SourceKind::AudioIndicator(_)
                | SourceKind::ApplicationAudio { .. }
                | SourceKind::Microphone { .. } => {
                    return None;
                }
                SourceKind::Chat(settings) => settings.document(chat, now),
                SourceKind::Extension(settings) => {
                    let mut document = frames
                        .iter()
                        .find(|frame| {
                            frame.source_id == source.id
                                && frame.extension_id == settings.extension_id
                                && frame.type_id == settings.type_id
                        })?
                        .document
                        .clone();
                    document.css.push('\n');
                    document.css.push_str(&settings.css);
                    document
                }
            };
            Some((source.id, document))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_extension_api::interaction::ChatMessage;

    #[test]
    fn older_camera_sources_default_to_auto_without_mirroring() {
        let legacy = serde_json::json!({"type":"camera","device_id":"fixture"});
        let source: SourceKind = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(
            source,
            SourceKind::Camera {
                device_id: "fixture".into(),
                mode: None,
                mirrored: false,
            }
        );
        assert_eq!(serde_json::to_value(source).unwrap(), legacy);
    }
    fn entry(at: u64) -> ChatEntry {
        ChatEntry {
            cursor: 1,
            message: ChatMessage {
                platform: "fixture".into(),
                channel_id: "channel".into(),
                message_id: "message".into(),
                user_id: "user".into(),
                display_name: "Viewer".into(),
                text: "<script>message</script>".into(),
                roles: vec![],
                occurred_at_ms: at,
            },
            deleted: false,
            merged_into: None,
            delivery: vec![],
        }
    }
    #[test]
    fn chat_lifecycle_has_stable_animation_times_and_respects_deletion() {
        let settings = ChatSource::default();
        let entries = vec![entry(1000)];
        let entering = settings.document(&entries, 1100);
        assert_eq!(entering.nodes[0].children[0].animation_at_ms, Some(1000));
        assert_eq!(entering.nodes[0].children[0].exit_at_ms, Some(16000));
        assert_eq!(entering, settings.document(&entries, 1500));
        let leaving = settings.document(&entries, 16001);
        assert_eq!(entering, leaving);
        assert!(
            settings.document(&entries, 16300).nodes[0]
                .children
                .is_empty()
        );
        let mut deleted = entries;
        deleted[0].deleted = true;
        assert!(
            settings.document(&deleted, 1100).nodes[0]
                .children
                .is_empty()
        );
        entering.validate().unwrap();
        settings.validate().unwrap();
    }
    #[test]
    fn legacy_sources_default_to_rtmp_and_chat_needs_no_ingest_credentials() {
        let mut workspace = crate::workspace::Workspace::default();
        workspace.add_source();
        let mut json = serde_json::to_value(&workspace.sources[0]).unwrap();
        json.as_object_mut().unwrap().remove("kind");
        let legacy: crate::workspace::Source = serde_json::from_value(json).unwrap();
        assert!(legacy.kind.is_rtmp());
        workspace.sources[0].kind = SourceKind::Chat(ChatSource::default());
        workspace.sources[0].url.clear();
        workspace.sources[0].key.clear();
        workspace.validate().unwrap();
    }
    #[test]
    fn channel_filters_and_message_limits_are_applied_before_rendering() {
        let mut settings = ChatSource {
            max_messages: 1,
            ..Default::default()
        };
        let mut second = entry(1001);
        second.message.message_id = "second".into();
        assert_eq!(
            settings.document(&[entry(1000), second], 1500).nodes[0]
                .children
                .len(),
            1
        );
        settings.channels = vec!["other:channel".into()];
        assert!(
            settings.document(&[entry(1000)], 1500).nodes[0]
                .children
                .is_empty()
        );
    }

    #[test]
    fn microphone_capture_quality_roundtrips_and_legacy_sources_use_auto() {
        let legacy = serde_json::json!({"type": "microphone", "device_id": "test-mic"});
        let source: SourceKind = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&source).unwrap(), legacy);
        assert_eq!(
            source,
            SourceKind::Microphone {
                device_id: "test-mic".into(),
                mode: None
            }
        );

        let configured = SourceKind::Microphone {
            device_id: "test-mic".into(),
            mode: Some(MicrophoneMode {
                sample_rate: 44_100,
                channels: 2,
                bit_depth: 24,
            }),
        };
        configured.validate().unwrap();
        assert_eq!(
            serde_json::from_value::<SourceKind>(serde_json::to_value(&configured).unwrap())
                .unwrap(),
            configured
        );
        let invalid = SourceKind::Microphone {
            device_id: "test-mic".into(),
            mode: Some(MicrophoneMode {
                sample_rate: 0,
                channels: 2,
                bit_depth: 24,
            }),
        };
        assert!(invalid.validate().is_err());
    }
    #[test]
    fn application_audio_persists_identity_and_rejects_duplicate_routes() {
        let kind = SourceKind::ApplicationAudio {
            bundle_id: "org.example.player".into(),
        };
        assert!(kind.is_audio_only() && kind.has_audio_input() && !kind.is_video_input());
        let encoded = serde_json::to_value(&kind).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({"type":"application_audio","bundle_id":"org.example.player"})
        );
        assert_eq!(serde_json::from_value::<SourceKind>(encoded).unwrap(), kind);
        assert!(serde_json::from_value::<SourceKind>(serde_json::json!({"type":"application_audio","bundle_id":"org.example.player","pid":42})).is_err());
        let mut workspace = crate::workspace::Workspace::default();
        workspace.add_source();
        workspace.sources[0].kind = kind.clone();
        workspace.validate().unwrap();
        workspace.add_source();
        workspace.sources[1].kind = kind;
        assert!(
            workspace
                .validate()
                .unwrap_err()
                .contains("application can only")
        );
        workspace.sources[1].kind = SourceKind::ApplicationAudio {
            bundle_id: "org.example.other".into(),
        };
        workspace.validate().unwrap();
        for bundle_id in ["", "org.example.\nplayer", "org.example. player"] {
            assert!(
                SourceKind::ApplicationAudio {
                    bundle_id: bundle_id.into()
                }
                .validate()
                .is_err()
            );
        }
    }
}
