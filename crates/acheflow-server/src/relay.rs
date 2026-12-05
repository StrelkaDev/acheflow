use crate::{live::RuntimeState, rtmp};
use acheflow_media_api::{
    MediaCapabilities, MediaType,
    live::ApiError,
    relay::{
        MAX_RELAY_OUTPUTS, MAX_RELAY_ROUTES, RelayInput, RelayOutput, RelayPhase, RelayRoute,
        RelayStatus, StartRelay, valid_rtmp_stream_key,
    },
    workspace::OutputProtocol,
};
use axum::{
    Json, Router,
    extract::{Path as RoutePath, State},
    http::StatusCode,
    routing::{delete, get},
};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    process::Command,
    sync::{Mutex, mpsc, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub(crate) struct Relay {
    srt_bind: IpAddr,
    shutdown: CancellationToken,
    sessions: Mutex<Vec<Session>>,
}

struct Session {
    cancel: CancellationToken,
    task: JoinHandle<()>,
    phase: watch::Receiver<RelayPhase>,
    route: RelayRoute,
}

type Error = (StatusCode, Json<ApiError>);

impl Relay {
    pub(crate) fn new(srt_bind: IpAddr, shutdown: CancellationToken) -> Self {
        Self {
            srt_bind,
            shutdown,
            sessions: Mutex::new(Vec::new()),
        }
    }

    pub(crate) async fn active(&self) -> bool {
        self.sessions
            .lock()
            .await
            .iter()
            .any(|session| !session.task.is_finished())
    }

    pub(crate) async fn stop(&self) -> RelayStatus {
        let mut sessions = self.sessions.lock().await;
        for session in sessions.iter() {
            session.cancel.cancel();
        }
        // Keep the entries until the FFmpeg processes exit, even if a caller drops Stop.
        while let Some(session) = sessions.last_mut() {
            let _ = (&mut session.task).await;
            sessions.pop();
        }
        self.status(&sessions)
    }

    fn status(&self, sessions: &[Session]) -> RelayStatus {
        RelayStatus {
            routes: sessions
                .iter()
                .filter(|session| !session.task.is_finished())
                .map(|session| {
                    let mut route = session.route.clone();
                    route.phase = *session.phase.borrow();
                    route
                })
                .collect(),
            srt_bind: self.srt_bind,
        }
    }
}

pub(crate) fn routes(runtime: RuntimeState) -> Router {
    Router::new()
        .route("/api/relay", get(status).post(start).delete(stop))
        .route("/api/relay/{input}/{port}", delete(stop_route))
        .layer(axum::extract::DefaultBodyLimit::max(48 * 1024))
        .with_state(runtime)
}

async fn status(State(runtime): State<RuntimeState>) -> Json<RelayStatus> {
    let sessions = runtime.relay.sessions.lock().await;
    Json(runtime.relay.status(&sessions))
}

async fn start(
    State(runtime): State<RuntimeState>,
    Json(request): Json<StartRelay>,
) -> Result<Json<RelayStatus>, Error> {
    // All starts and stops in both modes take the same lock, including the
    // period before a worker appears in either mode's status.
    let _control = runtime.control.lock().await;
    if !runtime.formats.lock().await.is_empty() {
        return Err(error(
            StatusCode::CONFLICT,
            "Stop Live before starting Relay.",
        ));
    }
    let relay = &runtime.relay;
    let mut sessions = relay.sessions.lock().await;
    sessions.retain(|session| !session.task.is_finished());
    if sessions
        .iter()
        .any(|session| session.route.input == request.input && session.route.port == request.port)
    {
        return Err(error(
            StatusCode::CONFLICT,
            "That input already has an active relay route.",
        ));
    }
    if sessions.len() >= MAX_RELAY_ROUTES {
        return Err(error(
            StatusCode::CONFLICT,
            "Stop a relay route before starting more inputs.",
        ));
    }
    let mut settings = Settings::new(request, relay.srt_bind)
        .map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
    let executable = if settings.input == RelayInput::Srt
        || settings
            .outputs
            .iter()
            .any(|output| output.protocol == OutputProtocol::Srt)
    {
        crate::ffmpeg::srt_executable().await.ok_or_else(|| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "An SRT-capable FFmpeg build is required.",
            )
        })?
    } else {
        crate::ffmpeg::executable()
    };
    if settings
        .outputs
        .iter()
        .any(|output| output.status.transcode.is_some())
    {
        let capabilities = if executable == crate::ffmpeg::executable() {
            runtime.capabilities.lock().await.clone()
        } else {
            crate::ffmpeg::scan(&executable).await.map_err(|_| {
                error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Could not read the SRT FFmpeg build's encoders.",
                )
            })?
        };
        for (index, output) in settings.outputs.iter_mut().enumerate() {
            output
                .configure_transcode(&capabilities)
                .map_err(|message| {
                    error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        &format!("Output {}: {message}", index + 1),
                    )
                })?;
        }
    }
    let unavailable = || {
        error(
            StatusCode::CONFLICT,
            "The relay input port is unavailable on the server.",
        )
    };
    let listener = match settings.input {
        RelayInput::Rtmp => Some(
            TcpListener::bind((Ipv4Addr::LOCALHOST, settings.port))
                .await
                .map_err(|_| unavailable())?,
        ),
        RelayInput::Srt => {
            std::net::UdpSocket::bind((relay.srt_bind, settings.port))
                .map_err(|_| unavailable())?;
            None
        }
    };
    let cancel = relay.shutdown.child_token();
    let (phase_tx, phase) = watch::channel(RelayPhase::WaitingForSource);
    // Launch before acknowledging Start so a missing executable is reported immediately.
    let first = settings.command(&executable).spawn().map_err(|_| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Could not start FFmpeg on the server.",
        )
    })?;
    let route = settings.status();
    let task_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        if let Some((listener, digest)) = listener.zip(settings.rtmp_key_digest) {
            let (sender, receiver) = mpsc::channel(1);
            let serve = rtmp::serve_relay(listener, digest, sender, task_cancel.clone());
            let work = run_workers(
                &settings,
                &executable,
                first,
                Some(receiver),
                &task_cancel,
                &phase_tx,
            );
            tokio::join!(serve, async {
                work.await;
                task_cancel.cancel();
            });
        } else {
            run_workers(&settings, &executable, first, None, &task_cancel, &phase_tx).await;
        }
    });
    sessions.push(Session {
        cancel,
        task,
        phase,
        route,
    });
    runtime.start_load_monitoring();
    Ok(Json(relay.status(&sessions)))
}

