use super::*;
use acheflow_extension_api::integration::valid_id;
use acheflow_media_api::peer_messages::{ActiveWorkspace, MessageSupport, ServerMessageSupport};
use acheflow_media_api::project_events::ModerationWorkspace;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

const FRESH_FOR: Duration = Duration::from_secs(20);
const MAX_VERSIONS: usize = 8;
const MAX_TOPICS: usize = 32;

struct Announcement {
    support: MessageSupport,
    workspace: Option<ActiveWorkspace>,
    until: Instant,
}

#[derive(Default)]
pub(in crate::access::registry) struct Discovery {
    announced: BTreeMap<String, Announcement>,
    upstream: BTreeMap<String, Announcement>,
}

impl Discovery {
    pub(super) fn remove(&mut self, peer: &str) {
        self.announced.remove(peer);
    }

    fn announce(
        &mut self,
        peer: String,
        support: MessageSupport,
        workspace: Option<ActiveWorkspace>,
        now: Instant,
    ) {
        self.announced.insert(
            peer,
            Announcement {
                support,
                workspace,
                until: now + FRESH_FOR,
            },
        );
    }

    pub(super) fn view(
        &self,
        local_id: &str,
        roster: Option<&ServerRoster>,
        now: Instant,
    ) -> Vec<ServerMessageSupport> {
        let mut result = vec![ServerMessageSupport {
            server_id: local_id.into(),
            support: crate::access::peer_messages::support(),
            workspace: None,
            valid_for_ms: FRESH_FOR.as_millis() as u64,
        }];
        if let Some(roster) = roster {
            let directory = if roster.coordinator_id == local_id {
                &self.announced
            } else {
                &self.upstream
            };
            result.extend(directory.iter().filter_map(|(id, entry)| {
                let valid_for_ms = entry.until.saturating_duration_since(now).as_millis() as u64;
                (valid_for_ms > 0 && id != local_id && in_roster(roster, id)).then(|| {
                    ServerMessageSupport {
                        server_id: id.clone(),
                        support: entry.support.clone(),
                        workspace: entry.workspace.clone(),
                        valid_for_ms,
                    }
                })
            }));
        }
        result
    }

    pub(super) fn update_upstream(
        &mut self,
        roster: &ServerRoster,
        records: Vec<ServerMessageSupport>,
        request_started: Instant,
    ) {
        // A report from another process is a freshness window, never a wall-clock timestamp.
        // Ignore invalid or unknown entries without dropping an otherwise valid roster.
        let mut advertised = BTreeMap::new();
        if records.len() <= MAX_MEMBERS + 1 {
            for record in records {
                if record.valid_for_ms == 0 || !in_roster(roster, &record.server_id) {
                    continue;
                }
                if let Some(support) = validate(record.support) {
                    let remaining = Duration::from_millis(record.valid_for_ms).min(FRESH_FOR);
                    advertised.insert(
                        record.server_id,
                        Announcement {
                            support,
                            workspace: record.workspace.filter(valid_workspace),
                            until: request_started + remaining,
                        },
                    );
                }
            }
        }
        self.upstream = advertised;
    }

    pub(super) fn peer_matches(&self, id: &str, workspace: &str, now: Instant) -> bool {
        matches_workspace(self.announced.get(id), workspace, now)
    }

    pub(super) fn peer_confirmed(&self, id: &str, workspace: &str, now: Instant) -> bool {
        confirmed_workspace(self.announced.get(id), workspace, now)
    }
}

fn confirmed_workspace(announcement: Option<&Announcement>, workspace: &str, now: Instant) -> bool {
    announcement.is_some_and(|entry| {
        entry.until > now
            && entry
                .workspace
                .as_ref()
                .is_some_and(|reported| reported.matches(workspace))
    })
}

fn matches_workspace(announcement: Option<&Announcement>, workspace: &str, now: Instant) -> bool {
    announcement
        .and_then(|entry| {
            entry
                .workspace
                .as_ref()
                .map(|workspace| (entry.until, workspace))
        })
        // Legacy peers did not advertise a workspace. Their application requests
        // still have to pass the receiver's workspace check.
        .is_none_or(|(until, reported)| until > now && reported.matches(workspace))
}

fn valid_workspace(workspace: &ActiveWorkspace) -> bool {
    match workspace {
        ActiveWorkspace::Inactive => true,
        ActiveWorkspace::Active { id } => valid_id(id, 128),
    }
}

fn in_roster(roster: &ServerRoster, id: &str) -> bool {
    roster.coordinator_id == id || roster.members.iter().any(|member| member.id == id)
}

