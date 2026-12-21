use acheflow_media_api::{
    live::ApiError,
    server::{ServerSettings, ServerSettingsStatus},
};
use axum::{Json, extract::State, http::StatusCode};
use clap::Parser;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};
use tokio::sync::Mutex;

#[derive(Debug, Default, Parser)]
#[command(version, about = "Acheflow stream server")]
pub struct Args {
    /// Serve network directory, anchor and moderation APIs without studio execution.
    #[arg(long, conflicts_with_all = ["native_links", "forward_stdin", "rtmp_listen", "rtmp_port"])]
    pub infrastructure_only: bool,
    /// Desktop-owned process: parent stdin lifetime controls graceful shutdown.
    #[arg(long, conflicts_with = "forward_stdin")]
    pub desktop_managed: bool,
    /// Enable same-user native link reception (one server per runtime directory).
    #[arg(long)]
    pub native_links: bool,
    /// Read an exact forwarding URL from stdin; hand off or start a native-link server.
    #[arg(long)]
    pub forward_stdin: bool,
    /// Server settings JSON file.
    #[arg(long, env = "ACHEFLOW_CONFIG", default_value = "acheflow-server.json")]
    pub config: PathBuf,
    /// HTTP(S) bind host/IP, optionally including a port (IPv6: [::1]:21295).
    #[arg(long)]
    pub listen: Option<String>,
    /// HTTP(S) port; overrides the port in --listen.
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,
    /// RTMP(S) bind host/IP, optionally including a port.
    #[arg(long)]
    pub rtmp_listen: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub rtmp_port: Option<u16>,
    /// HTTPS PEM certificate chain path on the server (requires --http-key).
    #[arg(long, env = "ACHEFLOW_HTTP_CERT")]
    pub http_cert: Option<String>,
    /// HTTPS PEM private key path on the server.
    #[arg(long, env = "ACHEFLOW_HTTP_KEY")]
    pub http_key: Option<String>,
    /// RTMPS PEM certificate chain path on the server (requires --rtmp-key).
    #[arg(long, env = "ACHEFLOW_RTMP_CERT")]
    pub rtmp_cert: Option<String>,
    /// RTMPS PEM private key path on the server.
    #[arg(long, env = "ACHEFLOW_RTMP_KEY")]
    pub rtmp_key: Option<String>,
}

pub struct SettingsState {
    pub active: ServerSettings,
    saved: Mutex<ServerSettings>,
    startup_saved: ServerSettings,
    path: PathBuf,
    overrides: Vec<String>,
    egress_fallback: u32,
    pub egress_limit: Arc<AtomicU32>,
}

pub fn load(path: &Path) -> Result<ServerSettings, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("Invalid settings file {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ServerSettings::default()),
        Err(e) => Err(format!("Cannot read settings file {}: {e}", path.display())),
    }
}

fn listen(value: &str, host: &mut String, port: &mut u16) {
    if let Ok(address) = value.parse::<SocketAddr>() {
        *host = address.ip().to_string();
        *port = address.port();
    } else {
        if let Some((name, number)) = value.rsplit_once(':')
            && !name.contains(':')
            && let Ok(number) = number.parse::<u16>()
        {
            *host = name.to_owned();
            *port = number;
            return;
        }
        *host = value.to_owned();
    }
}

