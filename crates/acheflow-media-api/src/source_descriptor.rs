//! Runtime kinds carry implementation-specific state. Transfer and Studio
//! resolve their identities and capabilities through the same descriptors.
use crate::visual::{ExtensionSource, SourceKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy)]
pub struct SourceDescriptor {
    pub id: &'static str,
    pub label: &'static str,
    pub schema_version: u32,
    pub capture: bool,
    pub audio: bool,
    pub video: bool,
    pub binding: bool,
}

const fn source(
    id: &'static str,
    label: &'static str,
    capture: bool,
    audio: bool,
    video: bool,
    binding: bool,
) -> SourceDescriptor {
    SourceDescriptor {
        id,
        label,
        schema_version: 1,
        capture,
        audio,
        video,
        binding,
    }
}

pub const SOURCES: &[SourceDescriptor] = &[
    source("rtmp", "RTMP", true, true, true, true),
    source("srt", "SRT", true, true, true, true),
    source("camera", "Camera", true, false, true, true),
    source("microphone", "Microphone", true, true, false, true),
    source(
        "application_audio",
        "Application audio",
        true,
        true,
        false,
        true,
    ),
    source(
        "audio_indicator",
        "Audio indicator",
        false,
        false,
        true,
        false,
    ),
    source("arcade", "Acheflow Arcade", false, true, true, false),
    source("static_image", "Static Image", false, false, true, false),
    source("chat", "Chat", false, false, true, false),
    source("extension", "Extension source", false, false, true, true),
];

pub fn descriptor(id: &str) -> Option<&'static SourceDescriptor> {
    SOURCES.iter().find(|source| source.id == id)
}

impl SourceKind {
    pub fn descriptor(&self) -> &'static SourceDescriptor {
        let id = match self {
            Self::Rtmp => "rtmp",
            Self::Srt { .. } => "srt",
            Self::Camera { .. } => "camera",
            Self::Microphone { .. } => "microphone",
            Self::ApplicationAudio { .. } => "application_audio",
            Self::AudioIndicator(_) => "audio_indicator",
            Self::Arcade => "arcade",
            Self::StaticImage(_) => "static_image",
            Self::Chat(_) => "chat",
            Self::Extension(_) => "extension",
        };
        descriptor(id).expect("registered built-in source")
    }

    pub fn type_key(&self) -> String {
        match self {
            Self::Extension(e) => format!("{}:{}", e.extension_id, e.type_id),
            _ => format!("acheflow:{}", self.descriptor().id),
        }
    }
}

// Preserve the v1 project shape. Only explicitly portable fields can be
// constructed here, even when a new local setting is added to a capture.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "Portable")]
pub struct SharedSourceKind {
    #[serde(flatten)]
    wire: Portable,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Portable {
    #[serde(rename = "type")]
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    appearance: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extension_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    type_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    css: Option<String>,
}

impl TryFrom<Portable> for SharedSourceKind {
    type Error = String;
    fn try_from(wire: Portable) -> Result<Self, String> {
        let kind = Self { wire };
        let shape = kind.restore(1, 0, None)?;
        if let SourceKind::Chat(chat) = &shape
            && !chat.channels.is_empty()
        {
            return Err("Shared chat contains local channels".into());
        }
        Ok(kind)
    }
}

impl SharedSourceKind {
    pub fn export(kind: &SourceKind) -> Self {
        let mut wire = Portable {
            id: kind.descriptor().id.into(),
            appearance: None,
            extension_id: None,
            type_id: None,
            css: None,
        };
        match kind {
            SourceKind::Chat(chat) => {
                let mut portable = chat.clone();
                portable.channels.clear();
                wire.appearance = Some(serde_json::json!(portable));
            }
            SourceKind::AudioIndicator(indicator) => {
                wire.appearance = Some(serde_json::json!(indicator))
            }
            SourceKind::StaticImage(image) => wire.appearance = Some(serde_json::json!(image)),
            SourceKind::Extension(e) => {
                wire.extension_id = Some(e.extension_id.clone());
                wire.type_id = Some(e.type_id.clone());
                wire.css = Some(e.css.clone());
            }
            _ => {}
        }
        Self { wire }
    }
    pub fn descriptor(&self) -> &'static SourceDescriptor {
        descriptor(&self.wire.id).expect("validated shared source")
    }
    pub fn type_key(&self) -> String {
        match (&self.wire.extension_id, &self.wire.type_id) {
            (Some(owner), Some(id)) => format!("{owner}:{id}"),
            _ => format!("acheflow:{}", self.wire.id),
        }
    }
    pub fn compatible(&self, local: &SourceKind) -> bool {
        self.descriptor().id == local.descriptor().id && self.type_key() == local.type_key()
    }

