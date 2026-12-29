use super::*;

pub async fn edit_mixer(
    State(runtime): State<RuntimeState>,
    Json(request): Json<MixerRequest>,
) -> Result<Json<MixerAck>, (StatusCode, Json<ApiError>)> {
    if request.edits.is_empty() || request.edits.len() > MAX_MIXER_EDITS {
        return Err(invalid("Invalid number of mixer edits".into()));
    }
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    let revision = runtime
        .update_workspace_checked(
            &request.workspace_id,
            Some(request.expected_revision),
            |workspace| {
                for edit in &request.edits {
                    edit.apply(workspace)?;
                }
                Ok(())
            },
        )
        .map_err(invalid)?;
    Ok(Json(MixerAck { revision }))
}

pub async fn save_source(
    State(runtime): State<RuntimeState>,
    Json(request): Json<SourceSettingsRequest>,
) -> Result<Json<SourceSettingsAck>, (StatusCode, Json<ApiError>)> {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    let mut changed = false;
    let revision = runtime
        .update_workspace_checked(
            &request.workspace_id,
            Some(request.expected_revision),
            |workspace| {
                changed = request.edit.apply(workspace, request.source_id)?;
                Ok(())
            },
        )
        .map_err(invalid)?;
    if changed && request.edit.renews_capture() {
        runtime.refresh_source_capture(request.source_id).await;
    }
    Ok(Json(SourceSettingsAck { revision }))
}

pub async fn save_scene(
    State(runtime): State<RuntimeState>,
    Json(request): Json<SceneSettingsRequest>,
) -> Result<Json<SceneSettingsAck>, (StatusCode, Json<ApiError>)> {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    let running = runtime
        .formats
        .lock()
        .await
        .iter()
        .map(|format| format.orientation)
        .collect::<Vec<_>>();
    let revision = runtime.update_workspace_checked(
        &request.workspace_id, Some(request.expected_revision), |workspace| {
            if matches!(request.edit, SceneEdit::Remove)
                && running.iter().any(|orientation| workspace.active(*orientation) == Some(request.scene_id))
            {
                return Err("conflict: Switch to another scene or stop this format before removing its program scene.".into());
            }
            request.edit.apply(workspace, request.scene_id)
        },
    ).map_err(invalid)?;
    Ok(Json(SceneSettingsAck { revision }))
}

pub async fn save_output_profile(
    State(runtime): State<RuntimeState>,
    Json(request): Json<OutputProfileRequest>,
) -> Result<Json<OutputProfileAck>, (StatusCode, Json<ApiError>)> {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    let capabilities = runtime.capabilities.lock().await.clone();
    let mut formats = runtime.formats.lock().await;
    let target = request.target;
    let running = formats
        .iter_mut()
        .find(|format| format.orientation == target.orientation);
    let mut encoder_changed = false;
    let revision = runtime
        .update_workspace_checked(
            &request.workspace_id,
            Some(request.expected_revision),
            |workspace| {
                let previous = workspace
                    .stream(target.orientation)
                    .outputs
                    .get(target.index)
                    .cloned()
                    .ok_or("Output must be saved before editing its profile")?;
                request.apply(workspace)?;
                let stream = workspace.stream(target.orientation);
                let output = &stream.outputs[target.index];
                validate_destination_settings(output)?;
                encoder_changed = !output.same_encoder_config(&previous);
                if encoder_changed && capabilities.available {
                    validate_destination(output, &capabilities)?;
                    let fps = running
                        .as_ref()
                        .map_or(stream.fps, |format| format.spec.fps);
                    crate::output::validate_video_config(output, fps, &capabilities)?;
                }
                Ok(())
            },
        )
        .map_err(invalid)?;
    if encoder_changed && let Some(format) = running {
        format.invalidate_output_preview(target.index);
    }
    Ok(Json(OutputProfileAck { revision }))
}

pub async fn save_format_settings(
    State(runtime): State<RuntimeState>,
    Json(request): Json<FormatSettingsRequest>,
) -> Result<Json<FormatSettingsAck>, (StatusCode, Json<ApiError>)> {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    if runtime
        .formats
        .lock()
        .await
        .iter()
        .any(|format| format.orientation == request.orientation)
    {
        return Err(invalid(
            "conflict: Stop this format before changing its canvas or destination list".into(),
        ));
    }
    let capabilities = runtime.capabilities.lock().await.clone();
    let revision = runtime
        .update_workspace_checked(
            &request.workspace_id,
            Some(request.expected_revision),
            |workspace| {
                request.apply(workspace)?;
                match request.edit {
                    FormatSettingsEdit::AddOutput { index, .. }
                    | FormatSettingsEdit::SetOutputEnabled {
                        index,
                        enabled: true,
                    } => {
                        let stream = workspace.stream(request.orientation);
                        let output = &stream.outputs[index];
                        validate_destination_settings(output)?;
                        if capabilities.available && output.enabled {
                            validate_destination(output, &capabilities)?;
                            crate::output::validate_video_config(
                                output,
                                stream.fps,
                                &capabilities,
                            )?;
                        }
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .map_err(invalid)?;
    Ok(Json(FormatSettingsAck { revision }))
}

pub async fn take_scene(
    State(runtime): State<RuntimeState>,
    Json(request): Json<TakeSceneRequest>,
) -> Result<Json<TakeSceneAck>, (StatusCode, Json<ApiError>)> {
    let _guard = runtime.control.lock().await;
    check_owner(&runtime, &request.workspace_id, &request.project_id)?;
    if !runtime
        .formats
        .lock()
        .await
        .iter()
        .any(|format| format.pinned.is_none() && format.orientation == request.orientation)
    {
        return Err(invalid(
            "Start this format before switching its program scene".into(),
        ));
    }
    let revision = runtime
        .update_workspace_checked(
            &request.workspace_id,
            Some(request.expected_revision),
            |workspace| request.apply(workspace),
        )
        .map_err(invalid)?;
    Ok(Json(TakeSceneAck { revision }))
}
