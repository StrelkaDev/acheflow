use super::*;
use acheflow_media_api::access::{Assignment, RoleChange, Scope};

pub(super) fn templates() -> BTreeMap<String, AccessRole> {
    use Permission as P;
    [
        (
            "viewer",
            "Viewer",
            Scope::Project,
            vec![P::StudioView, P::InteractiveView, P::ChatRead],
        ),
        (
            "moderator",
            "Moderator",
            Scope::Project,
            vec![P::ChatRead, P::ChatSend, P::ChatDelete, P::UserTimeout],
        ),
        (
            "operator",
            "Operator",
            Scope::Project,
            vec![P::StudioView, P::ScenesManage, P::MediaManage],
        ),
        (
            "modes",
            "Project view permissions",
            Scope::Server,
            P::MODES.to_vec(),
        ),
    ]
    .into_iter()
    .map(|(id, name, scope, grants)| {
        (
            id.into(),
            AccessRole {
                name: name.into(),
                scope,
                grants: grants.into_iter().collect(),
                template: true,
            },
        )
    })
    .collect()
}

impl Disk {
    fn valid_role(&self, role: &AccessRole) -> bool {
        users::valid_name(&role.name)
            && role
                .grants
                .iter()
                .all(|p| self.catalog.scope(p) == Some(role.scope))
    }
    pub(super) fn validate_roles(&self) -> Result<()> {
        let mut catalog = PermissionRegistry::default();
        for scope in [Scope::Server, Scope::Project] {
            for p in self
                .catalog
                .in_scope(scope)
                .difference(&catalog.in_scope(scope))
            {
                catalog
                    .register(p.id().split_once(':').ok_or_else(unavailable)?.0, *p, scope)
                    .map_err(|_| unavailable())?;
            }
        }
        if self.catalog != catalog
            || self
                .roles
                .iter()
                .any(|(id, r)| id.is_empty() || !self.valid_role(r))
        {
            return Err(unavailable());
        }
        for user in self.users.values() {
            self.resolve(user, None, false)?;
            for project in user.projects.keys() {
                self.resolve(user, Some(project), false)?;
            }
        }
        Ok(())
    }
    // Check latent grants and denials against the acting device in each target.
    pub(super) fn may_assign(&self, actor: &Session, user: &UserAccess, now: u64) -> Result<()> {
        if !self
            .resolve(user, None, true)?
            .is_subset(&actor.device.permissions)
        {
            return Err(forbidden());
        }
        for project in user.projects.keys() {
            let authority = self
                .session_at(&actor.device.id, now, project.clone())
                .ok_or_else(forbidden)?;
            if !self.users[&actor.user.id].projects.contains_key(project)
                && actor.user.id != self.owner_user
                || !self
                    .resolve(user, Some(project), true)?
                    .is_subset(&authority.device.permissions)
            {
                return Err(forbidden());
            }
        }
        Ok(())
    }
    fn permission_active(&self, p: &Permission, scope: Scope, target: Option<&ProjectId>) -> bool {
        if self.permissions.scope(p) != Some(scope) {
            return false;
        }
        let acl = &self.extension_acl;
        if !acl.ids.contains(p) {
            return true;
        }
        self.active() == acl.project && (scope == Scope::Server || target == acl.project.as_ref())
    }

