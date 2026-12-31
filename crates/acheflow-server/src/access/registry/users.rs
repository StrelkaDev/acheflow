use super::*;

pub(super) fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control)
}
impl Disk {
    pub(super) fn validate_users(&self) -> Result<()> {
        if self.users.len() > 1024
            || self.users.iter().any(|(id, u)| {
                !hexadecimal(id, 32) || !valid_name(&u.name) || self.retired.contains(id)
            })
            || self.retired.iter().any(|id| !hexadecimal(id, 32))
            || self.users.get(&self.owner_user).is_none_or(|u| {
                !u.server.grants.contains(&Permission::AccessManage)
                    || u.server.denials.contains(&Permission::AccessManage)
            })
            || self
                .devices
                .iter()
                .any(|d| !self.users.contains_key(&d.device.user_id) || !valid_name(&d.device.name))
            || self.invitations.iter().any(|i| {
                i.target_user
                    .as_ref()
                    .is_some_and(|id| !self.users.contains_key(id))
            })
        {
            return Err(unavailable());
        }
        Ok(())
    }
    pub(super) fn add_user(&mut self, access: UserAccess) -> Result<String> {
        if self.users.len() >= 1024 {
            return Err(Error(409, "User limit reached."));
        }
        let id = random(16)?;
        if self.users.contains_key(&id) || self.retired.contains(&id) {
            return Err(unavailable());
        }
        self.users.insert(id.clone(), access);
        Ok(id)
    }
    pub(super) fn manage_user(&self, actor: &Session, id: &str) -> Result<&UserAccess> {
        let target = self.users.get(id).ok_or(Error(404, "Unknown user."))?;
        if id == self.owner_user
            || id == actor.user.id
            || !actor.device.permissions.contains(&Permission::AccessManage)
            || !self
                .resolve(target, true)?
                .is_subset(&actor.device.permissions)
        {
            return Err(forbidden());
        }
        Ok(target)
    }
    pub(super) fn cancel_codes(&mut self, id: &str) {
        self.invitations.retain(|i| {
            i.target_user.as_deref() != Some(id)
                && !(id == self.owner_user && i.issuer == "owner")
                && !self
                    .devices
                    .iter()
                    .any(|d| d.device.user_id == id && d.device.id == i.issuer)
        });
    }
}
impl Registry {
    pub(super) fn administer<T>(
        &self,
        actor: &Session,
        now: u64,
        edit: impl FnOnce(&mut Disk, &Session) -> Result<T>,
    ) -> Result<T> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = inner.disk.administrator(actor, now)?;
        let mut next = inner.disk.clone();
        let result = edit(&mut next, &actor)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(result)
    }
    pub fn directory(&self, actor: &Session, now: u64) -> Result<AccessDirectory> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let disk = &inner.disk;
        let actor = disk.administrator(actor, now)?;
        Ok(AccessDirectory {
            actor_permissions: actor.device.permissions,
            users: disk.users.clone(),
            permissions: disk.permissions.clone(),
            roles: disk.roles.clone(),
            owner_user: disk.owner_user.clone(),
            devices: disk
                .devices
                .iter()
                .filter_map(|d| {
                    Some((
                        disk.session(&d.device.id, now)?.device,
                        d.device.limits.clone(),
                    ))
                })
                .collect(),
        })
    }
    pub fn save_user(
        &self,
        actor: &Session,
        id: Option<String>,
        mut access: UserAccess,
        now: u64,
    ) -> Result<String> {
        self.administer(actor, now, |disk, actor| {
            if !valid_name(&access.name) {
                return Err(Error(400, "Enter a name of at most 80 bytes."));
            }
            access.name = access.name.trim().into();
            if !disk
                .resolve(&access, true)?
                .is_subset(&actor.device.permissions)
            {
                return Err(forbidden());
            }
            if let Some(id) = id {
                if disk.manage_user(actor, &id)? != &access {
                    disk.cancel_codes(&id)
                }
                disk.users.insert(id.clone(), access);
                Ok(id)
            } else {
                disk.add_user(access)
            }
        })
    }
    pub fn remove_user(&self, actor: &Session, id: String, now: u64) -> Result<Vec<String>> {
        self.administer(actor, now, |disk, actor| {
            disk.manage_user(actor, &id)?;
            disk.cancel_codes(&id);
            let mut removed = vec![];
            disk.devices.retain(|d| {
                if d.device.user_id == id {
                    removed.push(d.device.id.clone());
                    false
                } else {
                    true
                }
            });
            disk.users.remove(&id);
            // Preserve personal bindings without making them available to a new account.
            disk.retired.insert(id);
            Ok(removed)
        })
    }
    pub fn limits(&self, actor: &Session, id: &str, limits: DeviceLimits, now: u64) -> Result<()> {
        self.administer(actor, now, |disk, actor| {
            let device = disk
                .session(id, now)
                .ok_or(Error(404, "Unknown device."))?
                .device;
            if id == "owner"
                || !disk.resolve(&disk.users[&device.user_id],true)?
                    .is_subset(&actor.device.permissions)
            {
                return Err(forbidden());
            }
            if limits.exclusions.iter().any(|p|disk.permissions.scope(p).is_none()) || matches!(&limits.ceiling,Ceiling::Only(set) if set.iter().any(|p|disk.permissions.scope(p).is_none())){return Err(Error(400,"Unknown permission."));}
            disk.devices
                .iter_mut()
                .find(|d| d.device.id == id)
                .ok_or_else(forbidden)?
                .device
                .limits = limits;
            disk.invitations.retain(|i| i.issuer != id);
            Ok(())
        })
    }
}
impl Registry {
    pub fn my_devices(&self, actor: &Session, now: u64) -> Result<Vec<Device>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = inner.disk.current(actor, now)?;
        Ok(inner
            .disk
            .devices
            .iter()
            .filter(|d| d.device.expires_at_ms > now && d.device.user_id == actor.user.id)
            .filter_map(|d| inner.disk.session(&d.device.id, now).map(|s| s.device))
            .collect())
    }
    pub fn profile(&self, actor: &Session, name: &str, now: u64) -> Result<Session> {
        if !valid_name(name) {
            return Err(Error(400, "Enter a name of at most 80 bytes."));
        }
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = inner.disk.current(actor, now)?;
        let mut next = inner.disk.clone();
        let user = next.users.get_mut(&actor.user.id).ok_or_else(forbidden)?;
        user.name = name.trim().into();
        let session = next.session(&actor.device.id, now).ok_or_else(forbidden)?;
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(session)
    }
}