fn validate(mut support: MessageSupport) -> Option<MessageSupport> {
    if support.versions.is_empty()
        || support.versions.len() > MAX_VERSIONS
        || support.versions.contains(&0)
        || support.topics.len() > MAX_TOPICS
        || support.topics.iter().any(|topic| !valid_id(topic, 96))
    {
        return None;
    }
    support.versions.sort_unstable();
    support.versions.dedup();
    support.topics.sort_unstable();
    support.topics.dedup();
    Some(support)
}

pub(in crate::access) struct PeerDirectory {
    pub roster: ServerRoster,
    pub message_support: Vec<ServerMessageSupport>,
    pub workspace_voters: BTreeMap<String, WorkspaceVoters>,
    pub directory_authority: DirectoryAttestation,
}

impl Registry {
    pub(in crate::access) fn moderation_workspaces(
        &self,
        actor: &Session,
        now: u64,
    ) -> Result<Vec<ModerationWorkspace>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let actor = inner.disk.current(actor, now)?;
        if !ModerationWorkspace::can_discover(&actor.device.permissions) {
            return Err(forbidden());
        }
        let local = &inner.disk.server_id;
        let membership = &inner.disk.server_membership;
        let roster = membership.routing_roster(local).ok_or_else(unavailable)?;
        // Only fresh, authenticated announcements by current members. Neither
        // a saved configuration nor this server's active project is evidence.
        Ok(inner
            .discovery
            .view(local, Some(&roster), Instant::now())
            .into_iter()
            .filter_map(|record| {
                let ActiveWorkspace::Active { id: workspace_id } = record.workspace? else {
                    return None;
                };
                let server_id = record.server_id;
                let name = roster
                    .members
                    .iter()
                    .find(|peer| peer.id == server_id)
                    .map(|peer| peer.name.clone())
                    .unwrap_or_else(|| server_id.clone());
                let endpoint = roster
                    .anchors
                    .get(&server_id)
                    .cloned()
                    .or_else(|| {
                        membership
                            .upstream
                            .as_ref()
                            .filter(|upstream| {
                                !upstream.revoked && server_id == roster.coordinator_id
                            })
                            .map(|upstream| upstream.endpoint.clone())
                    })
                    .unwrap_or_default();
                Some(ModerationWorkspace {
                    workspace_id,
                    name,
                    server_id,
                    endpoint,
                })
            })
            .collect())
    }

    pub(in crate::access) fn anchor_delivery_peers(
        &self,
        workspace: &str,
        topics: &[&str],
    ) -> Result<BTreeSet<String>> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        let local = &inner.disk.server_id;
        let (roster, directory) = match &membership.upstream {
            Some(upstream) if !upstream.revoked => (
                upstream.roster.clone().ok_or_else(unavailable)?,
                &inner.discovery.upstream,
            ),
            Some(_) => return Err(unavailable()),
            None => (membership.snapshot(local), &inner.discovery.announced),
        };
        let now = Instant::now();
        Ok(directory
            .iter()
            .filter(|(id, entry)| {
                *id != local
                    && in_roster(&roster, id)
                    && confirmed_workspace(Some(entry), workspace, now)
                    && entry
                        .support
                        .versions
                        .contains(&acheflow_media_api::peer_messages::PROTOCOL_VERSION)
                    && topics.iter().all(|topic| {
                        entry
                            .support
                            .topics
                            .iter()
                            .any(|supported| supported == *topic)
                    })
            })
            .map(|(id, _)| id.clone())
            .collect())
    }

    pub(in crate::access) fn remote_target_matches_workspace(
        &self,
        target: &str,
        workspace: &str,
    ) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            let now = Instant::now();
            if inner.disk.server_membership.upstream.is_some() {
                confirmed_workspace(inner.discovery.upstream.get(target), workspace, now)
            } else {
                inner.discovery.peer_confirmed(target, workspace, now)
            }
        })
    }

    pub(in crate::access) fn announce_message_support(
        &self,
        token: &str,
        support: MessageSupport,
        workspace: Option<ActiveWorkspace>,
        quorum_proof: Option<DirectoryAttestation>,
        agreement: Option<acheflow_media_api::server_membership::QuorumAgreement>,
        quorum_version: u8,
    ) -> Result<PeerDirectory> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let peer = membership.authenticated_peer(token)?.id.clone();
        let support =
            validate(support).ok_or(Error(400, "Invalid message capability announcement."))?;
        if !support
            .versions
            .contains(&acheflow_media_api::peer_messages::PROTOCOL_VERSION)
        {
            inner.discovery.remove(&peer);
            return Err(crate::access::server_membership::incompatible());
        }
        if workspace
            .as_ref()
            .is_some_and(|workspace| !valid_workspace(workspace))
        {
            return Err(Error(400, "Invalid workspace announcement."));
        }
        if quorum_proof.is_some() || agreement.is_some() {
            let mut next = inner.disk.clone();
            let signing_changed = quorum_proof
                .map(|proof| quorum_identity::register_quorum_key(&mut next, &peer, proof))
                .transpose()?
                .unwrap_or(false);
            let agreement_changed = agreement
                .map(|agreement| quorum_identity::register_agreement(&mut next, &peer, agreement))
                .transpose()?
                .unwrap_or(false);
            if signing_changed || agreement_changed {
                next.server_membership.advance(&next.server_id)?;
                persist(&self.path, &next)?;
                inner.disk = next;
            }
        }
        let membership = &inner.disk.server_membership;
        let roster = membership.peer_snapshot(&inner.disk.server_id, quorum_version);
        let directory_authority = membership.attest_directory(&roster)?;
        let workspace_voters = membership.workspace_voters.clone();
        let now = Instant::now();
        inner.discovery.announce(peer, support, workspace, now);
        let directory = inner
            .discovery
            .view(&roster.coordinator_id, Some(&roster), now);
        Ok(PeerDirectory {
            roster,
            message_support: directory,
            workspace_voters,
            directory_authority,
        })
    }

    pub(in crate::access) fn coordinator_matches_workspace(
        &self,
        token: &str,
        workspace: &str,
    ) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            let Some(upstream) = inner
                .disk
                .server_membership
                .upstream
                .as_ref()
                .filter(|upstream| !upstream.revoked && upstream.token == token)
            else {
                return false;
            };
            let Some(roster) = &upstream.roster else {
                return false;
            };
            let now = Instant::now();
            let directory = &inner.discovery.upstream;
            let coordinator = directory.get(&roster.coordinator_id);
            let coordinator_matches = if coordinator.is_some_and(|entry| entry.workspace.is_some())
            {
                matches_workspace(coordinator, workspace, now)
            } else {
                upstream.saved_project.as_ref().is_none_or(|project| {
                    project
                        .summary
                        .as_ref()
                        .is_some_and(|summary| summary.id == workspace)
                })
            };
            coordinator_matches
                && matches_workspace(directory.get(&inner.disk.server_id), workspace, now)
        })
    }
}

