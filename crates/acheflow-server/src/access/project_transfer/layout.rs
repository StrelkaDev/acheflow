use acheflow_media_api::{
    server_workspace::{
        ProjectSourceBinding, ProjectSourceBindingPlan, ProjectSourceChoice, ProjectSourceType,
        SharedCanvas, SharedProject, SharedSource, SharedSourceKind as Kind,
    },
    visual::{ExtensionSource, SourceKind},
    workspace::{Orientation, Source, Workspace},
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn export(workspace: &Workspace) -> SharedProject {
    let canvas = |orientation| {
        let stream = workspace.stream(orientation);
        SharedCanvas {
            base: stream.base.clone(),
            fps: stream.fps,
        }
    };
    SharedProject {
        project_id: workspace.project_id.clone(),
        version: 1,
        id: workspace.id.clone(),
        name: workspace.name.clone(),
        horizontal: canvas(Orientation::Horizontal),
        vertical: canvas(Orientation::Vertical),
        scenes: workspace.scenes.clone(),
        sources: workspace
            .sources
            .iter()
            .map(|source| SharedSource {
                id: source.id,
                name: source.name.clone(),
                resolution: source.resolution.clone(),
                kind: match &source.kind {
                    SourceKind::Arcade => Kind::Arcade {},
                    SourceKind::Rtmp => Kind::Rtmp {},
                    SourceKind::Srt { .. } => Kind::Srt {},
                    SourceKind::Camera { .. } => Kind::Camera {},
                    SourceKind::Microphone { .. } => Kind::Microphone {},
                    SourceKind::ApplicationAudio { .. } => Kind::ApplicationAudio {},
                    SourceKind::AudioIndicator(indicator) => Kind::AudioIndicator {
                        appearance: indicator.clone(),
                    },
                    SourceKind::StaticImage(image) => Kind::StaticImage {
                        appearance: image.clone(),
                    },
                    SourceKind::Chat(chat) => {
                        let mut appearance = chat.clone();
                        appearance.channels.clear();
                        Kind::Chat { appearance }
                    }
                    SourceKind::Extension(source) => Kind::Extension {
                        extension_id: source.extension_id.clone(),
                        type_id: source.type_id.clone(),
                        css: source.css.clone(),
                    },
                },
            })
            .collect(),
        horizontal_scene: workspace.horizontal_scene,
        vertical_scene: workspace.vertical_scene,
        executor_rules: Some(workspace.executor_rules.clone()),
    }
}

fn compatible(shared: &Kind, local: &SourceKind) -> bool {
    match (shared, local) {
        (Kind::Rtmp {}, SourceKind::Rtmp)
        | (Kind::Srt {}, SourceKind::Srt { .. })
        | (Kind::Camera {}, SourceKind::Camera { .. })
        | (Kind::Microphone {}, SourceKind::Microphone { .. })
        | (Kind::ApplicationAudio {}, SourceKind::ApplicationAudio { .. })
        | (Kind::AudioIndicator { .. }, SourceKind::AudioIndicator(_))
        | (Kind::Arcade {}, SourceKind::Arcade)
        | (Kind::StaticImage { .. }, SourceKind::StaticImage(_))
        | (Kind::Chat { .. }, SourceKind::Chat(_)) => true,
        (
            Kind::Extension {
                extension_id,
                type_id,
                ..
            },
            SourceKind::Extension(extension),
        ) => extension_id == &extension.extension_id && type_id == &extension.type_id,
        _ => false,
    }
}

fn local_sources<'a>(project: &SharedProject, local: Option<&'a Workspace>) -> &'a [Source] {
    local
        .filter(|workspace| {
            workspace.id == project.id && workspace.project_id == project.project_id
        })
        .map_or(&[], |workspace| workspace.sources.as_slice())
}

