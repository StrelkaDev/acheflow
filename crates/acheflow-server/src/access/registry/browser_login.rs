//! Memory-only approval requests. A restart discards all pending approvals.
use super::*;
use acheflow_media_api::access::{BrowserLogin, BrowserLoginRequest};

const TTL: u64 = 5 * 60 * 1000;

pub(super) struct Pending {
    name: String,
    secret_hash: String,
    expires: u64,
    next_poll: u64,
    approved_by: Option<Session>,
}

fn expired() -> Error {
    Error(410, "Browser sign-in was declined or expired.")
}

impl Registry {
    pub(in crate::access) fn begin_login(
        &self,
        request: BrowserLoginRequest,
        peer: &str,
        now: u64,
    ) -> Result<BrowserLogin> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.pair_attempt(peer, &request.name, now)?;
        if request.server_id != inner.disk.server_id {
            return Err(Error(409, "Coordinator identity changed."));
        }
        inner.browser_logins.retain(|_, entry| entry.expires > now);
        if inner.browser_logins.len() >= 64 {
            return Err(Error(429, "Too many pending browser sign-ins."));
        }
        let login = BrowserLogin {
            server_id: request.server_id,
            id: random(16)?,
            secret: random(32)?,
        };
        inner.browser_logins.insert(
            login.id.clone(),
            Pending {
                name: request.name.trim().to_owned(),
                secret_hash: hash(&login.secret),
                expires: now.saturating_add(TTL),
                next_poll: now,
                approved_by: None,
            },
        );
        Ok(login)
    }

    pub(in crate::access) fn review_login(
        &self,
        actor: &Session,
        id: &str,
        decision: Option<bool>,
        now: u64,
    ) -> Result<String> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = inner.disk.administrator(actor, now)?;
        let pending = inner
            .browser_logins
            .get_mut(id)
            .filter(|entry| entry.expires > now && entry.approved_by.is_none())
            .ok_or_else(expired)?;
        let name = pending.name.clone();
        match decision {
            Some(true) => pending.approved_by = Some(actor),
            Some(false) => {
                inner.browser_logins.remove(id);
            }
            None => (),
        }
        Ok(name)
    }

    pub(in crate::access) fn poll_login(
        &self,
        login: BrowserLogin,
        now: u64,
    ) -> Result<Option<PairResponse>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        if login.server_id != inner.disk.server_id || !hexadecimal(&login.secret, 64) {
            return Err(expired());
        }
        let pending = inner
            .browser_logins
            .get_mut(&login.id)
            .filter(|entry| {
                entry.expires > now
                    && bool::from(
                        entry
                            .secret_hash
                            .as_bytes()
                            .ct_eq(hash(&login.secret).as_bytes()),
                    )
            })
            .ok_or_else(expired)?;
        let Some(actor) = pending.approved_by.clone() else {
            if now < pending.next_poll {
                return Err(Error(429, "Wait before checking browser sign-in again."));
            }
            pending.next_poll = now.saturating_add(1000);
            return Ok(None);
        };
        let name = pending.name.clone();
        let current = inner.disk.administrator(&actor, now)?;
        if actor.device.permissions != current.device.permissions {
            return Err(forbidden());
        }
        let next = inner.disk.clone();
        let paired = self.save_device(
            &mut inner,
            next,
            &name,
            Ceiling::Only(actor.device.permissions),
            actor.user.id,
            now,
        )?;
        inner.browser_logins.remove(&login.id);
        Ok(Some(paired))
    }
}