async fn stop(State(runtime): State<RuntimeState>) -> Json<RelayStatus> {
    let _control = runtime.control.lock().await;
    Json(runtime.relay.stop().await)
}

async fn stop_route(
    State(runtime): State<RuntimeState>,
    RoutePath((input, port)): RoutePath<(RelayInput, u16)>,
) -> Json<RelayStatus> {
    let _control = runtime.control.lock().await;
    let relay = &runtime.relay;
    let mut sessions = relay.sessions.lock().await;
    if let Some(index) = sessions
        .iter()
        .position(|session| session.route.input == input && session.route.port == port)
    {
        let session = &mut sessions[index];
        session.cancel.cancel();
        let _ = (&mut session.task).await;
        sessions.remove(index);
    }
    Json(relay.status(&sessions))
}

fn error(status: StatusCode, message: &str) -> Error {
    (
        status,
        Json(ApiError {
            error: message.into(),
        }),
    )
}

async fn run_workers(
    settings: &Settings,
    executable: &Path,
    mut child: tokio::process::Child,
    mut streams: Option<mpsc::Receiver<rtmp::RelayStream>>,
    cancel: &CancellationToken,
    phase: &watch::Sender<RelayPhase>,
) {
    loop {
        let stream = if let Some(streams) = &mut streams {
            phase.send_replace(RelayPhase::WaitingForSource);
            // Child::wait closes its stdin, even if another branch wins.
            let pipe = child.stdin.take();
            let stream = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    return;
                }
                stream = streams.recv() => {
                    let Some(stream) = stream else {
                        let _ = child.kill().await;
                        return;
                    };
                    Some(stream)
                }
                _ = child.wait() => None,
            };
            child.stdin = pipe;
            stream
        } else {
            None
        };
        if streams.is_none() || stream.is_some() {
            forward(child, stream, cancel, phase).await;
        }
        phase.send_replace(RelayPhase::Retrying);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(2)) => {},
            }
            if let Ok(next) = settings.command(executable).spawn() {
                child = next;
                break;
            }
        }
    }
}

