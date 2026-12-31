use crate::{
    ingest::{Publisher, flv_tag},
    live::RuntimeState,
};
use rml_rtmp::{
    handshake::{Handshake, HandshakeProcessResult, PeerType},
    sessions::{ServerSession, ServerSessionConfig, ServerSessionEvent, ServerSessionResult},
};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream},
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
type Error = Box<dyn std::error::Error + Send + Sync>;
const CONNECTION_LIMIT: usize = 16;
const FLV_HEADER: &[u8] = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00";

#[cfg(test)]
pub async fn serve(
    listener: TcpListener,
    runtime: RuntimeState,
    tls: Option<axum_server::tls_openssl::OpenSSLConfig>,
) -> Result<(), Error> {
    let stop = runtime.shutdown.child_token();
    serve_until(listener, runtime, tls, stop).await
}

pub(crate) async fn serve_until(
    listener: TcpListener,
    runtime: RuntimeState,
    tls: Option<axum_server::tls_openssl::OpenSSLConfig>,
    stop: CancellationToken,
) -> Result<(), Error> {
    let mut connections = JoinSet::new();
    let capacity = Arc::new(Semaphore::new(CONNECTION_LIMIT));
    loop {
        let (socket, _) = tokio::select! {
            _=stop.cancelled()=>{connections.shutdown().await;return Ok(())},
            _=connections.join_next(),if !connections.is_empty()=>continue,
            result=listener.accept()=>result?
        };
        let Ok(permit) = capacity.clone().try_acquire_owned() else {
            drop(socket);
            continue;
        };
        let runtime = runtime.clone();
        let stop = stop.child_token();
        let tls = tls.clone();
        connections.spawn(async move {
            let _permit = permit;
            let _ = socket.set_nodelay(true);
            if let Some(tls) = tls {
                let Ok(ssl) = openssl::ssl::Ssl::new(tls.get_inner().context()) else {
                    return;
                };
                let Ok(mut stream) = tokio_openssl::SslStream::new(ssl, socket) else {
                    return;
                };
                let accepted = tokio::select! {
                    _ = stop.cancelled() => return,
                    result = tokio::time::timeout(Duration::from_secs(5), std::pin::Pin::new(&mut stream).accept()) => result,
                };
                if let Ok(Ok(())) = accepted {
                    let _ = connection(stream, Source::Studio(&runtime), stop.child_token()).await;
                }
            } else {
                let _ = connection(socket, Source::Studio(&runtime), stop.child_token()).await;
            }
        });
    }
}

pub(crate) type RelayStream = (DuplexStream, OwnedSemaphorePermit);

struct RelaySource {
    key_digest: [u8; 32],
    sender: mpsc::Sender<RelayStream>,
    publisher: Arc<Semaphore>,
}

pub(crate) async fn serve_relay(
    listener: TcpListener,
    key_digest: [u8; 32],
    sender: mpsc::Sender<RelayStream>,
    cancel: CancellationToken,
) {
    let source = Arc::new(RelaySource {
        key_digest,
        sender,
        publisher: Arc::new(Semaphore::new(1)),
    });
    // Dropping the listener task also drops its open RTMP connections.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = connections.join_next(), if !connections.is_empty() => {},
            result = listener.accept() => {
                let Ok((socket, _)) = result else { return };
                if connections.len() < CONNECTION_LIMIT {
                    let source = source.clone();
                    let cancel = cancel.child_token();
                    connections.spawn(async move {
                        let _ = socket.set_nodelay(true);
                        let _ = connection(socket, Source::Relay(&source), cancel).await;
                    });
                }
            }
        }
    }
}

enum Source<'a> {
    Studio(&'a RuntimeState),
    Relay(&'a RelaySource),
}

enum Input {
    Studio(Publisher),
    Relay(DuplexStream),
}

impl Source<'_> {
    fn authorize(&self, app: &str, key: &str, cancel: &CancellationToken) -> Option<Input> {
        match self {
            Self::Studio(runtime) => runtime.authorize(app, key, cancel).ok().map(Input::Studio),
            Self::Relay(source) => {
                if app != "live"
                    || key.len() > 128
                    || !openssl::memcmp::eq(
                        &source.key_digest,
                        &openssl::sha::sha256(key.as_bytes()),
                    )
                {
                    return None;
                }
                let permit = source.publisher.clone().try_acquire_owned().ok()?;
                let (out, input) = tokio::io::duplex(64 * 1024);
                source.sender.try_send((input, permit)).ok()?;
                Some(Input::Relay(out))
            }
        }
    }
}

impl Input {
    async fn packet(&mut self, kind: u8, timestamp: u32, data: &[u8]) -> Result<(), Error> {
        match self {
            Self::Studio(publisher) => publisher.packet(kind, timestamp, data).await?,
            Self::Relay(out) => {
                if data.len() > 0xff_ffff {
                    return Err("RTMP packet exceeds the FLV size limit".into());
                }
                tokio::time::timeout(
                    Duration::from_secs(8),
                    out.write_all(&flv_tag(kind, timestamp, data)),
                )
                .await??;
            }
        }
        Ok(())
    }
}

