use clap::Parser;
use std::{error::Error, time::Duration};

use axum::{Router, routing::get};
use tower_http::services::ServeDir;
mod access;
mod application_audio;
mod assets;
mod audio_input;
mod audio_meter;
mod audio_mixer;
mod audio_monitor;
mod audio_packet;
#[cfg(test)]
mod audio_pipeline_tests;
mod av_sync;
#[cfg(test)]
mod av_timing_tests;
mod browser_access;
mod camera_input;
mod client_bridge;
mod compositor;
mod control;
mod desktop;
mod diagnostics;
mod encoded_preview;
mod extension_forwarding;
#[cfg(test)]
mod extension_forwarding_tests;
mod extension_host;
mod extension_registry;
mod ffmpeg;
mod ingest;
mod integration_host;
#[cfg(test)]
mod integration_tests;
mod live;
mod mcp;
mod media_capacity;
mod media_monitor;
mod microphone_input;
mod native_activation;
mod output;
mod packet_crypto;
#[cfg(test)]
mod pipeline_tests;
mod providers;
pub mod quorum;
mod relay;
mod rtmp;
mod server_workspace;
pub mod services;
mod settings;
pub use settings::Args;
mod srt_input;
mod tls;
mod traffic;
#[cfg(test)]
mod visual_source_tests;
mod workspace_extensions;
mod workspace_store;

pub use tokio_util::sync::CancellationToken as Shutdown;

/// Shared server entrypoint for the unified executable and development binary.
/// The optional initial link was already bounded, normalized and recipient-checked.
pub fn run_from(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    request: Option<acheflow_launcher::Request>,
) -> Result<(), Box<dyn Error>> {
    let args = settings::Args::parse_from(args);
    #[cfg(target_os = "macos")]
    {
        if args.infrastructure_only {
            return run_parsed(args, request, Shutdown::new(), Vec::new());
        }
        std::thread::scope(|scope| {
            let backend = scope.spawn(move || {
                run_parsed(args, request, Shutdown::new(), Vec::new())
                    .map_err(|error| error.to_string())
            });
            // AVFoundation delivers hardware changes through the main run loop, even
            // when discovery and capture are called from background threads.
            acheflow_camera::run_main_loop_until(|| backend.is_finished());
            backend.join().map_err(|_| "Server runtime failed")??;
            Ok(())
        })
    }
    #[cfg(not(target_os = "macos"))]
    run_parsed(args, request, Shutdown::new(), Vec::new())
}

/// Runs the headless backend while an embedding application owns the OS event loop.
pub fn run_with_shutdown(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    request: Option<acheflow_launcher::Request>,
    shutdown: Shutdown,
) -> Result<(), Box<dyn Error>> {
    let args = settings::Args::parse_from(args);
    run_parsed(args, request, shutdown, Vec::new())
}

/// Trusted embedding hosts supply the installed package identity separately
/// from the permission ID. Registration never grants a permission.
pub type PermissionDefinition = (
    String,
    acheflow_media_api::access::Permission,
    acheflow_media_api::access::Scope,
);
pub fn run_with_permissions(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    request: Option<acheflow_launcher::Request>,
    shutdown: Shutdown,
    definitions: Vec<PermissionDefinition>,
) -> Result<(), Box<dyn Error>> {
    run_parsed(
        settings::Args::parse_from(args),
        request,
        shutdown,
        definitions,
    )
}

fn run_parsed(
    args: settings::Args,
    request: Option<acheflow_launcher::Request>,
    shutdown: Shutdown,
    definitions: Vec<PermissionDefinition>,
) -> Result<(), Box<dyn Error>> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(serve(args, request, shutdown, definitions))
}

async fn serve(
    args: settings::Args,
    request: Option<acheflow_launcher::Request>,
    shutdown: Shutdown,
    definitions: Vec<PermissionDefinition>,
) -> Result<(), Box<dyn Error>> {
    serve_registered(
        args,
        request,
        shutdown,
        definitions,
        services::Registry::default(),
    )
    .await
}