    pub(super) fn resolve(
        &self,
        user: &UserAccess,
        target: Option<&ProjectId>,
        authority: bool,
    ) -> Result<BTreeSet<Permission>> {
        let mut result = BTreeSet::new();
        let mut append = |scope, assignment: &Assignment| -> Result<()> {
            let mut grants = assignment.grants.clone();
            for id in &assignment.roles {
                let role = self
                    .roles
                    .get(id)
                    .filter(|r| !r.template && r.scope == scope)
                    .ok_or(Error(400, "Unknown role or scope mismatch."))?;
                grants.extend(&role.grants);
            }
            if grants
                .iter()
                .chain(&assignment.denials)
                .any(|p| self.catalog.scope(p) != Some(scope))
            {
                return Err(Error(400, "Unknown permission or scope mismatch."));
            }
            if authority {
                grants.extend(&assignment.denials);
            } else {
                grants.retain(|p| {
                    self.permission_active(p, scope, target) && !assignment.denials.contains(p)
                });
            }
            result.extend(grants);
            Ok(())
        };
        append(Scope::Server, &user.server)?;
        if let Some(project) = target.and_then(|id| user.projects.get(id)) {
            append(Scope::Project, project)?;
        }
        Ok(result)
    }
    pub(super) fn effective(&self, id: &str, project: &ProjectId) -> Result<BTreeSet<Permission>> {
        let user = self.users.get(id).ok_or_else(forbidden)?;
        let mut result = self.resolve(user, Some(project), false)?;
        // The server bootstrap retains built-in Studio recovery operations.
        if id == self.owner_user
            && !self.projects.contains_key(project)
            && !self.deleted_projects.contains(project)
        {
            result.extend(Permission::BOOTSTRAP);
        }
        Ok(result)
    }
}
impl Registry {
    pub fn register_permissions(
        &self,
        definitions: Vec<crate::PermissionDefinition>,
    ) -> Result<()> {
        if definitions.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let mut next = inner.disk.clone();
        for (package, p, scope) in definitions {
            let invalid = |_| Error(400, "Invalid permission registration.");
            next.permissions
                .register(&package, p, scope)
                .map_err(invalid)?;
            match next.catalog.scope(&p) {
                None => next.catalog.register(&package, p, scope).map_err(invalid)?,
                Some(saved) if saved != scope => return Err(forbidden()),
                _ => {}
            }
        }
        persist(&self.path, &next)?;
        inner.disk = next;
        self.changes.send_replace(());
        Ok(())
    }
    pub fn change_role(&self, actor: &Session, change: RoleChange, now: u64) -> Result<String> {
        self.administer(actor, now, |disk, actor| {
            let (existing, mut replacement) = match change {
                // Only the local bootstrap credential can initialize or revoke a
                // custom owner grant. Paired devices cannot lift their own ceiling.
                RoleChange::OwnerPermission { permission, grant } => {
                    if actor.device.id != "owner" || Permission::ALL.contains(&permission) {
                        return Err(forbidden());
                    }
                    let user = disk.users.get_mut(&actor.user.id).ok_or_else(forbidden)?;
                    let assignment =
                        match disk.permissions.scope(&permission).ok_or_else(forbidden)? {
                            Scope::Server => &mut user.server,
                            Scope::Project => {
                                user.projects.entry(actor.project_id.clone()).or_default()
                            }
                        };
                    if grant {
                        assignment.grants.insert(permission);
                    } else {
                        assignment.grants.remove(&permission);
                    }
                    disk.audit(
                        actor,
                        now,
                        if grant { "owner.grant" } else { "owner.revoke" },
                        permission.id(),
                    );
                    disk.cancel_codes(&actor.user.id);
                    return Ok(actor.user.id.clone());
                }
                RoleChange::Save { id, role } => (id, Some(role)),
                RoleChange::Copy { template, name } => {
                    let source = disk
                        .roles
                        .get(&template)
                        .or_else(|| disk.extension_acl.roles.get(&template))
                        .filter(|r| r.template)
                        .ok_or(Error(404, "Unknown template."))?;
                    (
                        None,
                        Some(AccessRole {
                            name,
                            template: false,
                            ..source.clone()
                        }),
                    )
                }
                RoleChange::Remove { id } => (Some(id), None),
            };
            let id = if let Some(id) = existing {
                let old = disk.roles.get(&id).ok_or(Error(404, "Unknown role."))?;
                if !old.grants.is_subset(&actor.device.permissions)
                    || replacement
                        .as_ref()
                        .is_some_and(|r| r.scope != old.scope || r.template != old.template)
                {
                    return Err(forbidden());
                }
                let assigned: Vec<_> = disk
                    .users
                    .iter()
                    .filter(|(_, u)| {
                        u.server.roles.contains(&id)
                            || u.projects.values().any(|a| a.roles.contains(&id))
                    })
                    .map(|(uid, _)| uid.clone())
                    .collect();
                for uid in assigned {
                    disk.manage_user(actor, &uid, now)?;
                    disk.cancel_codes(&uid);
                    if replacement.is_none() {
                        let u = disk.users.get_mut(&uid).ok_or_else(unavailable)?;
                        u.server.roles.remove(&id);
                        for a in u.projects.values_mut() {
                            a.roles.remove(&id);
                        }
                    }
                }
                id
            } else {
                let id = random(16)?;
                if disk.roles.contains_key(&id) {
                    return Err(unavailable());
                }
                id
            };
            if let Some(role) = &mut replacement {
                if !disk.valid_role(role) {
                    return Err(Error(400, "Invalid role name or permissions."));
                }
                if !role.grants.is_subset(&actor.device.permissions) {
                    return Err(forbidden());
                }
                role.name = role.name.trim().into();
                disk.roles.insert(id.clone(), role.clone());
            } else {
                disk.roles.remove(&id);
            }
            for user in disk
                .users
                .values()
                .filter(|u| u.projects.values().any(|a| a.roles.contains(&id)))
            {
                disk.may_assign(actor, user, now)?;
            }
            disk.audit(
                actor,
                now,
                if replacement.is_some() {
                    "role.save"
                } else {
                    "role.remove"
                },
                &id,
            );
            Ok(id)
        })
    }
}

impl Registry {
    pub(crate) fn publish_acl(
        &self,
        dry_run: bool,
        acl: crate::contributions::Acl,
        definitions: &[crate::PermissionDefinition],
    ) -> std::result::Result<(), String> {
        let mut inner = self.inner.lock().map_err(|_| "Access unavailable")?;
        let mut next = inner.disk.clone();
        let mut permissions = PermissionRegistry::default();
        for scope in [Scope::Server, Scope::Project] {
            for p in next
                .permissions
                .in_scope(scope)
                .difference(&permissions.in_scope(scope))
            {
                if !next.extension_acl.ids.contains(p) {
                    permissions.register(p.id().split_once(':').unwrap().0, *p, scope)?;
                }
            }
        }
        for (owner, p, scope) in definitions {
            if let Some(saved) = next.catalog.scope(p) {
                if saved != *scope {
                    return Err(format!("{}: permission scope changed", p.id()));
                }
            } else {
                next.catalog.register(owner, *p, *scope)?;
            }
            if acl.ids.contains(p) {
                permissions.register(owner, *p, *scope)?;
            }
        }
        if dry_run {
            return Ok(());
        }
        if next.catalog != inner.disk.catalog {
            persist(&self.path, &next).map_err(|e| e.1)?;
        }
        next.permissions = permissions;
        next.extension_acl = acl;
        inner.disk = next;
        self.changes.send_replace(());
        Ok(())
    }
}
