use super::*;
use acheflow_media_api::{
    access::{Assignment, Scope},
    projects::*,
    server::{MODERATION, ServiceStatus},
    workspace::Workspace,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stored {
    owner: String,
    workspace: Workspace,
}

impl Disk {
    pub(super) fn validate_projects(&self) -> Result<()> {
        for (id, p) in &self.projects {
            if id != &p.workspace.project_id
                || !self
                    .users
                    .get(&p.owner)
                    .is_some_and(|u| u.projects.contains_key(id))
            {
                return Err(Error(409, "Project owner must remain a member."));
            }
        }
        Ok(())
    }
    fn project_session(&self, actor: &Session, id: &ProjectId, now: u64) -> Result<Session> {
        if !self.users[&actor.user.id].projects.contains_key(id) {
            return Err(forbidden());
        }
        self.session_at(&actor.device.id, now, id.clone())
            .ok_or_else(forbidden)
    }
}

fn editable(s: &Session) -> bool {
    Permission::WORKSPACE_MANAGEMENT
        .iter()
        .all(|p| s.device.permissions.contains(p))
}
fn readable(s: &Session) -> bool {
    editable(s) || s.device.permissions.contains(&Permission::StudioView)
}
fn info(p: &Stored, s: &Session, types: &ProjectTypes, services: &[ServiceStatus]) -> ProjectInfo {
    let w = &p.workspace;
    let availability = types.check(&w.project, services);
    let moderation = availability.blockers.is_empty()
        && services.iter().any(|r| r.id == MODERATION && r.ready())
        && [Permission::ModerationMode, Permission::ChatRead]
            .iter()
            .all(|v| s.device.permissions.contains(v));
    ProjectInfo {
        editable: editable(s),
        project_id: w.project_id.clone(),
        name: w.name.clone(),
        revision: w.edit_revision,
        owner: p.owner.clone(),
        type_id: w.project.type_id.clone(),
        availability,
        moderation,
    }
}
fn check(types: &ProjectTypes, services: &[ServiceStatus], w: &Workspace) -> Result<()> {
    if !types.check(&w.project, services).blockers.is_empty() {
        return Err(Error(
            409,
            "Project unavailable. Check project requirements.",
        ));
    }
    Ok(())
}
const CONFLICT: Error = Error(409, "Project has changed or is active.");
impl Registry {
    pub fn project_member(&self, actor: &Session, now: u64) -> Result<bool> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let current = inner.disk.current(actor, now)?;
        Ok(inner.disk.users[&current.user.id]
            .projects
            .contains_key(&current.project_id))
    }

    // The active store is authoritative until a switch. Checkpoint before replacing it.
    pub fn checkpoint(&self, old: Option<&Workspace>, new: Option<&Workspace>) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        if let Some(w) = new {
            if inner.disk.deleted_projects.contains(&w.project_id) {
                return Err(CONFLICT);
            }
            if let Some(p) = inner.disk.projects.get(&w.project_id)
                && (!p.workspace.same_project(w)
                    || p.workspace.project.type_id != w.project.type_id
                    || p.workspace.project.data_schema_version != w.project.data_schema_version
                    || p.workspace.project.settings_schema_version
                        != w.project.settings_schema_version)
            {
                return Err(CONFLICT);
            }
        }
        if let Some(w) = old
            && !new.is_some_and(|n| n.same_project(w))
            && inner.disk.projects.contains_key(&w.project_id)
        {
            let mut next = inner.disk.clone();
            next.projects.get_mut(&w.project_id).unwrap().workspace = w.clone();
            persist(&self.path, &next)?;
            inner.disk = next;
        }
        Ok(())
    }
    pub fn projects(
        &self,
        actor: &Session,
        now: u64,
        action: ProjectAction,
        types: &ProjectTypes,
        services: &[ServiceStatus],
    ) -> Result<ProjectResult> {
        use ProjectAction::*;
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = inner.disk.current(actor, now)?;
        let mut disk = inner.disk.clone();
        let host = disk.host.upgrade();
        let active = host
            .as_ref()
            .map(|h| h.runtime.workspace.try_read().map_err(|_| CONFLICT))
            .transpose()?;
        let current = active.as_deref().and_then(Option::as_ref);
        if let Some(w) = current
            && let Some(p) = disk.projects.get_mut(&w.project_id)
        {
            p.workspace = w.clone()
        }
        let mut result = ProjectResult::default();
        let (id, event) = match action {
            List => {
                result.types = types.descriptors().cloned().collect();
                for (id, p) in &disk.projects {
                    if let Ok(s) = disk.project_session(&actor, id, now)
                        && readable(&s)
                    {
                        result.projects.push(info(p, &s, types, services))
                    }
                }
                return Ok(result);
            }
            Open { project_id: id } => {
                let s = disk.project_session(&actor, &id, now)?;
                let p = disk.projects.get(&id).ok_or_else(forbidden)?;
                if !readable(&s) {
                    return Err(forbidden());
                }
                let row = info(p, &s, types, services);
                if row.availability.blockers.is_empty() {
                    result.workspace = Some(if editable(&s) {
                        p.workspace.clone()
                    } else {
                        crate::server_workspace::display(
                            p.workspace.clone(),
                            &crate::access::Principal(s),
                        )
                    });
                }
                result.projects.push(row);
                return Ok(result);
            }
            Create { .. } | Copy { .. } => {
                let (mut w, owner, authority) = match action {
                    Create {
                        name,
                        type_id,
                        owner,
                    } => {
                        if !actor
                            .device
                            .permissions
                            .contains(&Permission::ServerConfigure)
                        {
                            return Err(forbidden());
                        }
                        let project = types
                            .descriptors()
                            .find(|d| d.id == type_id)
                            .ok_or(Error(400, "Unknown project type."))?
                            .defaults
                            .clone();
                        (
                            Workspace {
                                name,
                                project,
                                ..Default::default()
                            },
                            owner.unwrap_or_else(|| actor.user.id.clone()),
                            actor.device.permissions.clone(),
                        )
                    }
                    Copy { project_id, name } => {
                        let s = disk.project_session(&actor, &project_id, now)?;
                        if !editable(&s)
                            || !s.device.permissions.contains(&Permission::ServerConfigure)
                        {
                            return Err(forbidden());
                        }
                        let mut w = disk
                            .projects
                            .get(&project_id)
                            .ok_or_else(forbidden)?
                            .workspace
                            .clone();
                        w.name = name;
                        w.project_id = ProjectId::new();
                        w.executor_rules = Default::default();
                        w.client_capabilities.clear();
                        w.server_integrations.clear();
                        (w, actor.user.id.clone(), s.device.permissions)
                    }
                    _ => unreachable!(),
                };
                if !users::valid_name(&w.name) {
                    return Err(Error(400, "Invalid project name."));
                }
                check(types, services, &w)?;
                w.edit_revision = 1;
                let id = w.project_id.clone();
                let grants = authority
                    .intersection(&disk.permissions.in_scope(Scope::Project))
                    .copied()
                    .collect();
                if !Permission::WORKSPACE_MANAGEMENT
                    .iter()
                    .all(|p| authority.contains(p))
                    || owner != actor.user.id
                        && !actor.device.permissions.contains(&Permission::AccessManage)
                {
                    return Err(forbidden());
                }
                disk.users
                    .get_mut(&owner)
                    .ok_or_else(forbidden)?
                    .projects
                    .insert(
                        id.clone(),
                        Assignment {
                            grants,
                            ..Default::default()
                        },
                    );
                disk.projects.insert(
                    id.clone(),
                    Stored {
                        workspace: w,
                        owner,
                    },
                );
                (id, "project.create")
            }
            Save { workspace } => {
                let mut w = *workspace;
                let id = w.project_id.clone();
                if !editable(&disk.project_session(&actor, &id, now)?) {
                    return Err(forbidden());
                }
                let p = disk.projects.get_mut(&id).ok_or_else(forbidden)?;
                if current.is_some_and(|v| v.project_id == id)
                    || !w.same_project(&p.workspace)
                    || w.edit_revision != p.workspace.edit_revision
                    || w.project.type_id != p.workspace.project.type_id
                {
                    return Err(CONFLICT);
                }
                check(types, services, &p.workspace)?;
                check(types, services, &w)?;
                if !users::valid_name(&w.name) || crate::live::validate(&w).is_err() {
                    return Err(Error(400, "Invalid project."));
                }
                w = w.server_configuration();
                w.server_url.clear();
                w.executor_rules = Default::default();
                w.edit_revision = p.workspace.edit_revision.checked_add(1).ok_or(CONFLICT)?;
                p.workspace = w;
                (id, "project.save")
            }
            Delete {
                project_id: id,
                revision,
            } => {
                let s = disk.project_session(&actor, &id, now)?;
                let p = disk.projects.get(&id).ok_or_else(forbidden)?;
                if p.owner != actor.user.id || !editable(&s) {
                    return Err(forbidden());
                }
                if current.is_some_and(|v| v.project_id == id)
                    || revision != p.workspace.edit_revision
                {
                    return Err(CONFLICT);
                }
                disk.projects.remove(&id);
                disk.deleted_projects.insert(id.clone());
                for u in disk.users.values_mut() {
                    u.projects.remove(&id);
                }
                disk.invitations.retain(|i| i.project_id != id);
                (id, "project.delete")
            }
        };
        if let Some(p) = disk.projects.get(&id)
            && let Ok(s) = disk.project_session(&actor, &id, now)
        {
            result.projects.push(info(p, &s, types, services))
        }
        disk.audit(&actor, now, event, id.as_str());
        disk.validate_projects()?;
        disk.advance_epochs(&inner.disk)?;
        persist(&self.path, &disk)?;
        inner.disk = disk;
        self.changes.send_replace(());
        Ok(result)
    }
}