/// Trusted embedders bind installed implementations before opening the API.
pub async fn serve_registered(
    args: settings::Args,
    request: Option<acheflow_launcher::Request>,
    shutdown: Shutdown,
    definitions: Vec<PermissionDefinition>,
    registry: services::Registry,
) -> Result<(), Box<dyn Error>> {
    let services_path = args.config.with_extension("services.json");
    let infrastructure_only = args.infrastructure_only;
    if infrastructure_only && request.is_some() {
        return Err("Native activation is unavailable in infrastructure mode.".into());
    }
    let desktop = desktop::Desktop::new(args.desktop_managed)?;
    let receiver = match native_activation::prepare(&args, request).await? {
        native_activation::Launch::Serve(receiver) => receiver,
        #[cfg(unix)]
        native_activation::Launch::HandedOff => return Ok(()),
    };
    let cors = browser_access::from_env()?;
    let access_path = args.config.with_extension("access.json");
    let workspace_path = args.config.with_extension("workspace.json");
    let settings = settings::SettingsState::from_args(args)?;
    let config = &settings.active;
    let http_tls = tls::load(&config.http_tls)?;
    let listener =
        tokio::net::TcpListener::bind((config.http_host.as_str(), config.http_port)).await?;
    crate::desktop::log(format_args!(
        "Acheflow listening on {}://{}",
        if http_tls.is_some() { "https" } else { "http" },
        listener.local_addr()?
    ));
    let http_address = listener.local_addr()?;
    let discovery = |rtmp_address, runtime: live::RuntimeState| {
        Router::new()
            .route("/healthz", get(|| async { "ok\n" }))
            .route(
                "/api/server/info",
                get({
                    let info = acheflow_media_api::server::ServerInfo {
                        services: None,
                        protocol_version: acheflow_media_api::server::SERVER_PROTOCOL_VERSION,
                        version: env!("CARGO_PKG_VERSION").into(),
                        process_id: std::process::id(),
                        managed_instance: desktop.instance,
                        desktop_attached: false,
                        http_address,
                        rtmp_address,
                    };
                    let attached = desktop.attached;
                    move || {
                        let mut info = info.clone();
                        let rows = runtime.services.report();
                        if !rows
                            .iter()
                            .any(|s| s.id == acheflow_media_api::server::LIVE && s.ready())
                        {
                            info.rtmp_address.set_port(0);
                        }
                        info.services = Some(rows);
                        info.desktop_attached = attached.load(std::sync::atomic::Ordering::Acquire);
                        async move {
                            (
                                [(axum::http::header::CACHE_CONTROL, "no-store")],
                                axum::Json(info),
                            )
                        }
                    }
                }),
            )
    };
    let web_root = assets::web_root();
    if infrastructure_only {
        crate::desktop::log(format_args!(
            "Network infrastructure only, studio execution disabled"
        ));
        let host = control::ControlHost::infrastructure();
        let runtime_shutdown = host.runtime.shutdown.clone();
        let access = access::Access::open(access_path, host.clone())?;
        access.register_permissions(definitions)?;
        let app = discovery(
            std::net::SocketAddr::new(http_address.ip(), 0),
            host.runtime.clone(),
        )
        .merge(server_workspace::routes(host))
        .merge(
            access
                .routes()
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .layer(cors)
        .fallback_service(ServeDir::new(web_root).append_index_html_on_directories(true))
        .layer(axum::middleware::from_fn(diagnostics::requests));
        return serve_http(
            listener,
            http_tls,
            app,
            access,
            runtime_shutdown,
            shutdown,
            desktop.shutdown,
        )
        .await;
    }
    let rtmp_address = tokio::net::lookup_host((config.rtmp_host.as_str(), config.rtmp_port))
        .await?
        .next()
        .ok_or("Unknown RTMP host")?;
    let media_state: ffmpeg::CapabilityState = Default::default();
    let runtime = live::Runtime::new(media_state.clone(), rtmp_address.to_string());
    let _ = runtime
        .relay
        .egress_limit
        .set(settings.egress_limit.clone());
    let control_host = control::ControlHost::new(runtime.clone());
    let manager = std::sync::Arc::new(services::Manager {
        host: control_host.clone(),
        path: services_path,
        tls: config.rtmp_tls.clone(),
    });
    manager.start(registry).await?;
    let access = access::Access::open(access_path, control_host.clone())?;
    access.register_permissions(definitions)?;
    control_host.providers.set_server(&access.server_id())?;
    runtime.attach_store(workspace_store::Store::open(
        workspace_path,
        &access.server_id(),
    )?)?;
    // Restoring the saved studio resumes its collectors, never media output.
    control_host.providers.reconcile(&control_host).await;
    let native_task = receiver.map(|receiver| tokio::spawn(receiver.run(control_host.clone())));
    let mcp_host = control_host.clone();
    let mcp_task = tokio::spawn(async move {
        if let Err(error) = mcp::serve(mcp_host).await {
            crate::desktop::log(format_args!("MCP: {error}"));
        }
    });
    let workspace_routes = workspace_extensions::routes(control_host.clone());
    let control_routes = Router::new()
        .route("/api/control/state", get(control::snapshot))
        .route(
            "/api/control/executor",
            axum::routing::post(client_bridge::studio),
        )
        .route(
            "/api/control/commands",
            axum::routing::post(control::command),
        )
        .layer(axum::extract::DefaultBodyLimit::max(1024 * 1024))
        .with_state(control_host.clone());
    let settings_routes = Router::new()
        .route(
            "/api/server/settings",
            get(settings::get).put(settings::save),
        )
        .route(
            "/api/server/settings/egress",
            get(settings::get_egress).put(settings::save_egress),
        )
        .with_state(settings)
        .merge(
            Router::new()
                .route(
                    "/api/server/settings/services",
                    axum::routing::put(services::save),
                )
                .with_state(manager),
        );
    let live_routes = audio_monitor::routes()
        .route("/api/live/status", get(live::status))
        .route("/api/live/telemetry", get(live::telemetry))
        .route("/api/live/mixer", axum::routing::post(live::edit_mixer))
        .route("/api/live/sources", axum::routing::post(live::save_source))
        .route(
            "/api/live/output/profile",
            axum::routing::post(live::save_output_profile),
        )
        .route(
            "/api/live/format/settings",
            axum::routing::post(live::save_format_settings),
        )
        .route("/api/live/scenes", axum::routing::post(live::save_scene))
        .route("/api/live/take", axum::routing::post(live::take_scene))
        .route(
            "/api/live/format/stop",
            axum::routing::post(live::stop_format),
        )
        .route("/api/live/stop", axum::routing::post(live::stop))
        .route(
            "/api/live/output/restart",
            axum::routing::post(live::restart_output),
        )
        .route(
            "/api/live/outputs",
            axum::routing::post(live::manage_outputs),
        )
        .route("/api/live/preview/{format}", get(live::preview))
        .route(
            "/api/live/source-preview",
            axum::routing::post(live::renew_source_preview),
        )
        .route("/api/live/source/{id}", get(live::source_preview))
        .with_state(runtime.clone());
    let app = Router::new()
        .route("/api/media/cameras", get(camera_input::list))
        .route("/api/media/microphones", get(microphone_input::list))
        .route(
            "/api/media/audio-applications",
            get(application_audio::list),
        )
        .route("/api/server/logs", get(diagnostics::get))
        .route(
            "/api/media/capabilities",
            get(ffmpeg::get).post(ffmpeg::refresh),
        )
        .with_state(media_state)
        .merge(discovery(rtmp_address, runtime.clone()))
        .merge(live_routes)
        .merge(relay::routes(runtime.clone()))
        .merge(control_routes)
        .merge(workspace_routes)
        .merge(server_workspace::routes(control_host.clone()))
        .merge(
            access
                .routes()
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .layer(cors)
        .merge(settings_routes)
        .fallback_service(ServeDir::new(web_root).append_index_html_on_directories(true))
        .layer(axum::middleware::from_fn(diagnostics::requests));
    let result = serve_http(
        listener,
        http_tls,
        app,
        access,
        runtime.shutdown.clone(),
        shutdown,
        desktop.shutdown,
    )
    .await;
    control_host.providers.suspend(&control_host).await;
    runtime.close().await;
    if let Some(task) = native_task {
        let _ = task.await;
    }
    let _ = mcp_task.await;
    runtime.services.stop_listener().await;
    result
}

async fn serve_http(
    listener: tokio::net::TcpListener,
    http_tls: Option<axum_server::tls_openssl::OpenSSLConfig>,
    app: Router,
    access: std::sync::Arc<access::Access>,
    runtime_shutdown: Shutdown,
    shutdown: Shutdown,
    desktop_shutdown: Shutdown,
) -> Result<(), Box<dyn Error>> {
    let app = access.protect(app);
    let membership_task = tokio::spawn(
        access
            .clone()
            .sync_server_membership(runtime_shutdown.clone()),
    );
    let directory_quorum_task =
        tokio::spawn(access.sync_directory_quorum(runtime_shutdown.clone()));
    let shutdown_runtime = runtime_shutdown.clone();
    let handle = axum_server::Handle::new();
    let shutdown_handle = handle.clone();
    let shutdown_task = tokio::spawn(async move {
        tokio::select! {
            _ = shutdown_signal() => {},
            _ = shutdown.cancelled() => {},
            _ = desktop_shutdown.cancelled() => {},
        }
        shutdown_runtime.cancel();
        shutdown_handle.graceful_shutdown(Some(Duration::from_secs(10)));
    });
    let listener = listener.into_std()?;
    let result = if let Some(tls) = http_tls {
        axum_server::from_tcp(listener)?
            .acceptor(axum_server::tls_openssl::OpenSSLAcceptor::new(tls))
            .handle(handle)
            .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await
    } else {
        axum_server::from_tcp(listener)?
            .handle(handle)
            .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .await
    };
    shutdown_task.abort();
    runtime_shutdown.cancel();
    membership_task.abort();
    let _ = directory_quorum_task.await;
    result?;
    Ok(())
}

async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        crate::desktop::log(format_args!("Failed to install Ctrl-C handler: {error}"));
    }
}
mod contributions;
mod dependencies;