    pub(crate) fn restore(
        &self,
        id: u32,
        index: usize,
        local: Option<&SourceKind>,
    ) -> Result<SourceKind, String> {
        let w = &self.wire;
        let spec = descriptor(&w.id).ok_or("Unknown source descriptor")?;
        let invalid = "Invalid portable source fields";
        let local = local.filter(|kind| self.compatible(kind));
        if spec.id == "extension" {
            if w.appearance.is_some() {
                return Err(invalid.into());
            }
            let e = ExtensionSource {
                extension_id: w.extension_id.clone().ok_or(invalid)?,
                type_id: w.type_id.clone().ok_or(invalid)?,
                settings: match local {
                    Some(SourceKind::Extension(e)) => e.settings.clone(),
                    _ => Default::default(),
                },
                css: w.css.clone().ok_or(invalid)?,
            };
            let kind = SourceKind::Extension(e);
            kind.validate()?;
            return Ok(kind);
        }
        if w.extension_id.is_some() || w.type_id.is_some() || w.css.is_some() {
            return Err(invalid.into());
        }
        if spec.capture {
            if w.appearance.is_some() {
                return Err(invalid.into());
            }
            if let Some(kind) = local {
                return Ok(kind.clone());
            }
            // Disconnected draft placeholders. Activation requires a real binding.
            return Ok(match spec.id {
                "rtmp" => SourceKind::Rtmp,
                "srt" => SourceKind::Srt {
                    port: 1024u16.saturating_add(index as u16),
                },
                "camera" => SourceKind::Camera {
                    device_id: id.to_string(),
                    mode: None,
                    mirrored: false,
                },
                "microphone" => SourceKind::Microphone {
                    device_id: id.to_string(),
                    mode: None,
                },
                "application_audio" => SourceKind::ApplicationAudio {
                    bundle_id: format!("validation.application.{id}"),
                },
                _ => return Err(invalid.into()),
            });
        }
        if spec.id == "arcade" && w.appearance.is_none() {
            return Ok(SourceKind::Arcade);
        }
        let appearance = w.appearance.clone().ok_or(invalid)?;
        match spec.id {
            "static_image" => serde_json::from_value(appearance).map(SourceKind::StaticImage),
            "audio_indicator" => serde_json::from_value(appearance).map(SourceKind::AudioIndicator),
            "chat" => {
                serde_json::from_value::<crate::visual::ChatSource>(appearance).map(|mut chat| {
                    if let Some(SourceKind::Chat(old)) = local {
                        chat.channels.clone_from(&old.channels);
                    }
                    SourceKind::Chat(chat)
                })
            }
            _ => return Err(invalid.into()),
        }
        .map_err(|_| invalid.into())
    }
}

#[test]
fn legacy_project_fields_are_portable_and_local_bindings_stay_local() {
    use serde_json::json;
    let camera = SourceKind::Camera {
        device_id: "private-device".into(),
        mode: None,
        mirrored: true,
    };
    let ext = SourceKind::Extension(ExtensionSource {
        extension_id: "missing".into(),
        type_id: "overlay".into(),
        settings: [("key".into(), "private-token".into())].into(),
        css: ".a { color: red; }".into(),
    });
    for local in [
        camera,
        ext,
        SourceKind::Chat(crate::visual::ChatSource {
            channels: vec!["private-channel".into()],
            ..Default::default()
        }),
    ] {
        let saved = serde_json::to_value(&local).unwrap();
        let recovered: SourceKind = serde_json::from_value(saved).unwrap();
        let portable = serde_json::to_value(SharedSourceKind::export(&recovered)).unwrap();
        assert!(!portable.to_string().contains("private-"));
        let kind: SharedSourceKind = serde_json::from_value(portable.clone()).unwrap();
        assert_eq!(kind.type_key(), local.type_key());
        assert_eq!(kind.restore(1, 0, Some(&local)).unwrap(), local);
        assert_eq!(serde_json::to_value(kind).unwrap(), portable);
    }
    for value in [
        json!({"type":"camera","device_id":"foreign"}),
        json!({"type":"rtmp","key":"foreign"}),
        json!({"type":"chat","appearance":{"channels":["foreign"]}}),
        json!({"type":"unknown"}),
    ] {
        assert!(serde_json::from_value::<SharedSourceKind>(value).is_err());
    }
}