async fn forward(
    mut child: tokio::process::Child,
    stream: Option<rtmp::RelayStream>,
    cancel: &CancellationToken,
    phase: &watch::Sender<RelayPhase>,
) {
    let mut progress = BufReader::new(child.stdout.take().expect("piped FFmpeg progress")).lines();
    let pipe = child.stdin.take();
    let progress = async {
        let stall = Duration::from_secs(20);
        let deadline = tokio::time::sleep(stall);
        tokio::pin!(deadline);
        let mut last_time = 0;
        loop {
            let line = tokio::select! {
                // A network muxer can keep FFmpeg alive after an input ends.
                _ = &mut deadline, if last_time > 0 => return true,
                line = progress.next_line() => line,
            };
            let Ok(Some(line)) = line else { break };
            if let Some(time) = line
                .strip_prefix("out_time_us=")
                .and_then(|value| value.parse::<i64>().ok())
                .filter(|time| *time > last_time)
            {
                last_time = time;
                deadline.as_mut().reset(tokio::time::Instant::now() + stall);
                phase.send_replace(RelayPhase::Forwarding);
            }
        }
        child.wait().await.is_err()
    };
    let finished = async {
        tokio::pin!(progress);
        if let Some(((mut stream, _permit), mut pipe)) = stream.zip(pipe) {
            tokio::select! {
                result = &mut progress => result,
                _ = tokio::io::copy(&mut stream, &mut pipe) => {
                    drop(pipe);
                    progress.await
                }
            }
        } else {
            progress.await
        }
    };
    let should_kill = tokio::select! {
        _ = cancel.cancelled() => true,
        result = finished => result,
    };
    if should_kill {
        let _ = child.kill().await;
    }
}

struct Settings {
    source: String,
    rtmp_key_digest: Option<[u8; 32]>,
    input: RelayInput,
    port: u16,
    outputs: Vec<OutputSettings>,
}

struct OutputSettings {
    destination: String,
    protocol: OutputProtocol,
    encoding_args: Vec<String>,
    status: RelayOutput,
}

impl Settings {
    fn new(request: StartRelay, srt_bind: IpAddr) -> Result<Self, &'static str> {
        if request.port == 0 {
            return Err("Enter a source port from 1 to 65535.");
        }
        let (source, rtmp_key_digest) = match request.input {
            RelayInput::Rtmp => {
                if !valid_rtmp_stream_key(&request.stream_key) {
                    return Err(
                        "Use 10–128 letters, digits or these symbols in the RTMP stream key: - _ . ~",
                    );
                }
                (
                    "pipe:0".into(),
                    Some(openssl::sha::sha256(request.stream_key.as_bytes())),
                )
            }
            RelayInput::Srt => {
                let passphrase = request.passphrase;
                if !(10..=79).contains(&passphrase.len())
                    || !passphrase
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b))
                {
                    return Err(
                        "Use 10–79 letters, digits or these symbols in the SRT passphrase: - _ . ~",
                    );
                }
                let address = SocketAddr::new(srt_bind, request.port);
                let mut url = url::Url::parse(&format!("srt://{address}")).expect("socket address");
                url.query_pairs_mut()
                    .append_pair("mode", "listener")
                    .append_pair("transtype", "live")
                    .append_pair("timeout", "8000000")
                    .append_pair("enforced_encryption", "1")
                    .append_pair("pbkeylen", "16")
                    .append_pair("passphrase", &passphrase);
                (url.into(), None)
            }
        };
        if !(1..=MAX_RELAY_OUTPUTS).contains(&request.outputs.len()) {
            return Err("Each route needs between one and eight destinations.");
        }
        let outputs = request
            .outputs
            .into_iter()
            .map(OutputSettings::new)
            .collect::<Result<Vec<_>, _>>()?;
        let mut urls = std::collections::HashSet::new();
        if outputs
            .iter()
            .any(|output| !urls.insert(&output.destination))
        {
            return Err("Each destination URL can only appear once per route.");
        }
        Ok(Self {
            source,
            rtmp_key_digest,
            input: request.input,
            port: request.port,
            outputs,
        })
    }

    fn status(&self) -> RelayRoute {
        RelayRoute {
            input: self.input,
            port: self.port,
            phase: RelayPhase::WaitingForSource,
            outputs: self
                .outputs
                .iter()
                .map(|output| output.status.clone())
                .collect(),
        }
    }
}

