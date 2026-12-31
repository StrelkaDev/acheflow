use super::*;
mod collectors;
pub(super) mod directory_authority;
pub(in crate::access) mod directory_checkpoint;
pub(in crate::access) mod directory_recovery;
pub(in crate::access) mod directory_replica;
pub(in crate::access) mod directory_voters;
mod discovery;
pub(in crate::access) mod handoff;
pub(in crate::access) mod quorum_identity;
mod shared_chat;
mod upstream;
mod workspace_voters;
use acheflow_media_api::server_membership::{
    DirectoryAttestation, DirectoryVoterCommit, DirectoryVoters, ServerJoinRequest,
    ServerJoinResponse, ServerMember, ServerRole, ServerRoster, WorkspaceVoters,
};
pub(super) use collectors::Collectors;
pub(super) use discovery::Discovery;
pub(super) use shared_chat::ChatFeed;
use std::collections::BTreeMap;
pub(in crate::access) use workspace_voters::valid_voter_ids;

const INVITE_PREFIX: &str = "asi_";
const PEER_PREFIX: &str = "asp_";
const MAX_INVITES: usize = 64;
const MAX_MEMBERS: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Peer {
    member: ServerMember,
    token_hash: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerInvite {
    token_hash: String,
    issuer: String,
    role: ServerRole,
    expires_at_ms: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Membership {
    revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    network_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_signing_key: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_handoff: Option<handoff::SignedHandoff>,
    peers: Vec<Peer>,
    invites: Vec<ServerInvite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upstream: Option<upstream::Upstream>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    workspace_voters: BTreeMap<String, WorkspaceVoters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_voters: Option<DirectoryVoters>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    directory_quorum_active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    directory_writes_sealed: bool,
    #[serde(skip)]
    directory_seal_unconfirmed: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    directory_learners: BTreeMap<String, acheflow_media_api::server_membership::QuorumNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    directory_voter_change: Option<DirectoryVoters>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    directory_voter_history: Vec<DirectoryVoterCommit>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    anchors: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    quorum_keys: BTreeMap<String, [u8; 32]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    quorum_agreement_keys: BTreeMap<String, [u8; 32]>,
}

impl Membership {
    pub(super) fn anchor_roster(&self, local_id: &str) -> Option<ServerRoster> {
        if self.directory_seal_unconfirmed {
            return None;
        }
        match &self.upstream {
            Some(upstream) if !upstream.revoked => upstream.roster.clone(),
            Some(_) => None,
            None if self.directory_handoff.is_none() => Some(self.snapshot(local_id)),
            None => None,
        }
    }

    pub(super) fn routing_roster(&self, local_id: &str) -> Option<ServerRoster> {
        match &self.upstream {
            Some(upstream) if !upstream.revoked => upstream.display_roster(),
            _ => self.anchor_roster(local_id),
        }
    }

    pub(super) fn has_membership_history(&self) -> bool {
        self.revision > 0
    }

    pub(super) fn is_empty(&self) -> bool {
        self.revision == 0
            && self.network_id.is_none()
            && self.directory_signing_key.is_none()
            && self.directory_handoff.is_none()
            && self.peers.is_empty()
            && self.invites.is_empty()
            && self.upstream.is_none()
            && self.workspace_voters.is_empty()
            && self.directory_voters.is_none()
            && self.anchors.is_empty()
            && self.quorum_keys.is_empty()
            && self.quorum_agreement_keys.is_empty()
    }

    pub(super) fn validate(&self, coordinator_id: &str) -> Result<()> {
        let mut ids = BTreeSet::new();
        if self
            .network_id
            .as_ref()
            .is_some_and(|id| !hexadecimal(id, 32))
            || !workspace_voters::valid_configs(&self.workspace_voters)
            || !directory_voters::valid_config(self.directory_voters.as_ref())
            || self.directory_quorum_active && self.directory_voters.is_none()
            || self.directory_writes_sealed && !self.directory_quorum_active
            || !directory_voters::valid_learners(
                self.directory_quorum_active,
                &self.directory_learners,
            )
            || !directory_voters::valid_change(&self.snapshot(coordinator_id))
            || self.peers.len() > MAX_MEMBERS
            || self.invites.len() > MAX_INVITES
            || self.peers.iter().any(|peer| {
                peer.member.id == coordinator_id
                    || !hexadecimal(&peer.member.id, 32)
                    || !hexadecimal(&peer.token_hash, 64)
                    || !ids.insert(&peer.member.id)
            })
            || self
                .invites
                .iter()
                .any(|invite| !hexadecimal(&invite.token_hash, 64))
        {
            return Err(unavailable());
        }
        if !valid_anchors(&self.anchors, coordinator_id, |id| {
            self.peers.iter().any(|peer| peer.member.id == id)
        }) {
            return Err(unavailable());
        }
        if !quorum_identity::valid_keys(&self.quorum_keys, coordinator_id, |id| {
            ids.iter().any(|known| known.as_str() == id)
        }) {
            return Err(unavailable());
        }
        if !quorum_identity::valid_agreement_keys(&self.quorum_agreement_keys, &self.quorum_keys) {
            return Err(unavailable());
        }
        if self.directory_handoff.as_ref().is_some_and(|handoff| {
            self.upstream.is_some() || !self.valid_frozen_handoff(coordinator_id, handoff)
        }) {
            return Err(unavailable());
        }
        if let Some(upstream) = &self.upstream {
            if !self.peers.is_empty() || !self.invites.is_empty() {
                return Err(unavailable());
            }
            upstream.validate(coordinator_id)?;
        }
        Ok(())
    }

    pub(super) fn allow_coordination(&self) -> Result<()> {
        if self.directory_seal_unconfirmed {
            return Err(Error(
                503,
                "Directory write seal is awaiting durable storage.",
            ));
        }
        if self.directory_handoff.is_some() {
            return Err(Error(
                409,
                "Network directory authority has been transferred.",
            ));
        }
        if self.upstream.is_some() {
            return Err(Error(409, "Manage membership on the coordinator."));
        }
        Ok(())
    }

    pub(super) fn allow_legacy_directory_writes(&self) -> Result<()> {
        self.allow_coordination()?;
        if self.directory_writes_sealed {
            return Err(Error(409, "Legacy directory writes have been sealed."));
        }
        Ok(())
    }

    pub(super) fn confirm_directory_seal(&mut self, path: &std::path::Path) -> Result<()> {
        if self.directory_writes_sealed {
            #[cfg(unix)]
            {
                let parent = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or_else(|| std::path::Path::new("."));
                std::fs::File::open(parent)
                    .and_then(|directory| directory.sync_all())
                    .map_err(|_| unavailable())?;
            }
            #[cfg(not(unix))]
            let _ = path;
            self.directory_seal_unconfirmed = false;
        }
        Ok(())
    }

    fn snapshot(&self, coordinator_id: &str) -> ServerRoster {
        ServerRoster {
            coordinator_id: coordinator_id.into(),
            network_id: self
                .network_id
                .as_ref()
                .filter(|id| id.as_str() != coordinator_id)
                .cloned(),
            revision: self.revision,
            members: self.peers.iter().map(|peer| peer.member.clone()).collect(),
            anchors: self.anchors.clone(),
            quorum_keys: self.quorum_keys.clone(),
            quorum_agreement_keys: self.quorum_agreement_keys.clone(),
            directory_voters: self.directory_voters.clone(),
            directory_quorum_active: self.directory_quorum_active,
            directory_writes_sealed: self.directory_writes_sealed,
            directory_learners: self.directory_learners.clone(),
            directory_voter_change: self.directory_voter_change.clone(),
            directory_voter_history: self.directory_voter_history.clone(),
            directory_credentials_digest: self.directory_quorum_active.then(|| {
                directory_replica::credentials_digest(&directory_replica::credential_verifiers(
                    self,
                ))
            }),
        }
    }

    fn join_snapshot(&self, coordinator_id: &str) -> ServerRoster {
        let mut roster = self.snapshot(coordinator_id);
        roster.directory_voters = None;
        roster.directory_quorum_active = false;
        roster.directory_learners.clear();
        roster.directory_voter_change = None;
        roster.directory_voter_history.clear();
        roster.directory_credentials_digest = None;
        roster.directory_writes_sealed = false;
        roster
    }

    fn peer_snapshot(&self, coordinator_id: &str, quorum_version: u8) -> ServerRoster {
        let mut roster = self.snapshot(coordinator_id);
        if quorum_version == 0 {
            roster.quorum_keys.clear();
        }
        if quorum_version < 2 {
            roster.quorum_agreement_keys.clear();
        }
        if quorum_version < 3 {
            roster.directory_voters = None;
            roster.directory_quorum_active = false;
            roster.directory_learners.clear();
        }
        if quorum_version < 4 {
            roster.directory_learners.clear();
        }
        if quorum_version < 8 {
            roster.directory_writes_sealed = false;
        }
        if quorum_version < 7 {
            roster.directory_credentials_digest = None;
        }
        if quorum_version < 6 {
            directory_voters::project_first_change(&mut roster);
        }
        if quorum_version < 5 {
            roster.directory_voter_change = None;
        }
        roster
    }

    pub(super) fn prepare_directory_authority(&mut self, local_id: &str) -> Result<bool> {
        if self.upstream.is_some() || !self.has_membership_history() {
            return Ok(false);
        }
        let changed = self.network_id.is_none() || self.directory_signing_key.is_none();
        self.network_id.get_or_insert_with(|| local_id.to_owned());
        if self.directory_signing_key.is_none() {
            self.directory_signing_key = Some(directory_authority::generate_key()?);
        }
        Ok(changed)
    }

    fn advance(&mut self, local_id: &str) -> Result<()> {
        self.allow_legacy_directory_writes()?;
        self.revision = self.revision.checked_add(1).ok_or_else(unavailable)?;
        self.prepare_directory_authority(local_id)?;
        Ok(())
    }
}

fn credential_digest(value: &str, prefix: &str, length: usize) -> Option<String> {
    hexadecimal(value.strip_prefix(prefix)?, length).then(|| hash(value))
}

impl Membership {
    pub(super) fn authenticated_peer(&self, token: &str) -> Result<&ServerMember> {
        let invalid = || Error(401, "Server credential is invalid or revoked.");
        let digest = credential_digest(token, PEER_PREFIX, 64).ok_or_else(invalid)?;
        self.peers
            .iter()
            .find(|peer| bool::from(peer.token_hash.as_bytes().ct_eq(digest.as_bytes())))
            .map(|peer| &peer.member)
            .ok_or_else(invalid)
    }
}

pub(in crate::access) fn validate_join_fields(code: &str, name: &str) -> Result<()> {
    if !code
        .strip_prefix(INVITE_PREFIX)
        .is_some_and(|code| hexadecimal(code, 32))
    {
        return Err(Error(401, "Server invitation is invalid or expired."));
    }
    if !valid_name(name) {
        return Err(Error(400, "Enter a server name of at most 80 bytes."));
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control)
}

fn valid_anchors(
    anchors: &BTreeMap<String, String>,
    coordinator_id: &str,
    is_member: impl Fn(&str) -> bool,
) -> bool {
    anchors.len() <= MAX_MEMBERS + 1
        && anchors.iter().all(|(id, url)| {
            (id == coordinator_id || is_member(id))
                && normalize_anchor(url)
                    .as_deref()
                    .is_ok_and(|normalized| normalized == url)
        })
}

pub(in crate::access) fn normalize_anchor(url: &str) -> Result<String> {
    let normalized = crate::access::server_membership::coordinator_url(url)
        .map_err(|_| Error(400, "Enter a trusted HTTPS address for the anchor server."))?;
    if normalized.len() > 512 {
        return Err(Error(400, "The anchor server address is too long."));
    }
    Ok(normalized)
}

impl Registry {
    pub(in crate::access) fn seal_directory_writes(
        &self,
        actor: &Session,
        publication: directory_recovery::RecoveryPublication,
        now: u64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        if membership.directory_writes_sealed {
            return inner
                .disk
                .server_membership
                .confirm_directory_seal(&self.path);
        }
        membership.allow_coordination()?;
        let local = &inner.disk.server_id;
        let checkpoint = &publication.checkpoint;
        let roster = membership.snapshot(local);
        let invalid = || {
            Error(
                409,
                "A quorum certificate for the current directory is required.",
            )
        };
        let signing_key = membership
            .directory_signing_key
            .as_ref()
            .ok_or_else(invalid)?;
        if !roster.directory_quorum_active
            || checkpoint.roster != roster
            || checkpoint.workspace_voters != membership.workspace_voters
            || checkpoint.authority_key() != directory_authority::public_key(signing_key)?
            || !publication
                .certificate
                .verifies(checkpoint, &publication.readiness)
        {
            return Err(invalid());
        }
        let mut next = inner.disk.clone();
        next.server_membership.advance(&next.server_id)?;
        next.server_membership.directory_writes_sealed = true;
        next.server_membership.directory_seal_unconfirmed = true;
        next.audit(actor, now, "seal_directory_writes", "directory");
        persist(&self.path, &next)?;
        inner.disk = next;
        inner
            .disk
            .server_membership
            .confirm_directory_seal(&self.path)
    }

    pub(in crate::access) fn require_directory_coordinator(&self) -> Result<()> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.server_membership.allow_coordination()
    }

    pub(in crate::access) fn anchor_roster(&self) -> Option<ServerRoster> {
        let inner = self.inner.lock().ok()?;
        inner
            .disk
            .server_membership
            .routing_roster(&inner.disk.server_id)
    }

    pub(in crate::access) fn anchor_proof_context(
        &self,
        token: &str,
        workspace: Option<&str>,
    ) -> Result<(String, ServerRoster)> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let peer = membership.authenticated_peer(token)?;
        if let Some(workspace) = workspace
            && !inner
                .discovery
                .peer_confirmed(&peer.id, workspace, tokio::time::Instant::now())
        {
            return Err(Error(
                409,
                "Project is not confirmed on the sending server.",
            ));
        }
        Ok((peer.id.clone(), membership.snapshot(&inner.disk.server_id)))
    }

    pub(in crate::access) fn has_server_membership(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        let membership = &inner.disk.server_membership;
        membership.upstream.is_some() || membership.has_membership_history()
    }

    pub(in crate::access) fn chat_routing_roster(
        &self,
        token: Option<&str>,
        workspace: &str,
    ) -> Result<(String, ServerRoster)> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let actor = match token {
            Some(token) => inner.workspace_peer(token, workspace)?.id.clone(),
            None => inner.disk.server_id.clone(),
        };
        let mut roster = membership.snapshot(&inner.disk.server_id);
        let now = tokio::time::Instant::now();
        if token.is_some() && !inner.discovery.peer_confirmed(&actor, workspace, now) {
            return Err(Error(
                409,
                "Project is not confirmed on the sending server.",
            ));
        }
        roster
            .members
            .retain(|member| inner.discovery.peer_confirmed(&member.id, workspace, now));
        Ok((actor, roster))
    }

    pub(in crate::access) fn authorize_peer_message(&self, token: &str) -> Result<()> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.server_membership.allow_coordination()?;
        inner.disk.server_membership.authenticated_peer(token)?;
        Ok(())
    }

    pub(in crate::access) fn authorize_peer_project(
        &self,
        token: &str,
        workspace: &str,
    ) -> Result<()> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.server_membership.allow_coordination()?;
        inner.workspace_peer(token, workspace)?;
        Ok(())
    }

    pub(in crate::access) fn invite_server(
        &self,
        actor: &Session,
        role: ServerRole,
        now: u64,
    ) -> Result<Invitation> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let issuer = inner.disk.administrator(actor, now)?.device.id;
        inner
            .disk
            .server_membership
            .allow_legacy_directory_writes()?;
        let mut next = inner.disk.clone();
        let invites = &mut next.server_membership.invites;
        invites.retain(|invite| invite.expires_at_ms > now);
        if invites.len() >= MAX_INVITES {
            return Err(Error(409, "Server invitation limit reached."));
        }
        let code = format!("{INVITE_PREFIX}{}", random(16)?);
        let expires_at_ms = now.saturating_add(INVITE_MS);
        invites.push(ServerInvite {
            token_hash: hash(&code),
            issuer,
            role,
            expires_at_ms,
        });
        next.audit(actor, now, "invite_server", "peer");
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(Invitation {
            code,
            expires_at_ms,
        })
    }

    pub(in crate::access) fn join_server(
        &self,
        request: ServerJoinRequest,
        preferred_token: Option<&str>,
        now: u64,
    ) -> Result<ServerJoinResponse> {
        let invalid = || Error(401, "Server invitation is invalid or expired.");
        validate_join_fields(&request.code, &request.name)?;
        let digest = hash(&request.code);
        let name = request.name.trim();
        if !hexadecimal(&request.server_id, 32) {
            return Err(Error(400, "Server identity is invalid."));
        }
        let id = request.server_id.to_ascii_lowercase();
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner
            .disk
            .server_membership
            .allow_legacy_directory_writes()?;
        let token = match preferred_token {
            Some(token) => token.to_owned(),
            None => format!("{PEER_PREFIX}{}", random(32)?),
        };
        let token_hash = credential_digest(&token, PEER_PREFIX, 64)
            .ok_or(Error(400, "Server credential is invalid."))?;
        let membership = &inner.disk.server_membership;
        if membership.peers.iter().any(|peer| {
            peer.member.id == id
                && bool::from(peer.token_hash.as_bytes().ct_eq(token_hash.as_bytes()))
        }) {
            return Ok(ServerJoinResponse {
                token,
                roster: membership.join_snapshot(&inner.disk.server_id),
            });
        }
        let mut next = inner.disk.clone();
        let membership = &mut next.server_membership;
        let index = membership
            .invites
            .iter()
            .position(|invite| {
                invite.expires_at_ms > now
                    && bool::from(invite.token_hash.as_bytes().ct_eq(digest.as_bytes()))
            })
            .ok_or_else(invalid)?;
        let invite = membership.invites.remove(index);
        let issuer = next.session(&invite.issuer, now).ok_or_else(invalid)?;
        next.administrator(&issuer, now).map_err(|_| invalid())?;
        let membership = &mut next.server_membership;
        if next.server_id == id || membership.peers.iter().any(|peer| peer.member.id == id) {
            return Err(Error(409, "This server is already registered."));
        }
        if membership.directory_quorum_active
            && (membership.directory_learners.contains_key(&id)
                || membership
                    .directory_voters
                    .as_ref()
                    .is_some_and(|voters| voters.server_ids.contains(&id)))
        {
            return Err(Error(
                409,
                "Changing an active directory voter's identity requires Raft membership reconfiguration.",
            ));
        }
        if membership.peers.len() >= MAX_MEMBERS {
            return Err(Error(409, "Server limit reached."));
        }
        if membership
            .peers
            .iter()
            .any(|peer| bool::from(peer.token_hash.as_bytes().ct_eq(token_hash.as_bytes())))
        {
            return Err(Error(409, "Server credential is already in use."));
        }
        membership.peers.push(Peer {
            member: ServerMember {
                id,
                name: name.into(),
                role: invite.role,
            },
            token_hash,
        });
        membership.advance(&next.server_id)?;
        let roster = membership.join_snapshot(&next.server_id);
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(ServerJoinResponse { token, roster })
    }

    pub(in crate::access) fn server_roster(
        &self,
        actor: &Session,
        now: u64,
    ) -> Result<ServerRoster> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        match &membership.upstream {
            Some(upstream) => upstream
                .display_roster()
                .ok_or(Error(503, "Coordinator server list is unavailable.")),
            None => Ok(membership.snapshot(&inner.disk.server_id)),
        }
    }

    pub(in crate::access) fn peer_roster(
        &self,
        token: &str,
        quorum_version: u8,
    ) -> Result<(
        ServerRoster,
        BTreeMap<String, WorkspaceVoters>,
        DirectoryAttestation,
    )> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        membership.authenticated_peer(token)?;
        let roster = membership.peer_snapshot(&inner.disk.server_id, quorum_version);
        let authority = membership.attest_directory(&roster)?;
        Ok((roster, membership.workspace_voters.clone(), authority))
    }

    pub(in crate::access) fn revoke_server(
        &self,
        actor: &Session,
        id: &str,
        now: u64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        inner
            .disk
            .server_membership
            .allow_legacy_directory_writes()?;
        let mut next = inner.disk.clone();
        let membership = &mut next.server_membership;
        let Some(index) = membership
            .peers
            .iter()
            .position(|peer| peer.member.id == id)
        else {
            return Ok(());
        };
        membership.peers.remove(index);
        membership.anchors.remove(id);
        membership.quorum_keys.remove(id);
        membership.quorum_agreement_keys.remove(id);
        membership.advance(&next.server_id)?;
        next.audit(actor, now, "revoke_server", id);
        persist(&self.path, &next)?;
        inner.disk = next;
        inner.discovery.remove(id);
        Ok(())
    }

    pub(in crate::access) fn set_server_anchor(
        &self,
        actor: &Session,
        id: &str,
        url: Option<&str>,
        now: u64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        let membership = &inner.disk.server_membership;
        membership.allow_legacy_directory_writes()?;
        if id != inner.disk.server_id && !membership.peers.iter().any(|peer| peer.member.id == id) {
            return Err(Error(404, "Server member was not found."));
        }
        let url = url.map(normalize_anchor).transpose()?;
        if membership.anchors.get(id) == url.as_ref() {
            return Ok(());
        }
        let mut next = inner.disk.clone();
        let membership = &mut next.server_membership;
        match url {
            Some(url) => {
                membership.anchors.insert(id.to_owned(), url);
            }
            None => {
                membership.anchors.remove(id);
            }
        }
        membership.advance(&next.server_id)?;
        next.audit(actor, now, "set_server_anchor", id);
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }

    pub(in crate::access) fn set_server_role(
        &self,
        actor: &Session,
        id: &str,
        role: ServerRole,
        now: u64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.disk.administrator(actor, now)?;
        inner
            .disk
            .server_membership
            .allow_legacy_directory_writes()?;
        let mut next = inner.disk.clone();
        let membership = &mut next.server_membership;
        let peer = membership
            .peers
            .iter_mut()
            .find(|peer| peer.member.id == id)
            .ok_or(Error(404, "Server member was not found."))?;
        if peer.member.role == role {
            return Ok(());
        }
        peer.member.role = role;
        membership.advance(&next.server_id)?;
        next.audit(actor, now, "set_server_role", id);
        persist(&self.path, &next)?;
        inner.disk = next;
        Ok(())
    }
}