impl Args {
    fn apply(&self, settings: &mut ServerSettings) -> Vec<String> {
        let mut overrides = Vec::new();
        for (name, value, host, port) in [
            (
                "--listen",
                &self.listen,
                &mut settings.http_host,
                &mut settings.http_port,
            ),
            (
                "--rtmp-listen",
                &self.rtmp_listen,
                &mut settings.rtmp_host,
                &mut settings.rtmp_port,
            ),
        ] {
            if let Some(value) = value {
                listen(value, host, port);
                overrides.push(name.into());
            }
        }
        for (name, value, target) in [
            ("--port", self.port, &mut settings.http_port),
            ("--rtmp-port", self.rtmp_port, &mut settings.rtmp_port),
        ] {
            if let Some(value) = value {
                *target = value;
                overrides.push(name.into());
            }
        }
        for (name, value, target) in [
            (
                "--http-cert / ACHEFLOW_HTTP_CERT",
                &self.http_cert,
                &mut settings.http_tls.cert,
            ),
            (
                "--http-key / ACHEFLOW_HTTP_KEY",
                &self.http_key,
                &mut settings.http_tls.key,
            ),
            (
                "--rtmp-cert / ACHEFLOW_RTMP_CERT",
                &self.rtmp_cert,
                &mut settings.rtmp_tls.cert,
            ),
            (
                "--rtmp-key / ACHEFLOW_RTMP_KEY",
                &self.rtmp_key,
                &mut settings.rtmp_tls.key,
            ),
        ] {
            if let Some(value) = value {
                target.clone_from(value);
                overrides.push(name.into());
            }
        }
        overrides
    }
}

impl SettingsState {
    pub fn from_args(args: Args) -> Result<Arc<Self>, String> {
        let saved = load(&args.config)?;
        let mut active = saved.clone();
        let mut overrides = Vec::new();
        for (name, host, port) in [
            (
                "ACHEFLOW_HTTP_ADDR",
                &mut active.http_host,
                &mut active.http_port,
            ),
            (
                "ACHEFLOW_RTMP_ADDR",
                &mut active.rtmp_host,
                &mut active.rtmp_port,
            ),
        ] {
            if let Ok(value) = std::env::var(name) {
                let address: SocketAddr = value.parse().map_err(|e| format!("{name}: {e}"))?;
                *host = address.ip().to_string();
                *port = address.port();
                overrides.push(name.into());
            }
        }
        overrides.extend(args.apply(&mut active));
        active.validate()?;
        if args.desktop_managed {
            validate_managed(&active)?;
        }
        let egress_fallback = std::env::var("ACHEFLOW_RELAY_EGRESS_KBPS")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or_default();
        let egress_limit = Arc::new(AtomicU32::new(
            saved.egress_limit_kbps.unwrap_or(egress_fallback),
        ));
        Ok(Arc::new(Self {
            egress_fallback,
            egress_limit,
            active,
            startup_saved: saved.clone(),
            saved: Mutex::new(saved),
            path: args.config,
            overrides,
        }))
    }

    async fn status(&self) -> ServerSettingsStatus {
        let saved = self.saved.lock().await.clone();
        let mut active = self.active.clone();
        let mut startup_saved = self.startup_saved.clone();
        active.egress_limit_kbps = saved.egress_limit_kbps;
        startup_saved.egress_limit_kbps = saved.egress_limit_kbps;
        let restart_required = saved != active && saved != startup_saved;
        let limit = self.egress_limit.load(Ordering::Relaxed);
        active.egress_limit_kbps =
            (limit != 0 || saved.egress_limit_kbps.is_some()).then_some(limit);
        ServerSettingsStatus {
            restart_required,
            active,
            saved,
            overrides: self.overrides.clone(),
        }
    }

    async fn save(&self, mut settings: ServerSettings) -> Result<(), String> {
        let mut saved = self.saved.lock().await;
        if settings.egress_limit_kbps.is_none() {
            settings.egress_limit_kbps = saved.egress_limit_kbps;
        }
        self.save_locked(&mut saved, settings).await
    }

    async fn save_egress(&self, kbps: u32) -> Result<(), String> {
        let mut saved = self.saved.lock().await;
        let mut pending = saved.clone();
        pending.egress_limit_kbps = Some(kbps);
        self.save_locked(&mut saved, pending).await
    }

    async fn save_locked(
        &self,
        saved: &mut ServerSettings,
        settings: ServerSettings,
    ) -> Result<(), String> {
        settings.validate()?;
        let path = self.path.clone();
        let pending = settings.clone();
        tokio::task::spawn_blocking(move || persist(&path, &pending))
            .await
            .map_err(|e| format!("Settings worker failed: {e}"))??;
        self.egress_limit.store(
            settings.egress_limit_kbps.unwrap_or(self.egress_fallback),
            Ordering::Relaxed,
        );
        *saved = settings;
        Ok(())
    }
}