impl Inner {
    pub(in crate::access::registry) fn workspace_peer(
        &self,
        token: &str,
        workspace: &str,
    ) -> Result<&ServerMember> {
        let peer = self.disk.server_membership.authenticated_peer(token)?;
        if !self
            .discovery
            .peer_matches(&peer.id, workspace, Instant::now())
        {
            return Err(Error(409, "Project is not active on the sending server."));
        }
        Ok(peer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn support() -> MessageSupport {
        MessageSupport {
            versions: vec![1],
            topics: vec!["chat.message".into()],
        }
    }

    #[test]
    fn announcements_expire_and_cached_freshness_starts_at_request_time() {
        let roster = ServerRoster {
            quorum_keys: Default::default(),
            quorum_agreement_keys: Default::default(),
            directory_voters: None,
            directory_quorum_active: false,
            directory_learners: Default::default(),
            directory_voter_change: None,
            directory_voter_history: Vec::new(),
            directory_credentials_digest: None,
            directory_writes_sealed: false,
            network_id: None,
            anchors: Default::default(),
            coordinator_id: "coordinator".into(),
            revision: 1,
            members: vec![ServerMember {
                id: "member".into(),
                name: "Live".into(),
                role: ServerRole::Live,
            }],
        };
        let now = Instant::now();
        let mut coordinator = Discovery::default();
        coordinator.announce("member".into(), support(), None, now);
        assert_eq!(
            coordinator
                .view(
                    "coordinator",
                    Some(&roster),
                    now + FRESH_FOR - Duration::from_secs(1)
                )
                .len(),
            2
        );
        assert_eq!(
            coordinator
                .view("coordinator", Some(&roster), now + FRESH_FOR)
                .len(),
            1
        );
        coordinator.remove("member");
        assert_eq!(coordinator.view("coordinator", Some(&roster), now).len(), 1);

        let mut member = Discovery::default();
        member.update_upstream(
            &roster,
            vec![
                ServerMessageSupport {
                    server_id: "coordinator".into(),
                    support: support(),
                    workspace: None,
                    valid_for_ms: 5000,
                },
                ServerMessageSupport {
                    server_id: "unknown".into(),
                    support: support(),
                    workspace: None,
                    valid_for_ms: 5000,
                },
            ],
            now,
        );
        assert_eq!(
            member
                .view("member", Some(&roster), now + Duration::from_secs(4))
                .len(),
            2
        );
        assert_eq!(
            member
                .view("member", Some(&roster), now + Duration::from_secs(5))
                .len(),
            1
        );
    }
}
