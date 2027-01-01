use super::*;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct Link {
    pub server_id: String,
    pub user_id: String,
    pub project_id: ProjectId,
    pub local_user: Option<String>,
}

impl Disk {
    // An ABA change (remove, then restore) must invalidate old outbox rows,
    // even if the resulting permission set happens to be identical.
    pub(super) fn advance_epochs(&mut self, old: &Disk) -> Result<()> {
        self.policy_epochs
            .retain(|id, _| self.users.contains_key(id));
        for (id, user) in &self.users {
            let affects_role = user
                .server
                .roles
                .iter()
                .chain(user.projects.values().flat_map(|a| &a.roles))
                .any(|role| self.roles.get(role) != old.roles.get(role));
            let limits_changed = self
                .devices
                .iter()
                .filter(|d| d.device.user_id == *id)
                .any(|d| {
                    old.devices
                        .iter()
                        .any(|o| o.device.id == d.device.id && o.device.limits != d.device.limits)
                });
            if old.users.get(id) != Some(user) || affects_role || limits_changed {
                let epoch = self.policy_epochs.entry(id.clone()).or_default();
                *epoch = epoch.checked_add(1).ok_or_else(unavailable)?;
            }
        }
        Ok(())
    }

    fn member(&self, user: &str, project: &ProjectId) -> bool {
        self.users
            .get(user)
            .is_some_and(|u| u.projects.contains_key(project))
            || (user == self.owner_user
                && !self.projects.contains_key(project)
                && !self.deleted_projects.contains(project))
    }
}
impl Registry {
    pub(in crate::access) fn link(&self, actor: &Session, link: Link, now: u64) -> Result<()> {
        self.administer(actor, now, |disk, s| {
            if s.user.id != disk.owner_user
                || link.server_id == disk.server_id
                || link.local_user.is_some()
                    && !disk
                        .session_at(&s.device.id, now, link.project_id.clone())
                        .is_some_and(|s| {
                            Permission::WORKSPACE_MANAGEMENT
                                .iter()
                                .all(|p| s.device.permissions.contains(p))
                        })
                || [&link.server_id, &link.user_id]
                    .iter()
                    .any(|id| !hexadecimal(id, 32))
                || link
                    .local_user
                    .as_ref()
                    .is_some_and(|id| !disk.member(id, &link.project_id))
            {
                return Err(forbidden());
            }
            disk.links.retain(|l| {
                !(l.server_id == link.server_id
                    && l.user_id == link.user_id
                    && l.project_id == link.project_id)
            });
            if link.local_user.is_some() {
                disk.links.push(link.clone());
            }
            disk.audit(
                s,
                now,
                "project.link",
                &format!("{}/{}/{}", link.server_id, link.user_id, link.project_id),
            );
            Ok(())
        })
    }

    pub(in crate::access) fn links(&self, actor: &Session, now: u64) -> Result<Vec<Link>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let s = inner.disk.administrator(actor, now)?;
        Ok(inner
            .disk
            .links
            .iter()
            .filter(|l| l.project_id == s.project_id || s.device.id == "owner")
            .cloned()
            .collect())
    }

    // Only the originating registry can attest the actual device ceiling.
    pub(in crate::access) fn attest(&self, actor: &Session, now: u64) -> Option<u64> {
        let inner = self.inner.lock().ok()?;
        let d = &inner.disk;
        let s = d.session_at(&actor.device.id, now, actor.project_id.clone())?;
        (s == *actor && d.member(&s.user.id, &s.project_id)).then(|| {
            d.policy_epochs
                .get(&actor.user.id)
                .copied()
                .unwrap_or_default()
        })
    }

    // Keep the qualified subject and device. This projection must never
    // become a local login or convey the local user's device consent.
    pub(in crate::access) fn project_peer(&self, actor: &Session, now: u64) -> Option<Session> {
        self.project_link(actor, now, true)
    }
    pub(in crate::access) fn project_link(
        &self,
        actor: &Session,
        now: u64,
        active: bool,
    ) -> Option<Session> {
        let inner = self.inner.lock().ok()?;
        let d = &inner.disk;
        if actor.user.id != actor.device.user_id
            || actor.device.expires_at_ms <= now
            || (active && d.active()? != actor.project_id)
        {
            return None;
        }
        if actor.server_id == d.server_id {
            return d
                .current(actor, now)
                .ok()
                .filter(|s| s == actor && d.member(&s.user.id, &s.project_id));
        }
        let local = d
            .links
            .iter()
            .find(|l| {
                l.server_id == actor.server_id
                    && l.user_id == actor.user.id
                    && l.project_id == actor.project_id
            })?
            .local_user
            .as_ref()?;
        if !d.member(local, &actor.project_id) {
            return None;
        }
        let allowed = d.effective(local, &actor.project_id).ok()?;
        let mut projected = actor.clone();
        projected.device.permissions.retain(|p| allowed.contains(p));
        Some(projected)
    }
}