fn validate_managed(settings: &ServerSettings) -> Result<(), String> {
    for (host, tls) in [
        (&settings.http_host, &settings.http_tls),
        (&settings.rtmp_host, &settings.rtmp_tls),
    ] {
        if !host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
            || !tls.cert.is_empty()
        {
            return Err(
                "Desktop-managed listeners must use loopback or wildcard IPs without TLS".into(),
            );
        }
    }
    Ok(())
}

fn persist(path: &Path, settings: &ServerSettings) -> Result<(), String> {
    crate::tls::load(&settings.http_tls)?;
    crate::tls::load(&settings.rtmp_tls)?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create settings directory: {e}"))?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, bytes).map_err(|e| format!("Cannot save settings: {e}"))?;
    std::fs::rename(&temporary, path).map_err(|e| format!("Cannot replace settings: {e}"))
}

pub async fn get(State(state): State<Arc<SettingsState>>) -> Json<ServerSettingsStatus> {
    Json(state.status().await)
}

pub async fn save(
    State(state): State<Arc<SettingsState>>,
    Json(settings): Json<ServerSettings>,
) -> Result<Json<ServerSettingsStatus>, (StatusCode, Json<ApiError>)> {
    state
        .save(settings)
        .await
        .map_err(|error| (StatusCode::BAD_REQUEST, Json(ApiError { error })))?;
    Ok(Json(state.status().await))
}

pub async fn get_egress(State(state): State<Arc<SettingsState>>) -> Json<u32> {
    Json(state.egress_limit.load(Ordering::Relaxed))
}

