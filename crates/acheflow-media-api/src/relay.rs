use crate::workspace::{BitrateMode, Resolution};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayInput {
    Rtmp,
    Srt,
}

pub const MAX_RELAY_ROUTES: usize = 8;
pub const MAX_RELAY_OUTPUTS: usize = 8;

impl RelayInput {
    pub fn path(self) -> &'static str {
        match self {
            Self::Rtmp => "rtmp",
            Self::Srt => "srt",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRelay {
    pub input: RelayInput,
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stream_key: String,
    #[serde(default)]
    pub passphrase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_bitrate_kbps: Option<u32>,
    pub outputs: Vec<RelayOutput>,
}

pub fn valid_rtmp_stream_key(key: &str) -> bool {
    (10..=128).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayOutput {
    pub destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcode: Option<RelayTranscode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayTranscode {
    pub resolution: Resolution,
    pub fps: u32,
    pub codec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    pub bitrate_kbps: u32,
    pub bitrate_mode: BitrateMode,
    pub keyframe_interval_secs: u32,
    pub audio_bitrate_kbps: u32,
}

impl Default for RelayTranscode {
    fn default() -> Self {
        Self {
            resolution: Resolution {
                width: 1920,
                height: 1080,
            },
            fps: 30,
            codec: "h264".into(),
            encoder: None,
            bitrate_kbps: 6000,
            bitrate_mode: BitrateMode::Cbr,
            keyframe_interval_secs: 2,
            audio_bitrate_kbps: 128,
        }
    }
}

impl RelayTranscode {
    pub fn validate(&self) -> Result<(), &'static str> {
        let Resolution { width, height } = self.resolution;
        if !(2..=3840).contains(&width)
            || !(2..=3840).contains(&height)
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || u64::from(width) * u64::from(height) > 3840 * 2160
        {
            return Err("Use even output dimensions with at most 3840 × 2160 pixels.");
        }
        if !(1..=120).contains(&self.fps) || !(1..=20).contains(&self.keyframe_interval_secs) {
            return Err("Use 1–120 FPS and a keyframe interval of 1–20 seconds.");
        }
        if !(100..=100_000).contains(&self.bitrate_kbps)
            || !(64..=320).contains(&self.audio_bitrate_kbps)
        {
            return Err("Use 100–100000 kbps video and 64–320 kbps audio.");
        }
        if self
            .encoder
            .as_deref()
            .is_some_and(|name| !crate::valid_encoder_name(name))
        {
            return Err("Invalid encoder name.");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayPhase {
    WaitingForSource,
    Forwarding,
    Retrying,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RelayStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_limit_kbps: Option<u32>,
    pub routes: Vec<RelayRoute>,
    pub srt_bind: std::net::IpAddr,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayAnalytics {
    pub forwarding: usize,
    pub waiting: usize,
    pub retrying: usize,
    pub outputs: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelayRoute {
    pub input: RelayInput,
    pub port: u16,
    pub phase: RelayPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_bitrate_kbps: Option<u32>,
    /// Destinations contain only the scheme, host and port.
    pub outputs: Vec<RelayOutput>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayPreviewSource {
    pub input: RelayInput,
    pub port: u16,
}
