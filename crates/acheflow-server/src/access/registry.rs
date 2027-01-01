mod audit;
mod browser_login;
pub(super) mod links;
mod personal;
pub(super) mod project_events;
mod projects;
mod roles;
pub(super) mod server_membership;
mod users;
use acheflow_media_api::access::{AccessRole, PermissionRegistry};
use acheflow_media_api::access::{Device, Invitation, PairResponse, Permission, Session, User};
pub(super) use personal::StoredPersonalAccount;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Mutex,
};
use subtle::ConstantTimeEq;

use acheflow_media_api::{access::AccessAudit, server_workspace::ProjectId};
const STORE_LIMIT: u64 = 2 * 1024 * 1024;
const STORE_VERSION: u32 = 9;
const SESSION_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const INVITE_MS: u64 = 10 * 60 * 1000;
const ATTEMPT_MS: u64 = 15 * 60 * 1000;

pub(super) struct Error(pub u16, pub &'static str);
impl Error {
    pub fn status(&self) -> u16 {
        self.0
    }
}
impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("AccessError")
            .field(&self.0)
            .field(&self.1)
            .finish()
    }
}
type Result<T> = std::result::Result<T, Error>;
fn unavailable() -> Error {
    Error(503, "Device access storage is unavailable.")
}
fn forbidden() -> Error {
    Error(403, "This device does not have permission.")
}
pub(super) fn random(size: usize) -> Result<String> {
    let mut bytes = vec![0; size];
    openssl::rand::rand_bytes(&mut bytes).map_err(|_| unavailable())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub(super) fn hash(value: &str) -> String {
    openssl::sha::sha256(value.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn hexadecimal(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit())
}

use acheflow_media_api::access::{AccessDirectory, Ceiling, DeviceLimits, UserAccess};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    user_id: String,
    id: String,
    name: String,
    limits: DeviceLimits,
    expires_at_ms: u64,
}
// No Debug: owner authority and hashed credentials never enter diagnostics.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredDevice {
    device: Registration,
    token_hash: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredInvite {
    project_id: ProjectId,
    token_hash: String,
    permissions: BTreeSet<Permission>,
    issuer: String,
    expires_at_ms: u64,
    #[serde(default)]
    target_user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    participant_name: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    #[serde(default)]
    links: Vec<links::Link>,
    #[serde(default)]
    policy_epochs: BTreeMap<String, u64>,
    projects: BTreeMap<ProjectId, projects::Stored>,
    deleted_projects: BTreeSet<ProjectId>,
    #[serde(skip)]
    host: std::sync::Weak<crate::control::ControlHost>,
    audit: Vec<AccessAudit>,
    version: u32,
    #[serde(skip)]
    permissions: PermissionRegistry,
    #[serde(skip)]
    extension_acl: crate::contributions::Acl,
    catalog: PermissionRegistry,
    roles: BTreeMap<String, AccessRole>,
    users: BTreeMap<String, UserAccess>,
    retired: BTreeSet<String>,
    #[serde(default)]
    owner_user: String,
    server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quorum_signing_key: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quorum_agreement_key: Option<[u8; 32]>,
    owner_key: String,
    devices: Vec<StoredDevice>,
    invitations: Vec<StoredInvite>,
    #[serde(default)]
    personal_accounts: Vec<StoredPersonalAccount>,
    #[serde(
        default,
        skip_serializing_if = "server_membership::Membership::is_empty"
    )]
    server_membership: server_membership::Membership,
}
impl Disk {
    fn active(&self) -> Option<ProjectId> {
        let Some(host) = self.host.upgrade() else {
            return Some(PermissionRegistry::studio());
        };
        let workspace = host.runtime.workspace.try_read().ok()?;
        Some(
            workspace
                .as_ref()
                .map(|w| w.project_id.clone())
                .unwrap_or_else(PermissionRegistry::studio),
        )
    }
    fn audit(&mut self, actor: &Session, now: u64, action: &str, target: &str) {
        self.audit.push(AccessAudit {
            time_ms: now,
            actor: actor.user.id.clone(),
            device: actor.device.id.clone(),
            action: action.into(),
            target: target.into(),
            project_id: actor.project_id.clone(),
        });
        if self.audit.len() > 1024 {
            self.audit.remove(0);
        }
    }
    fn session(&self, id: &str, now: u64) -> Option<Session> {
        self.session_at(id, now, self.active()?)
    }
    fn session_at(&self, id: &str, now: u64, project_id: ProjectId) -> Option<Session> {
        let device = if id == "owner" {
            Device {
                user_id: self.owner_user.clone(),
                id: "owner".into(),
                name: "Local server owner".into(),
                permissions: self.effective(&self.owner_user, &project_id).ok()?,
                expires_at_ms: u64::MAX,
            }
        } else {
            let d = &self
                .devices
                .iter()
                .find(|d| d.device.id == id && d.device.expires_at_ms > now)?
                .device;
            Device {
                id: d.id.clone(),
                user_id: d.user_id.clone(),
                name: d.name.clone(),
                expires_at_ms: d.expires_at_ms,
                permissions: d
                    .limits
                    .effective(&self.effective(&d.user_id, &project_id).ok()?),
            }
        };
        Some(Session {
            project_id,
            user: User {
                id: device.user_id.clone(),
                name: self.users.get(&device.user_id)?.name.clone(),
            },
            server_id: self.server_id.clone(),
            device,
        })
    }
    fn current(&self, actor: &Session, now: u64) -> Result<Session> {
        let current = self.session(&actor.device.id, now).ok_or_else(forbidden)?;
        if current.project_id != actor.project_id
            || current.server_id != actor.server_id
            || current.user.id != actor.user.id
        {
            return Err(forbidden());
        }
        Ok(current)
    }
    fn administrator(&self, actor: &Session, now: u64) -> Result<Session> {
        let session = self.current(actor, now)?;
        if !session
            .device
            .permissions
            .contains(&Permission::AccessManage)
        {
            return Err(forbidden());
        }
        Ok(session)
    }
}
struct Attempts {
    started: u64,
    count: u8,
}
struct Inner {
    disk: Disk,
    attempts: HashMap<String, Attempts>,
    browser_logins: HashMap<String, browser_login::Pending>,
    collectors: server_membership::Collectors,
    shared_chat: Option<server_membership::ChatFeed>,
    discovery: server_membership::Discovery,
    directory_commit_receipts: HashMap<String, server_membership::directory_voters::CommitReceipt>,
    handoff_readiness: HashMap<String, server_membership::handoff::ReadyAnchor>,
    project_events: project_events::Store,
}
impl Inner {
    fn pair_attempt(&mut self, peer: &str, name: &str, now: u64) -> Result<()> {
        self.attempts
            .retain(|_, a| now < a.started.saturating_add(ATTEMPT_MS));
        if self.attempts.len() >= 256 && !self.attempts.contains_key(peer) {
            return Err(Error(429, "Too many pairing attempts. Try later."));
        }
        let attempt = self.attempts.entry(peer.into()).or_insert(Attempts {
            started: now,
            count: 0,
        });
        if attempt.count >= 10 {
            return Err(Error(429, "Too many pairing attempts. Try later."));
        }
        attempt.count += 1;
        if name.trim().is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
            return Err(Error(400, "Enter a device name of at most 80 bytes."));
        }
        Ok(())
    }
}

