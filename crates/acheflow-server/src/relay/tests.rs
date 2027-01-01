use super::*;
use std::net::{TcpListener, UdpSocket};

const RTMP_KEY: &str = "example-rtmp-key";

fn request(input: RelayInput, port: u16, destination: &str) -> StartRelay {
    StartRelay {
        input,
        port,
        stream_key: RTMP_KEY.into(),
        passphrase: "example-secret".into(),
        input_bitrate_kbps: None,
        outputs: vec![RelayOutput {
            destination: destination.into(),
            transcode: None,
        }],
    }
}

#[test]
fn command_copies_streams_and_status_contains_only_destination_origin() {
    let settings = Settings::new(
        request(
            RelayInput::Srt,
            1936,
            "rtmps://receiver.example/live/stream-key?token=private",
        ),
        Ipv4Addr::LOCALHOST.into(),
    )
    .unwrap();
    let command = settings.command(Path::new("ffmpeg"));
    let args: Vec<_> = command.as_std().get_args().collect();
    assert!(args.windows(2).any(|pair| pair == ["-c", "copy"]));
    assert!(args.windows(2).any(|pair| pair == ["-map", "0:a?"]));
    assert_eq!(
        settings.outputs[0].status.destination,
        "rtmps://receiver.example"
    );
}

#[tokio::test]
async fn invalid_destination_cannot_start_a_relay() {
    let runtime = crate::live::Runtime::new(Default::default(), "127.0.0.1:1935".into());
    for destination in [
        "file:///tmp/relay.flv",
        "rtmp://user:password@receiver.example/live/key",
        "srt://receiver.example:9000?mode=listener",
        "srt://receiver.example:9000?localport=123",
    ] {
        let response = start(
            State(runtime.clone()),
            Json(request(RelayInput::Rtmp, 1936, destination)),
        )
        .await;
        assert!(matches!(response, Err((StatusCode::BAD_REQUEST, _))));
        assert!(status(State(runtime.clone())).await.0.routes.is_empty());
    }
}

#[tokio::test]
async fn relay_rejects_invalid_transcode_before_starting_a_worker() {
    let runtime = crate::live::Runtime::new(Default::default(), "127.0.0.1:1935".into());
    let mut invalid = request(RelayInput::Rtmp, 1936, "rtmp://receiver.example/live/test");
    invalid.outputs[0].transcode = Some(acheflow_media_api::relay::RelayTranscode {
        fps: 0,
        ..Default::default()
    });
    let outcome = start(State(runtime.clone()), Json(invalid)).await;
    assert!(matches!(
        outcome,
        Err((StatusCode::UNPROCESSABLE_ENTITY, _))
    ));
    assert!(!runtime.relay.active().await);
}

fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
#[ignore = "requires FFmpeg with lavfi, libx264 and SRT, and loopback TCP/UDP"]
async fn forward_rtmp_and_encrypted_srt_and_reuse_ports_after_stop() {
    let executable = crate::ffmpeg::srt_executable()
        .await
        .expect("FFmpeg with SRT");
    let capabilities = crate::ffmpeg::discover().await;
    let fixture = Command::new(&executable)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "4",
            "-c:v",
            "libx264",
            "-g",
            "10",
            "-bf",
            "0",
            "-c:a",
            "aac",
            "-f",
            "flv",
            "pipe:1",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    for (input, srt_output, transcode) in [
        (RelayInput::Rtmp, false, false),
        (RelayInput::Srt, false, false),
        (RelayInput::Rtmp, true, false),
        (RelayInput::Rtmp, false, true),
    ] {
        let input_port = match input {
            RelayInput::Rtmp => free_tcp_port(),
            RelayInput::Srt => free_udp_port(),
        };
        let mut sink = Command::new(&executable);
        sink.args(["-v", "error", "-fflags", "+discardcorrupt"]);
        let target = if srt_output {
            let port = free_udp_port();
            let url = format!("srt://127.0.0.1:{port}?passphrase=example-secret");
            sink.args(["-i", &format!("{url}&mode=listener&timeout=8000000")]);
            url
        } else {
            let port = free_tcp_port();
            let url = format!("rtmp://127.0.0.1:{port}/live/destination-secret");
            sink.args(["-rtmp_listen", "1", "-i", &url]);
            url
        };
        let sink = sink
            .args(["-c", "copy", "-f", "flv", "pipe:1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        let runtime = crate::live::Runtime::new(
            std::sync::Arc::new(Mutex::new(capabilities.clone())),
            "127.0.0.1:1935".into(),
        );
        use acheflow_media_api::workspace::{Orientation, Resolution, Workspace};
        let mut workspace = Workspace::default();
        workspace.horizontal.base = Resolution {
            width: 320,
            height: 240,
        };
        let scene = workspace.add_scene(Orientation::Horizontal);
        workspace.set_active(Orientation::Horizontal, Some(scene));
        let workspace_id = workspace.id.clone();
        let live = acheflow_media_api::live::StartRequest {
            workspace,
            formats: vec![Orientation::Horizontal],
            preview_only: true,
            output: None,
        };
        let started_live = crate::live::start(State(runtime.clone()), Json(live))
            .await
            .unwrap();
        assert_eq!(started_live.0.formats.len(), 1);
        let frames = runtime.formats.lock().await[0].frames.clone();
        let mut start_request = request(input, input_port, &target);
        if transcode {
            start_request.outputs[0].transcode = Some(acheflow_media_api::relay::RelayTranscode {
                resolution: acheflow_media_api::workspace::Resolution {
                    width: 64,
                    height: 48,
                },
                fps: 5,
                encoder: Some("libx264".into()),
                bitrate_kbps: 300,
                audio_bitrate_kbps: 96,
                ..Default::default()
            });
        }
        let started = start(State(runtime.clone()), Json(start_request))
            .await
            .unwrap()
            .0;
        assert_eq!(started.routes[0].outputs[0].transcode.is_some(), transcode);
        assert_eq!(started.routes[0].phase, RelayPhase::WaitingForSource);
        assert!(!serde_json::to_string(&started).unwrap().contains(RTMP_KEY));
        assert!(matches!(
            start(
                State(runtime.clone()),
                Json(request(input, input_port, &target))
            )
            .await,
            Err((StatusCode::CONFLICT, _))
        ));
        tokio::time::sleep(Duration::from_millis(400)).await;
        let (muxer, source) = match input {
            RelayInput::Rtmp => (
                "flv",
                format!("rtmp://127.0.0.1:{input_port}/live/{RTMP_KEY}"),
            ),
            RelayInput::Srt => (
                "mpegts",
                format!(
                    "srt://127.0.0.1:{input_port}?mode=caller&pbkeylen=16&passphrase=example-secret&linger=1"
                ),
            ),
        };
        let publish_args = [
            "-re", "-f", "flv", "-i", "pipe:0", "-c", "copy", "-f", muxer, &source,
        ];
        if input == RelayInput::Rtmp {
            let wrong_url = format!("rtmp://127.0.0.1:{input_port}/live/incorrect-key");
            let mut wrong_args = publish_args;
            wrong_args[9] = &wrong_url;
            let rejected = tokio::time::timeout(
                Duration::from_secs(8),
                pipe_ffmpeg(&executable, &fixture.stdout, &wrong_args),
            )
            .await
            .expect("an invalid key must be rejected promptly");
            assert!(!rejected.status.success(), "wrong RTMP key was accepted");
            assert_eq!(
                status(State(runtime.clone())).await.0.routes[0].phase,
                RelayPhase::WaitingForSource
            );
        }
        let publisher = pipe_ffmpeg(&executable, &fixture.stdout, &publish_args);
        let receive = sink.wait_with_output();
        let watch_forwarding = async {
            loop {
                if status(State(runtime.clone())).await.0.routes[0].phase == RelayPhase::Forwarding
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        };
        let watch_preview = async {
            assert!(matches!(
                preview_routes(
                    State(runtime.clone()),
                    Query(WorkspaceQuery {
                        workspace: Some("other-workspace".into())
                    }),
                )
                .await,
                Err(StatusCode::CONFLICT),
            ));
            let paths = preview_routes(
                State(runtime.clone()),
                Query(WorkspaceQuery {
                    workspace: Some(workspace_id.clone()),
                }),
            )
            .await
            .unwrap()
            .0;
            assert_eq!(paths[0].input, input);
            assert_eq!(paths[0].port, input_port);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                let clip = preview_segment(
                    State(runtime.clone()),
                    RoutePath((input, input_port)),
                    Query(PreviewQuery {
                        workspace: Some(workspace_id.clone()),
                        after: None,
                        reduced: false,
                    }),
                )
                .await;
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "no preview for {input:?} (SRT output: {srt_output}, transcode: {transcode}, HTTP: {}, phase: {:?})",
                    clip.status(),
                    status(State(runtime.clone())).await.0.routes[0].phase,
                );
                if clip.status() == StatusCode::OK {
                    let preview = runtime.relay.sessions.lock().await[0].preview.clone();
                    let segment = preview.segment(None).expect("current preview segment");
                    let permit = std::sync::Arc::new(tokio::sync::Semaphore::new(1))
                        .acquire_owned()
                        .await
                        .unwrap();
                    assert_eq!(
                        segment
                            .response(runtime.clone(), preview, false, Some(1_000), permit)
                            .await
                            .status(),
                        StatusCode::TOO_MANY_REQUESTS,
                    );
                    let bytes = axum::body::to_bytes(clip.into_body(), 2 * 1024 * 1024)
                        .await
                        .unwrap();
                    let decoded = pipe_ffmpeg(
                        &executable,
                        &bytes,
                        &[
                            "-f",
                            "mp4",
                            "-i",
                            "pipe:0",
                            "-map",
                            "0:v:0",
                            "-f",
                            "framehash",
                            "pipe:1",
                        ],
                    )
                    .await;
                    assert!(
                        decoded.status.success(),
                        "{}",
                        String::from_utf8_lossy(&decoded.stderr)
                    );
                    assert!(
                        String::from_utf8_lossy(&decoded.stdout).contains("#dimensions 0: 128x72")
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        };
        let before = frames.load(std::sync::atomic::Ordering::Relaxed);
        let (published, received, _, _) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(publisher, receive, watch_forwarding, watch_preview)
        })
        .await
        .expect("relay did not forward media before timeout");
        assert!(frames.load(std::sync::atomic::Ordering::Relaxed) > before);
        runtime.stop().await;
        let received = received.unwrap();
        assert!(
            published.status.success(),
            "{input:?}: {}",
            String::from_utf8_lossy(&published.stderr)
        );
        assert!(
            received.status.success(),
            "{input:?}: {}",
            String::from_utf8_lossy(&received.stderr)
        );

        if transcode {
            let decoded = pipe_ffmpeg(
                &executable,
                &received.stdout,
                &[
                    "-f",
                    "flv",
                    "-i",
                    "pipe:0",
                    "-map",
                    "0:v",
                    "-map",
                    "0:a",
                    "-f",
                    "framehash",
                    "pipe:1",
                ],
            )
            .await;
            assert!(
                decoded.status.success(),
                "{}",
                String::from_utf8_lossy(&decoded.stderr)
            );
            let frames = String::from_utf8(decoded.stdout).unwrap();
            assert!(frames.contains("#dimensions 0: 64x48"), "{frames:.300}");
            assert!(frames.contains("#tb 0: 1/5"), "{frames:.300}");
            assert!(
                packet_hashes(&frames, "1").len() > 100,
                "transcoded audio missing"
            );
            assert!(stop(State(runtime.clone())).await.0.routes.is_empty());
            continue;
        }

        let identical_container = input == RelayInput::Rtmp && !srt_output;
        let hash_format = if identical_container {
            "streamhash"
        } else {
            "framehash"
        };
        let hash_args = [
            "-f",
            "flv",
            "-i",
            "pipe:0",
            "-map",
            "0:v",
            "-map",
            "0:a",
            "-c",
            "copy",
            "-f",
            hash_format,
            "pipe:1",
        ];
        let (expected, actual) = tokio::join!(
            pipe_ffmpeg(&executable, &fixture.stdout, &hash_args),
            pipe_ffmpeg(&executable, &received.stdout, &hash_args),
        );
        assert!(expected.status.success() && actual.status.success());
        if identical_container {
            assert_eq!(
                expected.stdout, actual.stdout,
                "compressed video/audio changed"
            );
        } else {
            // The FLV/MPEG-TS transitions can insert H.264 parameter sets.
            // A live SRT connection may drop packets around disconnect. Verify
            // the received AAC packets still match the source in sequence.
            let expected = String::from_utf8(expected.stdout).unwrap();
            let actual = String::from_utf8(actual.stdout).unwrap();
            assert!(
                packet_hashes(&actual, "0").len() >= 35,
                "{input:?}, SRT output={srt_output}: too few video packets"
            );
            let expected = packet_hashes(&expected, "1");
            let actual = packet_hashes(&actual, "1");
            assert!(
                actual.len() >= expected.len() * 9 / 10,
                "AAC packet count: {} of {}",
                actual.len(),
                expected.len()
            );
            // The final few SRT packets can be incomplete when the socket closes.
            // Compare the steady-state AAC payload independently of that boundary.
            let (_, actual) = actual.split_at(3);
            let actual = &actual[..actual.len() - 3];
            let mut source_packets = expected.into_iter();
            for (index, packet) in actual.iter().enumerate() {
                assert!(
                    source_packets.any(|source| source == *packet),
                    "{input:?}, SRT output={srt_output}: AAC packet {index} of {} does not match the source sequence",
                    actual.len()
                );
            }
        }

        assert!(stop(State(runtime.clone())).await.0.routes.is_empty());
        let restarted = start(
            State(runtime.clone()),
            Json(request(input, input_port, &target)),
        )
        .await
        .unwrap();
        assert_eq!(restarted.0.routes[0].phase, RelayPhase::WaitingForSource);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(stop(State(runtime.clone())).await.0.routes.is_empty());
        match input {
            RelayInput::Rtmp => {
                TcpListener::bind(("127.0.0.1", input_port)).unwrap();
            }
            RelayInput::Srt => {
                UdpSocket::bind(("127.0.0.1", input_port)).unwrap();
            }
        }
    }
}

fn packet_hashes<'a>(framehash: &'a str, stream: &str) -> Vec<&'a str> {
    framehash
        .lines()
        .filter_map(|line| {
            let (index, _) = line.split_once(',')?;
            (index.trim() == stream).then(|| line.rsplit(',').next().unwrap().trim())
        })
        .collect()
}

