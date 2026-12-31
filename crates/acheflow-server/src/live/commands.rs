use super::*;

// Preview renders do not publish. Any later promotion to an output must
// independently pass the same server policy, even for the server owner.
pub(crate) fn require_live(runtime: &Runtime) -> Result<(), (StatusCode, Json<ApiError>)> {
    if runtime.services.ready(acheflow_media_api::server::LIVE) {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(ApiError {
                error: "Live broadcasting is disabled on this server.".into(),
            }),
        ))
    }
}

pub async fn configure(
    State(runtime): State<RuntimeState>,
    Json(workspace): Json<Workspace>,
) -> ApiResult {
    let _guard = runtime.control.lock().await;
    runtime.apply(workspace).await.map_err(invalid)?;
    Ok(Json(runtime.status().await))
}
pub async fn start(
    State(runtime): State<RuntimeState>,
    Json(request): Json<StartRequest>,
) -> ApiResult {
    if !request.preview_only || request.output.is_some() {
        require_live(&runtime)?;
    }
    let _guard = runtime.control.lock().await;
    if !runtime.formats.lock().await.is_empty() {
        return Err((
            StatusCode::CONFLICT,
            Json(ApiError {
                error: "Already running; stop before starting again".into(),
            }),
        ));
    }
    let capabilities = runtime.capabilities.lock().await.clone();
    validate_start(&request, &capabilities)?;
    runtime.apply(request.workspace).await.map_err(invalid)?;
    launch_formats(
        &runtime,
        request.formats,
        &capabilities,
        request.preview_only,
        request.output,
    )
    .await
}

pub async fn start_saved(
    State(runtime): State<RuntimeState>,
    Json(request): Json<StartSavedRequest>,
) -> ApiResult {
    if !request.preview_only || request.output.is_some() {
        require_live(&runtime)?;
    }
    let _guard = runtime.control.lock().await;
    let (revision, workspace) = runtime.saved_state();
    let mut workspace = workspace
        .filter(|workspace| {
            workspace.id == request.workspace_id
                && workspace.project_id == request.project_id
                && revision == request.expected_revision
        })
        .ok_or_else(|| {
            invalid("conflict: Workspace changed on the server. Refresh before starting.".into())
        })?;
    let formats: Vec<_> = request
        .programs()
        .map(|(orientation, _)| orientation)
        .collect();
    if runtime
        .formats
        .lock()
        .await
        .iter()
        .any(|format| format.pinned.is_some() || formats.contains(&format.orientation))
    {
        return Err(invalid(
            "conflict: A requested format is already running".into(),
        ));
    }
    request.apply(&mut workspace).map_err(invalid)?;
    let start = StartRequest {
        workspace,
        formats,
        preview_only: request.preview_only,
        output: request.output,
    };
    let capabilities = runtime.capabilities.lock().await.clone();
    validate_start(&start, &capabilities)?;
    if runtime.activated.load(Ordering::Acquire) {
        runtime
            .update_workspace_checked(&request.workspace_id, Some(revision), |workspace| {
                request.apply(workspace)
            })
            .map_err(invalid)?;
    } else {
        runtime.apply(start.workspace).await.map_err(invalid)?;
    }
    launch_formats(
        &runtime,
        start.formats,
        &capabilities,
        start.preview_only,
        start.output,
    )
    .await
}

fn validate_start(
    request: &StartRequest,
    capabilities: &MediaCapabilities,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    if request.formats.is_empty() || request.formats.len() > 2 {
        return Err(invalid("Choose at least one scene/format".into()));
    }
    if let Some(target) = request.output
        && (request.preview_only || !request.formats.contains(&target.orientation))
    {
        return Err(invalid("Choose an output in a requested format".into()));
    }
    let mut seen = std::collections::HashSet::new();
    if !capabilities.available && !request.preview_only {
        return Err(invalid("FFmpeg is unavailable".into()));
    }
    for orientation in &request.formats {
        if !seen.insert(orientation.label()) || request.workspace.active(*orientation).is_none() {
            return Err(invalid("Select one scene for each requested format".into()));
        }
        let outputs = &request.workspace.stream(*orientation).outputs;
        if let Some(target) = request.output {
            if target.orientation == *orientation {
                let output = outputs
                    .get(target.index)
                    .filter(|output| output.enabled)
                    .ok_or_else(|| invalid("This destination is unavailable or disabled".into()))?;
                validate_destination(output, capabilities).map_err(invalid)?;
            }
        } else if !request.preview_only {
            for output in outputs.iter().filter(|output| output.enabled) {
                validate_destination(output, capabilities).map_err(invalid)?;
            }
        }
    }
    Ok(())
}