pub(super) fn binding_plan(
    project: &SharedProject,
    local: Option<&Workspace>,
) -> Vec<ProjectSourceBindingPlan> {
    let locals = local_sources(project, local);
    project
        .sources
        .iter()
        .map(|source| {
            let choices: Vec<_> = locals
                .iter()
                .filter(|candidate| compatible(&source.kind, &candidate.kind))
                .map(|candidate| ProjectSourceChoice {
                    id: candidate.id,
                    name: candidate.name.clone(),
                })
                .collect();
            let selected = choices
                .iter()
                .find(|candidate| candidate.id == source.id)
                .map(|choice| choice.id);
            ProjectSourceBindingPlan {
                kind: match source.kind {
                    Kind::Rtmp {} => ProjectSourceType::Rtmp,
                    Kind::Srt {} => ProjectSourceType::Srt,
                    Kind::Camera {} => ProjectSourceType::Camera,
                    Kind::Microphone {} => ProjectSourceType::Microphone,
                    Kind::ApplicationAudio {} => ProjectSourceType::ApplicationAudio,
                    Kind::AudioIndicator { .. } => ProjectSourceType::AudioIndicator,
                    Kind::Arcade {} => ProjectSourceType::Arcade,
                    Kind::StaticImage { .. } => ProjectSourceType::StaticImage,
                    Kind::Chat { .. } => ProjectSourceType::Chat,
                    Kind::Extension { .. } => ProjectSourceType::Extension,
                },
                source: ProjectSourceChoice {
                    id: source.id,
                    name: source.name.clone(),
                },
                required: !matches!(
                    source.kind,
                    Kind::Arcade {}
                        | Kind::Chat { .. }
                        | Kind::StaticImage { .. }
                        | Kind::AudioIndicator { .. }
                ),
                selected,
                choices,
            }
        })
        .collect()
}

pub(super) fn missing_bindings(project: &SharedProject, local: Option<&Workspace>) -> Vec<String> {
    binding_plan(project, local)
        .into_iter()
        .filter(|binding| binding.required && binding.selected.is_none())
        .map(|binding| binding.source.name)
        .collect()
}

fn materialize(
    project: &SharedProject,
    local: Option<&Workspace>,
    bindings: &BTreeMap<u32, &Source>,
    validate_only: bool,
) -> Workspace {
    let mut workspace = local
        .filter(|workspace| {
            workspace.id == project.id && workspace.project_id == project.project_id
        })
        .cloned()
        .unwrap_or_default();
    workspace.id.clone_from(&project.id);
    workspace.project_id.clone_from(&project.project_id);
    workspace.name.clone_from(&project.name);
    workspace.version = project.version;
    workspace
        .horizontal
        .base
        .clone_from(&project.horizontal.base);
    workspace.vertical.base.clone_from(&project.vertical.base);
    workspace.horizontal.fps = project.horizontal.fps;
    workspace.vertical.fps = project.vertical.fps;
    workspace.scenes.clone_from(&project.scenes);
    workspace.horizontal_scene = project.horizontal_scene;
    workspace.vertical_scene = project.vertical_scene;
    workspace.sources = project
        .sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let local = bindings.get(&source.id).copied();
            let mut target = local.cloned().unwrap_or_else(|| Source {
                id: source.id,
                name: source.name.clone(),
                resolution: source.resolution.clone(),
                kind: SourceKind::Rtmp,
                url: format!("rtmp://localhost/validation-{}", source.id),
                key: "validation-only".into(),
            });
            target.id = source.id;
            target.name.clone_from(&source.name);
            target.resolution.clone_from(&source.resolution);
            match &source.kind {
                Kind::AudioIndicator { appearance } => {
                    target.kind = SourceKind::AudioIndicator(appearance.clone());
                    target.key.clear();
                    target.url.clear();
                }
                Kind::Arcade {} => {
                    target.kind = SourceKind::Arcade;
                    target.key.clear();
                    target.url.clear();
                }
                Kind::StaticImage { appearance } => {
                    target.kind = SourceKind::StaticImage(appearance.clone());
                    target.key.clear();
                    target.url.clear();
                }
                Kind::Chat { appearance } => {
                    let mut chat = appearance.clone();
                    if let Some(Source {
                        kind: SourceKind::Chat(old),
                        ..
                    }) = local
                    {
                        chat.channels.clone_from(&old.channels);
                    }
                    target.kind = SourceKind::Chat(chat);
                    target.url.clear();
                    target.key.clear();
                }
                Kind::Extension {
                    extension_id,
                    type_id,
                    css,
                } => {
                    if let SourceKind::Extension(extension) = &mut target.kind {
                        extension.css.clone_from(css);
                    } else {
                        target.kind = SourceKind::Extension(ExtensionSource {
                            extension_id: extension_id.clone(),
                            type_id: type_id.clone(),
                            settings: Default::default(),
                            css: css.clone(),
                        });
                    }
                }
                Kind::Srt {} if validate_only => {
                    target.kind = SourceKind::Srt {
                        port: 1024 + index as u16,
                    }
                }
                Kind::Camera {} if validate_only => {
                    target.kind = SourceKind::Camera {
                        device_id: source.id.to_string(),
                        mode: None,
                        mirrored: false,
                    }
                }
                Kind::ApplicationAudio {} if validate_only => {
                    target.kind = SourceKind::ApplicationAudio {
                        bundle_id: format!("validation.application.{}", source.id),
                    };
                }
                Kind::Microphone {} if validate_only => {
                    target.kind = SourceKind::Microphone {
                        device_id: source.id.to_string(),
                        mode: None,
                    }
                }
                _ => {}
            }
            target
        })
        .collect();
    workspace
}