pub(super) struct Registry {
    pub(super) changes: tokio::sync::watch::Sender<()>,
    path: PathBuf,
    inner: Mutex<Inner>,
    _lock: File,
}
impl Registry {
    pub fn record(&self, actor: &Session, now: u64, action: &str, route: &str) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let mut next = inner.disk.clone();
        next.audit(actor, now, action, route);
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }
    pub fn attach(&self, host: &std::sync::Arc<crate::control::ControlHost>) {
        self.inner.lock().unwrap().disk.host = std::sync::Arc::downgrade(host);
    }
    pub fn for_target(&self, actor: &Session, project: ProjectId, now: u64) -> Result<Session> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.current(actor, now)?;
        inner
            .disk
            .session_at(&actor.device.id, now, project)
            .ok_or_else(forbidden)
    }
    pub fn current(&self, actor: &Session, now: u64) -> Result<Session> {
        self.inner
            .lock()
            .map_err(|_| unavailable())?
            .disk
            .current(actor, now)
    }
    pub fn server_id(&self) -> String {
        self.inner.lock().unwrap().disk.server_id.clone()
    }
    pub fn open(path: PathBuf) -> Result<Self> {
        let parent = path.parent().ok_or_else(unavailable)?;
        std::fs::create_dir_all(parent).map_err(|_| unavailable())?;
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options
            .open(path.with_extension("lock"))
            .map_err(|_| unavailable())?;
        lock.try_lock()
            .map_err(|_| Error(503, "Another server owns this access store."))?;
        let disk = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if !metadata.is_file() || metadata.len() > STORE_LIMIT {
                    return Err(unavailable());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o077 != 0 {
                        return Err(Error(
                            503,
                            "Access store permissions must be private (0600).",
                        ));
                    }
                }
                let bytes = std::fs::read(&path).map_err(|_| unavailable())?;
                #[derive(Deserialize)]
                struct Header {
                    version: u32,
                }
                let header: Header = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
                if header.version != STORE_VERSION {
                    return Err(Error(
                        503,
                        "Incompatible access store. Keep the existing files and start with a new configuration in an empty directory.",
                    ));
                }
                let mut disk: Disk = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
                if !hexadecimal(&disk.server_id, 32)
                    || !hexadecimal(&disk.owner_key, 64)
                    || disk.devices.len() > 128
                    || disk.invitations.len() > 64
                {
                    return Err(unavailable());
                }
                let mut ids = BTreeSet::new();
                for device in &disk.devices {
                    if !hexadecimal(&device.device.id, 16)
                        || !hexadecimal(&device.token_hash, 64)
                        || !ids.insert(&device.device.id)
                    {
                        return Err(unavailable());
                    }
                }
                disk.validate_users()?;
                disk.validate_projects()?;
                disk.validate_roles()?;
                disk.validate_personal()?;
                disk.server_membership.validate(&disk.server_id)?;
                disk.server_membership.confirm_directory_seal(&path)?;
                let new_quorum_key = disk.quorum_signing_key.is_none();
                if new_quorum_key {
                    disk.quorum_signing_key =
                        Some(server_membership::directory_authority::generate_key()?);
                }
                let new_agreement_key = disk.quorum_agreement_key.is_none();
                if new_agreement_key {
                    disk.quorum_agreement_key =
                        Some(server_membership::quorum_identity::new_agreement_key()?);
                }
                if disk
                    .server_membership
                    .prepare_directory_authority(&disk.server_id)?
                    || new_quorum_key
                    || new_agreement_key
                {
                    persist(&path, &disk)?;
                }
                disk
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let owner_user = random(16)?;
                let disk = Disk {
                    links: vec![],
                    policy_epochs: Default::default(),
                    projects: Default::default(),
                    deleted_projects: Default::default(),
                    version: STORE_VERSION,
                    host: Default::default(),
                    audit: vec![],
                    permissions: Default::default(),
                    catalog: Default::default(),
                    extension_acl: Default::default(),
                    roles: roles::templates(),
                    users: BTreeMap::from([(
                        owner_user.clone(),
                        PermissionRegistry::default()
                            .split("Server owner".into(), Permission::BOOTSTRAP.into()),
                    )]),
                    retired: Default::default(),
                    owner_user,
                    server_id: random(16)?,
                    quorum_signing_key: Some(
                        server_membership::directory_authority::generate_key()?
                    ),
                    quorum_agreement_key: Some(
                        server_membership::quorum_identity::new_agreement_key()?,
                    ),
                    owner_key: random(32)?,
                    devices: vec![],
                    invitations: vec![],
                    personal_accounts: vec![],
                    server_membership: Default::default(),
                };
                persist(&path, &disk)?;
                disk
            }
            Err(_) => return Err(unavailable()),
        };
        let collectors = server_membership::Collectors::after_open(
            disk.server_membership.has_membership_history(),
        );
        let shared_chat = match server_membership::ChatFeed::open(path.with_extension("chat.jsonl"))
        {
            Ok(feed) => Some(feed),
            Err(_) => {
                crate::desktop::log(format_args!("Shared chat history is unavailable."));
                None
            }
        };
        let project_events = project_events::Store::new(path.with_extension("events"));
        Ok(Self {
            path,
            inner: Mutex::new(Inner {
                disk,
                attempts: HashMap::new(),
                browser_logins: HashMap::new(),
                collectors,
                shared_chat,
                discovery: Default::default(),
                directory_commit_receipts: Default::default(),
                handoff_readiness: Default::default(),
                project_events,
            }),
            changes: tokio::sync::watch::channel(()).0,
            _lock: lock,
        })
    }
    pub fn authenticate(&self, token: &str, now: u64) -> Option<Session> {
        if !hexadecimal(token, 64) {
            return None;
        }
        let inner = self.inner.lock().ok()?;
        if bool::from(token.as_bytes().ct_eq(inner.disk.owner_key.as_bytes())) {
            return inner.disk.session("owner", now);
        }
        let digest = hash(token);
        let device = inner
            .disk
            .devices
            .iter()
            .find(|d| bool::from(d.token_hash.as_bytes().ct_eq(digest.as_bytes())))?;
        inner.disk.session(&device.device.id, now)
    }
    #[cfg(test)]
    pub fn invite(
        &self,
        actor: &Session,
        permissions: BTreeSet<Permission>,
        now: u64,
    ) -> Result<Invitation> {
        self.participant_invite(actor, permissions, None, now)
    }
    pub fn participant_invite(
        &self,
        actor: &Session,
        permissions: BTreeSet<Permission>,
        participant_name: Option<String>,
        now: u64,
    ) -> Result<Invitation> {
        if participant_name
            .as_deref()
            .is_some_and(|name| !users::valid_name(name))
        {
            return Err(Error(400, "Enter a name of at most 80 bytes."));
        }
        self.create_invite(actor, permissions, false, participant_name, None, now)
    }
    pub fn link_invite(
        &self,
        actor: &Session,
        permissions: BTreeSet<Permission>,
        now: u64,
    ) -> Result<Invitation> {
        self.create_invite(actor, permissions, true, None, None, now)
    }
    pub fn user_invite(&self, actor: &Session, id: String, now: u64) -> Result<Invitation> {
        self.create_invite(actor, Default::default(), false, None, Some(id), now)
    }
    fn create_invite(
        &self,
        actor: &Session,
        permissions: BTreeSet<Permission>,
        link: bool,
        participant_name: Option<String>,
        target: Option<String>,
        now: u64,
    ) -> Result<Invitation> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = if link {
            inner.disk.current(actor, now)?
        } else {
            inner.disk.administrator(actor, now)?
        };
        let permissions = if let Some(id) = &target {
            inner.disk.manage_user(&actor, id, now)?;
            inner.disk.effective(id, &actor.project_id)?
        } else {
            permissions
        };
        if (permissions.is_empty() && target.is_none())
            || !permissions.is_subset(&actor.device.permissions)
        {
            return Err(forbidden());
        }
        let mut next = inner.disk.clone();
        next.invitations.retain(|i| i.expires_at_ms > now);
        if next.invitations.len() >= 64 {
            return Err(Error(409, "Invitation limit reached."));
        }
        let code = random(16)?;
        let expires_at_ms = now.saturating_add(INVITE_MS);
        next.audit(
            &actor,
            now,
            "invite",
            target
                .as_deref()
                .unwrap_or(if link { "self" } else { "new" }),
        );
        next.invitations.push(StoredInvite {
            project_id: actor.project_id.clone(),
            token_hash: hash(&code),
            permissions,
            participant_name,
            target_user: link.then_some(actor.user.id).or(target),
            issuer: actor.device.id,
            expires_at_ms,
        });
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(Invitation {
            code,
            expires_at_ms,
        })
    }
    fn save_device(
        &self,
        inner: &mut Inner,
        mut next: Disk,
        name: &str,
        ceiling: Ceiling,
        user_id: String,
        now: u64,
    ) -> Result<PairResponse> {
        next.devices.retain(|d| d.device.expires_at_ms > now);
        if next.devices.len() >= 128 {
            return Err(Error(409, "Device limit reached."));
        }
        let token = random(32)?;
        let device = Registration {
            user_id,
            id: random(8)?,
            name: name.trim().into(),
            limits: DeviceLimits {
                ceiling,
                exclusions: Default::default(),
            },
            expires_at_ms: now.saturating_add(SESSION_MS),
        };
        next.devices.push(StoredDevice {
            device: device.clone(),
            token_hash: hash(&token),
        });
        let session = next.session(&device.id, now).ok_or_else(unavailable)?;
        next.audit(&session, now, "pair", &device.id);
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(PairResponse {
            session,
            token: Some(token),
        })
    }
    pub fn pair(&self, code: &str, name: &str, peer: &str, now: u64) -> Result<PairResponse> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.pair_attempt(peer, name, now)?;
        let mut next = inner.disk.clone();
        let owner = bool::from(code.as_bytes().ct_eq(next.owner_key.as_bytes()));
        let (user_id, ceiling) = if owner {
            (next.owner_user.clone(), Ceiling::Unrestricted)
        } else {
            if !hexadecimal(code, 32) {
                return Err(Error(401, "Invitation is invalid or expired."));
            }
            let digest = hash(code);
            let index = next
                .invitations
                .iter()
                .position(|i| {
                    bool::from(i.token_hash.as_bytes().ct_eq(digest.as_bytes()))
                        && i.expires_at_ms > now
                })
                .ok_or(Error(401, "Invitation is invalid or expired."))?;
            let invite = next.invitations.remove(index);
            // The project at issue time determines what can be delegated,
            // even if another project is active when the code is redeemed.
            let issuer = next
                .session_at(&invite.issuer, now, invite.project_id)
                .ok_or_else(forbidden)?;
            if !invite.permissions.is_subset(&issuer.device.permissions) {
                return Err(forbidden());
            }
            match invite.target_user {
                Some(id) if id == issuer.user.id => (id, Ceiling::Only(invite.permissions)),
                Some(id) => {
                    next.manage_user(&issuer, &id, now)?;
                    if next.effective(&id, &issuer.project_id)? != invite.permissions {
                        return Err(forbidden());
                    }
                    (id, Ceiling::Unrestricted)
                }
                None => {
                    if !issuer
                        .device
                        .permissions
                        .contains(&Permission::AccessManage)
                    {
                        return Err(forbidden());
                    }
                    let mut access = next.permissions.split(
                        invite
                            .participant_name
                            .as_deref()
                            .unwrap_or(name)
                            .trim()
                            .into(),
                        invite.permissions,
                    );
                    let assignment = access
                        .projects
                        .remove(&PermissionRegistry::studio())
                        .unwrap();
                    if !assignment.grants.is_empty() {
                        access.projects.insert(issuer.project_id, assignment);
                    }
                    let id = next.add_user(access)?;
                    (id, Ceiling::Unrestricted)
                }
            }
        };
        self.save_device(&mut inner, next, name, ceiling, user_id, now)
    }
    pub fn devices(
        &self,
        actor: &Session,
        now: u64,
    ) -> Result<acheflow_media_api::access::Devices> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let devices: Vec<_> = inner
            .disk
            .devices
            .iter()
            .filter(|d| d.device.expires_at_ms > now)
            .filter_map(|d| inner.disk.session(&d.device.id, now).map(|s| s.device))
            .collect();
        let participant_names = inner
            .disk
            .users
            .iter()
            .filter(|(id, _)| devices.iter().any(|device| &device.user_id == *id))
            .map(|(id, user)| (id.clone(), user.name.clone()))
            .collect();
        Ok(acheflow_media_api::access::Devices {
            devices,
            participant_names,
        })
    }
    pub fn revoke(&self, actor: &Session, id: &str, now: u64) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        if id == "owner" {
            return Err(Error(
                403,
                "Local owner authority cannot be revoked remotely.",
            ));
        }
        let actor = inner.disk.current(actor, now)?;
        let own = inner
            .disk
            .devices
            .iter()
            .any(|d| d.device.id == id && d.device.user_id == actor.user.id);
        if !own {
            let administrator = inner.disk.administrator(&actor, now)?;
            if let Some(d) = inner.disk.devices.iter().find(|d| d.device.id == id) {
                inner
                    .disk
                    .manage_user(&administrator, &d.device.user_id, now)?;
            }
        }
        let mut next = inner.disk.clone();
        if next.devices.iter().any(|d| d.device.id == id) {
            next.audit(&actor, now, "revoke", id);
        }
        next.devices.retain(|d| d.device.id != id);
        next.invitations.retain(|i| i.issuer != id);
        persist(&self.path, &next)?;
        inner.disk = next;
        self.changes.send_replace(());
        Ok(())
    }
}
fn persist(path: &std::path::Path, disk: &Disk) -> Result<()> {
    let bytes = serde_json::to_vec(disk).map_err(|_| unavailable())?;
    if bytes.len() as u64 > STORE_LIMIT {
        return Err(unavailable());
    }
    persist_bytes(path, &bytes)
}

fn persist_bytes(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", random(8)?));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(|_| unavailable())?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|_| unavailable())
}