pub async fn save_egress(
    State(state): State<Arc<SettingsState>>,
    Json(kbps): Json<u32>,
) -> Result<Json<u32>, (StatusCode, Json<ApiError>)> {
    state
        .save_egress(kbps)
        .await
        .map_err(|error| (StatusCode::BAD_REQUEST, Json(ApiError { error })))?;
    Ok(Json(kbps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_listeners_allow_loopback_and_wildcard_but_reject_specific_remote_ips_and_tls() {
        assert!(validate_managed(&ServerSettings::default()).is_ok());
        for host in ["0.0.0.0", "::"] {
            let settings = ServerSettings {
                http_host: host.into(),
                rtmp_host: host.into(),
                ..Default::default()
            };
            assert!(validate_managed(&settings).is_ok(), "{host}");
        }
        for host in ["192.0.2.1", "localhost"] {
            let settings = ServerSettings {
                http_host: host.into(),
                ..Default::default()
            };
            assert!(validate_managed(&settings).is_err(), "{host}");
        }
        let mut settings = ServerSettings {
            rtmp_host: "::1".into(),
            ..Default::default()
        };
        assert!(validate_managed(&settings).is_ok());
        settings.rtmp_tls.cert = "certificate.pem".into();
        settings.rtmp_tls.key = "key.pem".into();
        assert!(validate_managed(&settings).is_err());
    }

    #[test]
    fn cli_port_wins_over_listen_port_and_preserves_rtmp() {
        let args = Args::try_parse_from([
            "acheflow-server",
            "--listen",
            "[::1]:9000",
            "--port",
            "21296",
            "--rtmp-listen",
            "0.0.0.0",
            "--http-cert",
            "/cert.pem",
            "--http-key",
            "/key.pem",
        ])
        .unwrap();
        let mut settings = ServerSettings::default();
        args.apply(&mut settings);
        assert_eq!(
            (settings.http_host.as_str(), settings.http_port),
            ("::1", 21296)
        );
        assert_eq!(
            (settings.rtmp_host.as_str(), settings.rtmp_port),
            ("0.0.0.0", 1935)
        );
        assert_eq!(settings.http_tls.cert, "/cert.pem");
        assert!(settings.validate().is_ok());
        assert!(Args::try_parse_from(["server", "--port", "0"]).is_err());
        assert!(Args::try_parse_from(["server", "--port", "65536"]).is_err());
        assert!(Args::try_parse_from(["server", "--desktop-managed", "--native-links"]).is_ok());
        assert!(Args::try_parse_from(["server", "--desktop-managed", "--forward-stdin"]).is_err());
    }

    #[tokio::test]
    async fn settings_persist_without_changing_active_listener() {
        let path =
            std::env::temp_dir().join(format!("acheflow-settings-{}.json", std::process::id()));
        let state = SettingsState {
            active: ServerSettings::default(),
            startup_saved: ServerSettings::default(),
            saved: Mutex::new(ServerSettings::default()),
            path: path.clone(),
            overrides: vec![],
            egress_fallback: 0,
            egress_limit: Default::default(),
        };
        let settings = ServerSettings {
            rtmp_host: "0.0.0.0".into(),
            rtmp_port: 1940,
            ..Default::default()
        };
        state.save(settings.clone()).await.unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        assert_eq!(state.active.rtmp_port, 1935);
        assert!(state.status().await.restart_required);
        let restarted = SettingsState {
            active: settings.clone(),
            startup_saved: settings.clone(),
            saved: Mutex::new(settings.clone()),
            path: path.clone(),
            overrides: vec![],
            egress_fallback: 0,
            egress_limit: Default::default(),
        };
        assert!(!restarted.status().await.restart_required);
        let mut invalid = settings.clone();
        invalid.http_tls.cert = "/missing.pem".into();
        invalid.http_tls.key = "/missing.key".into();
        assert!(state.save(invalid).await.is_err());
        assert_eq!(load(&path).unwrap(), settings);
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    #[tokio::test]
    async fn egress_settings_apply_without_a_restart_and_persist() {
        let root = std::env::temp_dir().join(format!(
            "acheflow-egress-settings-{}",
            acheflow_media_api::workspace::new_token()
        ));
        let args = || Args {
            config: root.join("server.json"),
            ..Default::default()
        };
        let settings = SettingsState::from_args(args()).unwrap();
        let runtime = crate::live::Runtime::new(Default::default(), "127.0.0.1:1935".into());
        assert!(
            runtime
                .relay
                .egress_limit
                .set(settings.egress_limit.clone())
                .is_ok()
        );
        settings.save_egress(12_000).await.unwrap();
        assert_eq!(runtime.status().await.egress_limit_kbps, Some(12_000));
        assert_eq!(
            settings.status().await.active.egress_limit_kbps,
            Some(12_000)
        );
        assert!(!settings.status().await.restart_required);
        let reopened = SettingsState::from_args(args()).unwrap();
        assert_eq!(reopened.egress_limit.load(Ordering::Relaxed), 12_000);
        settings.save_egress(0).await.unwrap();
        assert_eq!(runtime.relay.egress_limit_kbps(), None);
        assert_eq!(load(&args().config).unwrap().egress_limit_kbps, Some(0));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn custom_settings_path_is_created_and_restored_by_a_new_server_state() {
        let root = std::env::temp_dir().join(format!(
            "acheflow-server-settings-{}",
            acheflow_media_api::workspace::new_token()
        ));
        let path = root.join("nested/server.json");
        let state = SettingsState::from_args(Args {
            config: path.clone(),
            port: Some(22295),
            rtmp_port: Some(2935),
            ..Default::default()
        })
        .unwrap();
        let settings = ServerSettings {
            http_port: 22296,
            rtmp_port: 2936,
            ..Default::default()
        };
        state.save(settings.clone()).await.unwrap();
        assert_eq!(state.active.http_port, 22295);
        let restarted = SettingsState::from_args(Args {
            config: path.clone(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(restarted.status().await.saved, settings);
        assert!(!restarted.status().await.restart_required);
        let before = std::fs::read(&path).unwrap();
        let invalid = ServerSettings {
            http_port: 0,
            ..settings
        };
        assert!(state.save(invalid).await.is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
        std::fs::remove_dir_all(root).unwrap();
    }
}
