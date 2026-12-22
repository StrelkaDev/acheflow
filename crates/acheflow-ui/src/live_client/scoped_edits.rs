use super::{LiveClient, request_media, send_mixer, send_scene, send_source};
use crate::localization::{tr_text, trf};
use crate::workspace_sync::WorkspaceSync;
use acheflow_media_api::audio::{MAX_MIXER_EDITS, MixerEdit, MixerRequest};
use acheflow_media_api::live::{
    FormatSettingsAck, FormatSettingsRequest, OutputProfile, OutputProfileAck,
    OutputProfileRequest, OutputTarget, SceneEdit, SceneSettingsRequest, SourceEdit,
    SourceSettingsRequest,
};
use dioxus_native::prelude::*;

pub(super) enum ScopedEdit {
    Mixer(MixerEdit),
    Source(u32, SourceEdit),
    Scene(u32, SceneEdit),
    Output(OutputTarget, OutputProfile, u64),
    Format(FormatSettingsRequest),
}

impl LiveClient {
    pub(super) fn queue_edit(mut self, sync: WorkspaceSync, edit: ScopedEdit) {
        {
            let mut edits = self.scoped_edits.write();
            match (edits.last_mut(), edit) {
                (Some(ScopedEdit::Mixer(previous)), ScopedEdit::Mixer(edit))
                    if edit.replaces(previous) =>
                {
                    *previous = edit
                }
                (
                    Some(ScopedEdit::Source(previous_id, SourceEdit::Capture(previous))),
                    ScopedEdit::Source(id, SourceEdit::Capture(capture)),
                ) if *previous_id == id => *previous = capture,
                (_, edit) => edits.push(edit),
            }
        }
        if *self.scoped_pending.peek() {
            return;
        }
        self.scoped_pending.set(true);
        self.error.set(None);
        let generation = *self.connection_generation.peek();
        let identity = crate::server_access::identity();
        let owner = self.project.peek().target();
        let endpoint = self.project.peek().server_url.clone();
        let same_workspace = move || {
            let workspace = self.project.peek();
            generation == *self.connection_generation.peek()
                && owner.matches(&workspace)
                && workspace.server_url == endpoint
                && crate::server_access::identity() == identity
        };
        // The initiating control can disappear when an edit removes its source or scene.
        dioxus_core::Runtime::current().spawn(self.scoped_pending.origin_scope(), async move {
            loop {
                crate::scene_preview::pause(75).await;
                if !same_workspace() {
                    return;
                }
                if self.scoped_edits.peek().is_empty() {
                    break;
                }
                if *self.busy.peek() {
                    continue;
                }
                let workspace = self.project.peek().clone();
                let edits = {
                    let mut queue = self.scoped_edits.write();
                    let count = if matches!(queue.first(), Some(ScopedEdit::Mixer(_))) {
                        queue
                            .iter()
                            .take_while(|edit| matches!(edit, ScopedEdit::Mixer(_)))
                            .take(MAX_MIXER_EDITS)
                            .count()
                    } else {
                        1
                    };
                    queue.drain(..count).collect::<Vec<_>>()
                };
                let error = match &edits[..] {
                    [ScopedEdit::Output(target, profile, revision)] => {
                        let request = OutputProfileRequest {
                            project_id: workspace.project_id.clone(),
                            workspace_id: workspace.id.clone(),
                            expected_revision: *revision,
                            target: *target,
                            profile: profile.clone(),
                        };
                        let result = match serde_json::to_value(&request) {
                            Ok(body) => {
                                request_media::<OutputProfileAck>(
                                    &workspace,
                                    reqwest::Method::POST,
                                    "/api/live/output/profile",
                                    Some(body),
                                )
                                .await
                            }
                            Err(error) => Err(error.to_string()),
                        };
                        if !same_workspace() {
                            return;
                        }
                        match result {
                            Ok(ack) if sync.applied_output_profile(&request, ack) => continue,
                            Ok(_) => {
                                "Workspace version changed while saving the output profile.".into()
                            }
                            Err(error) => error,
                        }
                    }
                    [ScopedEdit::Format(request)] => {
                        let result = match serde_json::to_value(request) {
                            Ok(body) => {
                                request_media::<FormatSettingsAck>(
                                    &workspace,
                                    reqwest::Method::POST,
                                    "/api/live/format/settings",
                                    Some(body),
                                )
                                .await
                            }
                            Err(error) => Err(error.to_string()),
                        };
                        if !same_workspace() {
                            return;
                        }
                        match result {
                            Ok(ack) if sync.applied_format_settings(request, ack) => continue,
                            Ok(_) => {
                                "Workspace version changed while saving format settings.".into()
                            }
                            Err(error) => error,
                        }
                    }
                    [ScopedEdit::Scene(id, edit)] => {
                        let request = SceneSettingsRequest {
                            project_id: workspace.project_id.clone(),
                            workspace_id: workspace.id.clone(),
                            expected_revision: workspace.edit_revision,
                            scene_id: *id,
                            edit: edit.clone(),
                        };
                        let result = send_scene(&workspace, &request).await;
                        if !same_workspace() {
                            return;
                        }
                        match result {
                            Ok(ack) if sync.applied_scene(&request, ack) => continue,
                            Ok(_) => "Workspace version changed while saving the scene.".into(),
                            Err(error) => error,
                        }
                    }
                    [ScopedEdit::Source(id, edit)] => {
                        let request = SourceSettingsRequest {
                            project_id: workspace.project_id.clone(),
                            workspace_id: workspace.id.clone(),
                            expected_revision: workspace.edit_revision,
                            source_id: *id,
                            edit: edit.clone(),
                        };
                        let result = send_source(&workspace, &request).await;
                        if !same_workspace() {
                            return;
                        }
                        match result {
                            Ok(ack) if sync.applied_source(&request, ack) => continue,
                            Ok(_) => {
                                "Workspace version changed while saving source settings.".into()
                            }
                            Err(error) => error,
                        }
                    }
                    _ => {
                        let request = MixerRequest {
                            project_id: workspace.project_id.clone(),
                            workspace_id: workspace.id.clone(),
                            expected_revision: workspace.edit_revision,
                            edits: edits
                                .into_iter()
                                .filter_map(|edit| match edit {
                                    ScopedEdit::Mixer(edit) => Some(edit),
                                    _ => None,
                                })
                                .collect(),
                        };
                        let result = send_mixer(&workspace, &request).await;
                        if !same_workspace() {
                            return;
                        }
                        match result {
                            Ok(ack) if sync.applied_mixer(&request, ack) => continue,
                            Ok(_) => "Workspace version changed while saving the mixer.".into(),
                            Err(error) => error,
                        }
                    }
                };
                self.error.set(Some(trf(
                    "{0} Changes were kept in your draft.",
                    &[&tr_text(&error)],
                )));
                self.scoped_edits.write().clear();
                self.after_scoped_edits.set(None);
                self.scoped_pending.set(false);
                return;
            }
            self.scoped_pending.set(false);
            let action = self.after_scoped_edits.write().take();
            if let Some(action) = action {
                self.command(action);
            }
        });
    }
}
