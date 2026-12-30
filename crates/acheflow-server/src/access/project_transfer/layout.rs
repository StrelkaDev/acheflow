use acheflow_media_api::{
    server_workspace::{
        ProjectSourceBinding, ProjectSourceBindingPlan, ProjectSourceChoice, SharedCanvas,
        SharedProject, SharedSource, SharedSourceKind as Kind,
    },
    workspace::{Orientation, Source, Workspace},
};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::access) fn export(workspace: &Workspace) -> SharedProject {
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
                kind: Kind::export(&source.kind),
            })
            .collect(),
        horizontal_scene: workspace.horizontal_scene,
        vertical_scene: workspace.vertical_scene,
        executor_rules: Some(workspace.executor_rules.clone()),
    }
}

fn local_sources<'a>(project: &SharedProject, local: Option<&'a Workspace>) -> &'a [Source] {
    local
        .filter(|workspace| {
            workspace.id == project.id && workspace.project_id == project.project_id
        })
        .map_or(&[], |workspace| workspace.sources.as_slice())
}

pub(in crate::access) fn binding_plan(
    project: &SharedProject,
    local: Option<&Workspace>,
) -> Vec<ProjectSourceBindingPlan> {
    plan(project, local_sources(project, local), true)
}

pub(in crate::access) fn catalog_plan(
    project: &SharedProject,
    local: &Workspace,
) -> Vec<ProjectSourceBindingPlan> {
    plan(
        project,
        &local.sources,
        local.project_id == project.project_id,
    )
}

fn plan(
    project: &SharedProject,
    locals: &[Source],
    same_project: bool,
) -> Vec<ProjectSourceBindingPlan> {
    project
        .sources
        .iter()
        .map(|source| {
            let choices: Vec<_> = locals
                .iter()
                .filter(|candidate| source.kind.compatible(&candidate.kind))
                .map(|candidate| ProjectSourceChoice {
                    id: candidate.id,
                    name: candidate.name.clone(),
                })
                .collect();
            let selected = choices
                .iter()
                .find(|candidate| same_project && candidate.id == source.id)
                .map(|choice| choice.id);
            ProjectSourceBindingPlan {
                kind: source.kind.type_key(),
                source: ProjectSourceChoice {
                    id: source.id,
                    name: source.name.clone(),
                },
                required: source.kind.descriptor().binding,
                selected,
                choices,
            }
        })
        .collect()
}

pub(in crate::access) fn missing_bindings(
    project: &SharedProject,
    local: Option<&Workspace>,
) -> Vec<String> {
    binding_plan(project, local)
        .into_iter()
        .filter(|binding| binding.required && binding.selected.is_none())
        .map(|binding| binding.source.name)
        .collect()
}

pub(in crate::access) fn validate(project: &SharedProject) -> Result<(), String> {
    if let Some(rules) = &project.executor_rules {
        rules.validate()?;
    }
    if project.sources.len() > 8 {
        return Err("Invalid shared project sources.".into());
    }
    crate::live::validate(&project.draft())
}

pub(in crate::access) fn merge(
    project: &SharedProject,
    local: Option<&Workspace>,
    requested: &[ProjectSourceBinding],
) -> Result<Workspace, &'static str> {
    if local.is_some_and(|workspace| {
        workspace.id != project.id || workspace.project_id != project.project_id
    }) {
        return Err("Select this project before applying the copy.");
    }
    let locals = local_sources(project, local);
    let bindings = resolve(binding_plan(project, local), locals, requested)?;
    let used: BTreeSet<_> = bindings.values().map(|s| s.id).collect();
    let invalid = "Invalid or duplicate local source binding.";
    let mut workspace = project.layout(local, &bindings);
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

fn resolve<'a>(
    plan: Vec<ProjectSourceBindingPlan>,
    locals: &'a [Source],
    requested: &[ProjectSourceBinding],
) -> Result<BTreeMap<u32, &'a Source>, &'static str> {
    let invalid = "Invalid or duplicate local source binding.";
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
    Ok(bindings)
}

pub(in crate::access) fn for_preview(
    project: &SharedProject,
    local: &Workspace,
    requested: &[ProjectSourceBinding],
) -> Result<(Workspace, BTreeMap<u32, u32>), &'static str> {
    if project.id != local.id {
        return Err("Workspace changed.");
    }
    let bindings = resolve(catalog_plan(project, local), &local.sources, requested)?;
    // Start from the portable layout. Never inherit host outputs, policy or unrelated inputs.
    let workspace = project.layout(None, &bindings);
    let ids = bindings
        .into_iter()
        .filter(|(_, s)| s.kind.is_media_input())
        .map(|(id, s)| (id, s.id))
        .collect();
    Ok((workspace, ids))
}