async fn connection(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    source: Source<'_>,
    cancel: CancellationToken,
) -> Result<(), Error> {
    let mut handshake = Handshake::new(PeerType::Server);
    let mut bytes = vec![0; 65536];
    let remaining = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let count = socket.read(&mut bytes).await?;
            if count == 0 {
                return Err::<Vec<u8>, Error>("RTMP handshake disconnected".into());
            }
            match handshake.process_bytes(&bytes[..count])? {
                HandshakeProcessResult::InProgress { response_bytes } => {
                    socket.write_all(&response_bytes).await?
                }
                HandshakeProcessResult::Completed {
                    response_bytes,
                    remaining_bytes,
                } => {
                    socket.write_all(&response_bytes).await?;
                    return Ok(remaining_bytes);
                }
            }
        }
    })
    .await??;
    let (mut session, initial) = ServerSession::new(ServerSessionConfig::new())?;
    let mut pending: VecDeque<_> = initial.into();
    pending.extend(session.handle_input(&remaining)?);
    let mut publisher = None;
    let publish_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        while let Some(result) = pending.pop_front() {
            match result {
                ServerSessionResult::OutboundResponse(packet) => {
                    socket.write_all(&packet.bytes).await?
                }
                ServerSessionResult::RaisedEvent(event) => match event {
                    ServerSessionEvent::ConnectionRequested {
                        request_id,
                        app_name,
                    } => {
                        if app_name.is_empty() || app_name.len() > 256 {
                            return Err("Invalid RTMP application".into());
                        }
                        pending.extend(session.accept_request(request_id)?);
                    }
                    ServerSessionEvent::PublishStreamRequested {
                        request_id,
                        app_name,
                        stream_key,
                        ..
                    } => {
                        if publisher.is_some() {
                            return Err("One publisher per RTMP connection".into());
                        }
                        match source.authorize(&app_name, &stream_key, &cancel) {
                            Some(mut input) => {
                                if let Input::Relay(out) = &mut input {
                                    out.write_all(FLV_HEADER).await?;
                                }
                                publisher = Some(input);
                                pending.extend(session.accept_request(request_id)?);
                            }
                            None => {
                                let rejected = session.reject_request(
                                    request_id,
                                    "NetStream.Publish.BadName",
                                    "Invalid token or source already connected",
                                )?;
                                for result in rejected {
                                    if let ServerSessionResult::OutboundResponse(packet) = result {
                                        socket.write_all(&packet.bytes).await?;
                                    }
                                }
                                return Ok(());
                            }
                        }
                    }
                    ServerSessionEvent::PlayStreamRequested { request_id, .. } => {
                        pending.extend(session.reject_request(
                            request_id,
                            "NetStream.Play.StreamNotFound",
                            "This endpoint accepts publishers only",
                        )?)
                    }
                    ServerSessionEvent::PublishStreamFinished { .. } => {
                        publisher.take();
                        if matches!(source, Source::Relay(_)) {
                            return Ok(());
                        }
                    }
                    ServerSessionEvent::VideoDataReceived {
                        data, timestamp, ..
                    } => {
                        if let Some(publisher) = &mut publisher {
                            publisher.packet(9, timestamp.value, &data).await?;
                        }
                    }
                    ServerSessionEvent::AudioDataReceived {
                        data, timestamp, ..
                    } => {
                        if let Some(publisher) = &mut publisher {
                            publisher.packet(8, timestamp.value, &data).await?;
                        }
                    }
                    ServerSessionEvent::StreamMetadataChanged { metadata, .. } => {
                        if let Some(Input::Studio(publisher)) = &publisher {
                            *publisher.input.metadata.lock().unwrap() = (
                                metadata.video_width.filter(|w| *w > 0 && *w <= 32768),
                                metadata.video_height.filter(|h| *h > 0 && *h <= 32768),
                                metadata
                                    .video_frame_rate
                                    .filter(|fps| fps.is_finite() && (1.0..=240.0).contains(fps)),
                            );
                        }
                    }
                    ServerSessionEvent::ClientChunkSizeChanged { new_chunk_size }
                        if new_chunk_size > 1024 * 1024 =>
                    {
                        return Err("RTMP chunk too large".into());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let published_cancel = match &publisher {
            Some(Input::Studio(publisher)) => publisher.cancel.clone(),
            _ => CancellationToken::new(),
        };
        let read = tokio::select! {
            _=cancel.cancelled()=>break,
            _=published_cancel.cancelled()=>break,
            _=tokio::time::sleep_until(publish_deadline), if matches!(source, Source::Relay(_)) && publisher.is_none()=>break,
            result=tokio::time::timeout(Duration::from_secs(if publisher.is_some(){30}else{10}),socket.read(&mut bytes))=>result??,
        };
        if read == 0 {
            break;
        }
        pending.extend(session.handle_input(&bytes[..read])?);
    }
    Ok(())
}