impl OutputSettings {
    fn new(output: RelayOutput) -> Result<Self, &'static str> {
        let destination = output.destination.trim();
        if destination.len() > 4096
            || destination
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("Enter a valid RTMP, RTMPS or SRT destination URL.");
        }
        let mut url = url::Url::parse(destination)
            .map_err(|_| "Enter a valid RTMP, RTMPS or SRT destination URL.")?;
        if url.host_str().is_none()
            || url.port() == Some(0)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err("Enter a destination with a host and no user credentials or fragment.");
        }
        let protocol = match url.scheme() {
            "rtmp" | "rtmps" if !url.path().trim_matches('/').is_empty() => OutputProtocol::Rtmp,
            "srt" if url.port().is_some() && matches!(url.path(), "" | "/") => {
                if !url
                    .query_pairs()
                    .all(|(key, _)| matches!(key.as_ref(), "streamid" | "passphrase" | "latency"))
                {
                    return Err(
                        "SRT destinations support streamid, passphrase and latency options.",
                    );
                }
                url.query_pairs_mut()
                    .append_pair("mode", "caller")
                    .append_pair("transtype", "live")
                    .append_pair("linger", "1")
                    .append_pair("timeout", "8000000");
                OutputProtocol::Srt
            }
            _ => return Err("Use an RTMP(S) stream URL or an SRT URL with a UDP port."),
        };
        let host = url.host_str().expect("validated destination host");
        let target = match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        };
        Ok(Self {
            status: RelayOutput {
                destination: target,
                transcode: output.transcode,
            },
            destination: url.into(),
            protocol,
            encoding_args: vec!["-c".into(), "copy".into()],
        })
    }

    fn configure_transcode(&mut self, capabilities: &MediaCapabilities) -> Result<(), String> {
        let Some(profile) = self.status.transcode.as_mut() else {
            return Ok(());
        };
        profile.validate()?;
        if !capabilities
            .output_codecs(self.protocol)
            .contains(&profile.codec)
        {
            return Err(format!(
                "No {} output encoder for {}.",
                self.protocol.label(),
                profile.codec
            ));
        }
        if !capabilities
            .encoders
            .iter()
            .any(|encoder| encoder.media_type == MediaType::Audio && encoder.name == "aac")
        {
            return Err("This FFmpeg build does not provide the AAC audio encoder.".into());
        }
        let encoder =
            capabilities.resolve_video_encoder(&profile.codec, profile.encoder.as_deref())?;
        let mut args = crate::output::video_encoding_args(
            &profile.resolution,
            &encoder.name,
            profile.fps,
            profile.bitrate_mode,
            profile.bitrate_kbps,
            profile.keyframe_interval_secs,
        )?;
        args.extend([
            "-r:v".into(),
            profile.fps.to_string(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", profile.audio_bitrate_kbps),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
        ]);
        profile.encoder = Some(encoder.name.clone());
        self.encoding_args = args;
        Ok(())
    }

    fn append(&self, command: &mut Command, fanout: bool) {
        command
            .args(["-map", "0:v:0", "-map", "0:a?"])
            .args(&self.encoding_args);
        if fanout {
            if self.protocol == OutputProtocol::Rtmp && self.status.transcode.is_some() {
                command.args(["-flags", "+global_header"]);
            }
            let options = if self.protocol == OutputProtocol::Rtmp {
                "rw_timeout=8000000:flush_packets=1:flvflags=no_duration_filesize"
            } else {
                "rw_timeout=8000000:flush_packets=1"
            };
            // Each network destination has a separate bounded queue and reconnect loop.
            command.args([
                "-f",
                "fifo",
                "-fifo_format",
                self.protocol.muxer(),
                "-format_opts",
                options,
                "-attempt_recovery",
                "1",
                "-recover_any_error",
                "1",
                "-recovery_wait_time",
                "2",
                "-drop_pkts_on_overflow",
                "1",
                "-restart_with_keyframe",
                "1",
            ]);
        } else {
            command.args(["-flush_packets", "1", "-rw_timeout", "8000000"]);
            crate::output::configure_muxer(command, self.protocol);
        }
        command.arg(&self.destination);
    }
}

impl Settings {
    fn command(&self, executable: &Path) -> Command {
        let mut command = Command::new(executable);
        command.args([
            "-hide_banner",
            "-nostdin",
            "-nostats",
            "-loglevel",
            "error",
            "-max_alloc",
            "67108864",
            "-progress",
            "pipe:1",
            "-rw_timeout",
            "8000000",
        ]);
        if self.input == RelayInput::Rtmp {
            command.args(["-f", "flv"]);
        } else {
            command.args(["-f", "mpegts"]);
        }
        command.args([
            "-fflags",
            "+discardcorrupt",
            "-probesize",
            "262144",
            "-analyzeduration",
            "1000000",
            "-i",
            &self.source,
        ]);
        for output in &self.outputs {
            output.append(&mut command, self.outputs.len() > 1);
        }
        command
            .stdin(if self.input == RelayInput::Rtmp {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            // FFmpeg diagnostics can contain stream keys and passphrases.
            .env_remove("FFREPORT")
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }
}

#[cfg(test)]
mod tests;