pub(super) fn validate(project: &SharedProject) -> Result<(), String> {
    if let Some(rules) = &project.executor_rules {
        rules.validate()?;
    }
    if project.sources.len() > 8 || project.sources.iter().any(|source| {
        matches!(&source.kind, Kind::Chat { appearance } if !appearance.channels.is_empty())
    }) {
        return Err("Invalid shared project sources.".into());
    }
    crate::live::validate(&materialize(project, None, &BTreeMap::new(), true))
}

pub(super) fn merge(
    project: &SharedProject,
    local: Option<&Workspace>,
    requested: &[ProjectSourceBinding],
) -> Result<Workspace, &'static str> {
    if local.is_some_and(|workspace| {
        workspace.id != project.id || workspace.project_id != project.project_id
    }) {
        return Err("Select this project before applying the copy.");
    }
    let invalid = "Invalid or duplicate local source binding.";
    let plan = binding_plan(project, local);
    let locals = local_sources(project, local);
    let mut choices = BTreeMap::new();
    for request in requested {
        if !plan
            .iter()
            .any(|binding| binding.source.id == request.source_id)
            || choices
                .insert(request.source_id, request.local_source_id)
                .is_some()
        {
            return Err(invalid);
        }
    }
    let mut used = BTreeSet::new();
    let mut bindings = BTreeMap::new();
    for item in plan {
        let selected = choices
            .get(&item.source.id)
            .copied()
            .unwrap_or(item.selected);
        if let Some(selected) = selected {
            if !item.choices.iter().any(|choice| choice.id == selected) || !used.insert(selected) {
                return Err(invalid);
            }
            let candidate = locals
                .iter()
                .find(|candidate| candidate.id == selected)
                .ok_or(invalid)?;
            bindings.insert(item.source.id, candidate);
        } else if item.required {
            return Err("Choose a local binding for every required source.");
        }
    }
    let mut workspace = materialize(project, local, &bindings, false);
    let mut occupied: BTreeSet<_> = project.sources.iter().map(|source| source.id).collect();
    // Reserve unused IDs that can be kept so displaced inputs cannot take them.
    let shared = occupied.clone();
    occupied.extend(
        locals
            .iter()
            .filter(|source| !used.contains(&source.id))
            .map(|source| source.id),
    );
    for source in locals.iter().filter(|source| !used.contains(&source.id)) {
        let mut source = source.clone();
        if shared.contains(&source.id) {
            source.id = (1..=u32::MAX)
                .find(|id| occupied.insert(*id))
                .ok_or(invalid)?;
        }
        workspace.sources.push(source);
    }
    Ok(workspace)
}