async fn launch_formats(
    runtime: &RuntimeState,
    orientations: Vec<acheflow_media_api::workspace::Orientation>,
    capabilities: &MediaCapabilities,
    preview_only: bool,
    output: Option<acheflow_media_api::live::OutputTarget>,
) -> ApiResult {
    let mut claims = Vec::new();
    for &o in &orientations {
        let label = o.label().to_ascii_lowercase();
        claims.push(format!("render/{label}"));
        for (index, dest) in current_outputs(runtime, o).iter().enumerate() {
            if dest.enabled
                && output
                    .as_ref()
                    .map_or(!preview_only, |t| t.orientation == o && t.index == index)
            {
                claims.push(format!("publish/{label}/{index}"));
            }
        }
    }
    crate::access::jobs::current(runtime, claims).await?;
    let mut started = Vec::with_capacity(orientations.len());
    for orientation in orientations {
        match crate::compositor::start(
            runtime.clone(),
            orientation,
            capabilities,
            preview_only || output.is_some(),
        )
        .await
        {
            Ok(format) => started.push(format),
            Err(error) => {
                for format in &started {
                    format.cancel.cancel();
                }
                for format in started {
                    format.join().await;
                }
                let _ = crate::access::jobs::current(runtime, vec![]).await;
                return Err(invalid(error));
            }
        }
    }
    {
        let mut formats = runtime.formats.lock().await;
        for format in &started {
            runtime.record_live_format(format, RunTransition::Started);
        }
        formats.extend(started);
    }
    if let Some(target) = output {
        let outputs = current_outputs(runtime, target.orientation);
        let mut formats = runtime.formats.lock().await;
        if let Some(format) = formats
            .iter_mut()
            .find(|format| format.orientation == target.orientation)
        {
            // The destination status owns encoder errors so the preview remains available.
            format
                .run_outputs(Some(target.index), &outputs, capabilities, false)
                .await;
        }
    }
    Ok(Json(runtime.status().await))
}

pub(super) fn check_owner(
    runtime: &RuntimeState,
    id: &str,
    project: &acheflow_media_api::server_workspace::ProjectId,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    if runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .is_none_or(|w| w.id != id || &w.project_id != project)
    {
        return Err((
            StatusCode::CONFLICT,
            Json(ApiError {
                error: "The requested project is not active".into(),
            }),
        ));
    }
    Ok(())
}
pub async fn stop_format(
    State(runtime): State<RuntimeState>,
    Json(request): Json<StopFormatRequest>,
) -> ApiResult {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    let stopped = {
        let mut formats = runtime.formats.lock().await;
        formats
            .iter()
            .position(|format| format.orientation == request.orientation)
            .map(|index| formats.remove(index))
    };
    if let Some(format) = stopped {
        format.cancel.cancel();
        runtime.record_live_format(&format, RunTransition::Stopped);
        format.join().await;
    }
    crate::access::jobs::current(&runtime, vec![]).await?;
    Ok(Json(runtime.status().await))
}

pub async fn stop(
    State(runtime): State<RuntimeState>,
    Json(request): Json<ControlRequest>,
) -> ApiResult {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    runtime.stop().await;
    crate::access::jobs::current(&runtime, vec![]).await?;
    Ok(Json(runtime.status().await))
}
fn current_outputs(
    runtime: &Runtime,
    orientation: acheflow_media_api::workspace::Orientation,
) -> Vec<Output> {
    runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|workspace| workspace.stream(orientation).outputs.clone())
        .unwrap_or_default()
}