async fn pipe_ffmpeg(executable: &Path, input: &[u8], args: &[&str]) -> std::process::Output {
    use tokio::io::AsyncWriteExt;
    let mut child = Command::new(executable)
        .args(["-v", "error", "-nostdin"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let write = async move { stdin.write_all(input).await };
    let (result, _) = tokio::join!(child.wait_with_output(), write);
    result.unwrap()
}

#[tokio::test]
#[ignore = "requires FFmpeg and loopback TCP"]
async fn live_preview_and_relay_coexist_in_both_start_orders() {
    use acheflow_media_api::{
        live::{ControlRequest, StartRequest, StartSavedRequest},
        workspace::{Orientation, Resolution, Workspace},
    };

    let runtime = crate::live::Runtime::new(Default::default(), "127.0.0.1:1935".into());
    let mut workspace = Workspace::default();
    workspace.horizontal.base = Resolution {
        width: 320,
        height: 240,
    };
    let scene = workspace.add_scene(Orientation::Horizontal);
    workspace.set_active(Orientation::Horizontal, Some(scene));
    let workspace_id = workspace.id.clone();
    let project_id = workspace.project_id.clone();
    let live = StartRequest {
        workspace,
        formats: vec![Orientation::Horizontal],
        preview_only: true,
        output: None,
    };
    let destination = "rtmp://127.0.0.1:1/live/test";
    let port = free_tcp_port();
    let started = crate::live::start(State(runtime.clone()), Json(live))
        .await
        .unwrap();
    assert_eq!(started.0.formats.len(), 1);
    assert!(!started.0.relay_active);
    let relay = start(
        State(runtime.clone()),
        Json(request(RelayInput::Rtmp, port, destination)),
    )
    .await
    .unwrap();
    assert_eq!(relay.0.routes.len(), 1);
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let busy = occupied.local_addr().unwrap().port();
    let (code, Json(err)) = start(
        State(runtime.clone()),
        Json(request(RelayInput::Rtmp, busy, destination)),
    )
    .await
    .unwrap_err();
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(err.error.contains(&format!("TCP 127.0.0.1:{busy}")));
    let status = runtime.status().await;
    assert!(status.relay_active);
    assert_eq!(status.formats.len(), 1);
    let stopped = crate::live::stop(
        State(runtime.clone()),
        Json(ControlRequest {
            project_id: project_id.clone(),
            workspace_id: workspace_id.clone(),
        }),
    )
    .await
    .unwrap();
    assert!(stopped.0.formats.is_empty());
    assert!(stopped.0.relay_active);
    let saved = StartSavedRequest {
        project_id: project_id.clone(),
        workspace_id,
        expected_revision: runtime.saved_state().0,
        scenes: [Some(scene), None],
        preview_only: true,
        output: None,
    };
    let running = crate::live::start_saved(State(runtime.clone()), Json(saved))
        .await
        .unwrap();
    assert!(running.0.relay_active);
    assert_eq!(running.0.formats.len(), 1);
    assert!(stop(State(runtime.clone())).await.0.routes.is_empty());
    let restarted = runtime.status().await;
    assert!(!restarted.relay_active);
    assert_eq!(restarted.formats.len(), 1);
    runtime.close().await;
}

#[tokio::test]
#[ignore = "requires FFmpeg with lavfi, libx264 and SRT, and loopback TCP/UDP"]
async fn routes_fan_out_independently_with_copy_transcode_and_late_destination() {
    use acheflow_media_api::{relay::RelayTranscode, workspace::Resolution};

    let executable = crate::ffmpeg::srt_executable()
        .await
        .expect("FFmpeg with SRT");
    let runtime = crate::live::Runtime::new(
        std::sync::Arc::new(Mutex::new(crate::ffmpeg::discover().await)),
        "127.0.0.1:1935".into(),
    );
    let rtmp_url = || format!("rtmp://127.0.0.1:{}/live/test", free_tcp_port());
    let a_copy = rtmp_url();
    let a_transcode = rtmp_url();
    let b_rtmp = rtmp_url();
    let b_srt = format!("srt://127.0.0.1:{}", free_udp_port());
    let b_late = rtmp_url();
    let capture = |url: &str| capture_destination(&executable, url);
    let sink_a_copy = capture(&a_copy);
    let sink_a_transcode = capture(&a_transcode);
    let sink_b_rtmp = capture(&b_rtmp);
    let sink_b_srt = capture(&b_srt);

    let input_a = free_tcp_port();
    let mut route_a = request(RelayInput::Rtmp, input_a, &a_copy);
    route_a.outputs.push(RelayOutput {
        destination: a_transcode,
        transcode: Some(RelayTranscode {
            resolution: Resolution {
                width: 64,
                height: 48,
            },
            fps: 5,
            encoder: Some("libx264".into()),
            bitrate_kbps: 300,
            ..Default::default()
        }),
    });
    let started = start(State(runtime.clone()), Json(route_a)).await.unwrap();
    assert_eq!(started.0.routes[0].outputs.len(), 2);

    let input_b = free_tcp_port();
    let mut route_b = request(RelayInput::Rtmp, input_b, &b_rtmp);
    let key_b = "example-second-rtmp-key";
    route_b.stream_key = key_b.into();
    route_b
        .outputs
        .extend([b_srt, b_late.clone()].map(|destination| RelayOutput {
            destination,
            transcode: None,
        }));
    let started = start(State(runtime.clone()), Json(route_b)).await.unwrap();
    assert_eq!(started.0.routes.len(), 2);
    assert_eq!(started.0.routes[1].outputs.len(), 3);
    tokio::time::sleep(Duration::from_millis(400)).await;

    let publisher = |port: u16, key: &str, size: &str| {
        Command::new(&executable)
            .args([
                "-v",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size={size}:rate=10"),
                "-t",
                "12",
                "-c:v",
                "libx264",
                "-g",
                "10",
                "-bf",
                "0",
                "-f",
                "flv",
                &format!("rtmp://127.0.0.1:{port}/live/{key}"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    let mut publisher_a = publisher(input_a, RTMP_KEY, "128x72");
    let mut publisher_b = publisher(input_b, key_b, "96x64");
    let (a, a_encoded, b, b_ts) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            sink_a_copy.wait_with_output(),
            sink_a_transcode.wait_with_output(),
            sink_b_rtmp.wait_with_output(),
            sink_b_srt.wait_with_output(),
        )
    })
    .await
    .expect("healthy outputs should receive media while another output is down");
    check_capture(a.unwrap(), "128x72");
    check_capture(a_encoded.unwrap(), "64x48");
    check_capture(b.unwrap(), "96x64");
    check_capture(b_ts.unwrap(), "96x64");

    // The test has not read media status or telemetry up to this point.
    let samples = runtime.status().await.server_load;
    assert!(
        !samples.is_empty(),
        "starting a relay should start load sampling"
    );
    assert!(samples.iter().all(|sample| {
        (0.0..=100.0).contains(&sample.cpu_percent) && sample.ram_total_bytes > 0
    }));

    let remaining = stop_route(
        State(runtime.clone()),
        RoutePath((RelayInput::Rtmp, input_a)),
    )
    .await;
    assert_eq!(remaining.0.routes.len(), 1);
    assert_eq!(remaining.0.routes[0].port, input_b);
    let late = tokio::time::timeout(Duration::from_secs(8), capture(&b_late).wait_with_output())
        .await
        .expect("late destination should connect without restarting the route")
        .unwrap();
    check_capture(late, "96x64");

    assert!(stop(State(runtime.clone())).await.0.routes.is_empty());
    assert!(!runtime.status().await.relay_active);
    let _ = publisher_a.kill().await;
    let _ = publisher_b.kill().await;
}

fn check_capture(output: std::process::Output, dimensions: &str) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let hashes = String::from_utf8(output.stdout).unwrap();
    assert!(
        hashes.contains(&format!("#dimensions 0: {dimensions}")),
        "{hashes:.400}"
    );
    assert!(
        packet_hashes(&hashes, "0").len() >= 4,
        "destination received too few packets"
    );
}

fn capture_destination(executable: &Path, url: &str) -> tokio::process::Child {
    let mut cmd = Command::new(executable);
    cmd.args([
        "-v",
        "error",
        "-probesize",
        "65536",
        "-analyzeduration",
        "500000",
    ]);
    if url.starts_with("srt://") {
        cmd.args(["-i", &format!("{url}?mode=listener")]);
    } else {
        cmd.args(["-rtmp_listen", "1", "-i", url]);
    }
    cmd.args([
        "-t",
        "1.2",
        "-map",
        "0:v:0",
        "-c",
        "copy",
        "-f",
        "framehash",
        "pipe:1",
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires FFmpeg, GPU and loopback TCP"]
async fn live_publishes_to_local_copy_relay_without_a_second_encoder() {
    verify_moderator_disconnect(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires FFmpeg, GPU and loopback TCP"]
async fn live_publishes_directly_after_moderator_disconnect() {
    verify_moderator_disconnect(false).await;
}

async fn verify_moderator_disconnect(with_relay: bool) {
    use acheflow_media_api::{
        live::{ManageOutputsRequest, OutputAction, OutputTarget, StartRequest},
        workspace::{Orientation, Output, Resolution, Workspace},
    };
    let caps = crate::ffmpeg::discover().await;
    let runtime = crate::live::Runtime::new(
        std::sync::Arc::new(Mutex::new(caps)),
        "127.0.0.1:1935".into(),
    );
    // A failed assertion must also release the blocking compositor worker.
    let _shutdown = runtime.shutdown.clone().drop_guard();
    let sink_url = format!("rtmp://127.0.0.1:{}/live/test", free_tcp_port());
    let sink = capture_destination(&crate::ffmpeg::executable(), &sink_url);
    let port = free_tcp_port();
    let (url, key) = sink_url.rsplit_once('/').unwrap();
    let mut workspace = Workspace::default();
    let orientation = Orientation::Horizontal;
    workspace.horizontal.base = Resolution {
        width: 320,
        height: 240,
    };
    let scene = workspace.add_scene(orientation);
    workspace.set_active(orientation, Some(scene));
    workspace.horizontal.outputs.push(Output {
        protocol: Default::default(),
        name: "Relay".into(),
        url: if with_relay {
            format!("rtmp://127.0.0.1:{port}/live")
        } else {
            url.into()
        },
        key: if with_relay { RTMP_KEY } else { key }.into(),
        resolution: workspace.horizontal.base.clone(),
        quality: "Standard".into(),
        codec: "h264".into(),
        encoder: Some("libx264".into()),
        bitrate_kbps: 800,
        bitrate_mode: Default::default(),
        audio_bitrate_kbps: 128,
        keyframe_interval_secs: 1,
        enabled: true,
        audio: Default::default(),
    });
    let target = workspace.target();
    runtime.install(workspace, false).await.unwrap();
    let workspace = runtime.saved_state().1.unwrap();
    if with_relay {
        let relay = start(
            State(runtime.clone()),
            Json(request(RelayInput::Rtmp, port, &sink_url)),
        )
        .await
        .unwrap();
        assert!(relay.0.routes[0].outputs[0].transcode.is_none());
    }
    let live = crate::live::start(
        State(runtime.clone()),
        Json(StartRequest {
            workspace,
            formats: vec![orientation],
            preview_only: false,
            output: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(live.0.relay_active, with_relay);
    crate::access::http_tests_moderation::disconnect(runtime.clone(), &target.workspace_id).await;
    let capture = tokio::time::timeout(Duration::from_secs(20), sink.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    check_capture(capture, "320x240");
    let status = crate::live::manage_outputs(
        State(runtime.clone()),
        Json(ManageOutputsRequest {
            workspace_id: target.workspace_id,
            project_id: target.project_id,
            action: OutputAction::Stop,
            output: Some(OutputTarget {
                orientation,
                index: 0,
            }),
        }),
    )
    .await
    .unwrap();
    assert_eq!(status.0.relay_active, with_relay);
    let before = status.0.formats[0].frames;
    assert!(stop(State(runtime.clone())).await.0.routes.is_empty());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(runtime.status().await.formats[0].frames > before);
    runtime.close().await;
}