pub async fn restart_output(
    State(runtime): State<RuntimeState>,
    Json(request): Json<RestartOutputRequest>,
) -> ApiResult {
    require_live(&runtime)?;
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    crate::access::jobs::current(
        &runtime,
        vec![format!(
            "publish/{}/{}",
            request.orientation.label().to_ascii_lowercase(),
            request.index
        )],
    )
    .await?;
    let capabilities = runtime.capabilities.lock().await.clone();
    {
        let mut formats = runtime.formats.lock().await;
        let format = formats
            .iter_mut()
            .find(|f| f.orientation == request.orientation)
            .ok_or_else(|| invalid("This format is not running".into()))?;
        let outputs = current_outputs(&runtime, request.orientation);
        let output = outputs
            .get(request.index)
            .ok_or_else(|| invalid("This destination is unavailable or disabled".into()))?;
        format
            .restart_output(request.index, output, &capabilities)
            .await
            .map_err(invalid)?;
    }
    Ok(Json(runtime.status().await))
}
pub async fn manage_outputs(
    State(runtime): State<RuntimeState>,
    Json(request): Json<ManageOutputsRequest>,
) -> ApiResult {
    if !matches!(request.action, OutputAction::Stop) {
        require_live(&runtime)?;
    }
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    if matches!(request.action, OutputAction::Stop) {
        let target = request
            .output
            .ok_or_else(|| invalid("Select one output to stop".into()))?;
        {
            let mut formats = runtime.formats.lock().await;
            let format = formats
                .iter_mut()
                .find(|format| format.orientation == target.orientation)
                .ok_or_else(|| invalid("This format is not running".into()))?;
            format.stop_output(target.index).await.map_err(invalid)?;
        }
        crate::access::jobs::current(&runtime, vec![]).await?;
        return Ok(Json(runtime.status().await));
    }
    let mut claims = vec![];
    for f in runtime.formats.lock().await.iter() {
        for (i, _) in current_outputs(&runtime, f.orientation).iter().enumerate() {
            if f.has_output(i)
                && request
                    .output
                    .as_ref()
                    .is_none_or(|t| t.orientation == f.orientation && t.index == i)
            {
                claims.push(format!(
                    "publish/{}/{}",
                    f.orientation.label().to_ascii_lowercase(),
                    i
                ));
            }
        }
    }
    crate::access::jobs::current(&runtime, claims).await?;
    let capabilities = runtime.capabilities.lock().await.clone();
    {
        let mut formats = runtime.formats.lock().await;
        if formats.is_empty() {
            return Err(invalid(
                "Start the preview before controlling outputs".into(),
            ));
        }
        let restart = matches!(request.action, OutputAction::Restart);
        if let Some(target) = request.output {
            let format = formats
                .iter_mut()
                .find(|format| {
                    format.orientation == target.orientation && format.has_output(target.index)
                })
                .ok_or_else(|| invalid("This destination is unavailable or disabled".into()))?;
            format
                .run_outputs(
                    Some(target.index),
                    &current_outputs(&runtime, target.orientation),
                    &capabilities,
                    restart,
                )
                .await;
        } else {
            futures_util::future::join_all(formats.iter_mut().map(|format| {
                let outputs = current_outputs(&runtime, format.orientation);
                let capabilities = &capabilities;
                async move {
                    format
                        .run_outputs(None, &outputs, capabilities, restart)
                        .await
                }
            }))
            .await;
        }
    }
    Ok(Json(runtime.status().await))
}

pub async fn deactivate(
    State(runtime): State<RuntimeState>,
    Json(request): Json<ControlRequest>,
) -> ApiResult {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    runtime.stop().await;
    for worker in runtime.clear_inputs() {
        let _ = worker.await;
    }
    runtime.activated.store(false, Ordering::Release);
    crate::access::jobs::current(&runtime, vec![]).await?;
    runtime.control_revision.fetch_add(1, Ordering::AcqRel);
    Ok(Json(runtime.status().await))
}
