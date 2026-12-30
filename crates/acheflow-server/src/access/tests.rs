use super::registry::Registry;
use acheflow_media_api::access::{Permission as P, Session};
use std::{collections::BTreeSet, path::PathBuf};

const NOW: u64 = 1_000_000;
pub(super) struct Directory(PathBuf);
impl Directory {
    pub(super) fn new() -> Self {
        let mut bytes = [0; 16];
        openssl::rand::rand_bytes(&mut bytes).unwrap();
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("acheflow-access-{name}"));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    pub(super) fn path(&self) -> PathBuf {
        self.0.join("server.access.json")
    }
    pub(super) fn owner(&self) -> String {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(self.path()).unwrap()).unwrap()["owner_key"].as_str().unwrap().into()
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn setup() -> (Directory, Registry, Session) {
    let dir = Directory::new();
    let registry = Registry::open(dir.path()).unwrap();
    let owner = registry.authenticate(&dir.owner(), NOW).unwrap();
    (dir, registry, owner)
}
fn permissions(values: &[P]) -> BTreeSet<P> {
    values.iter().copied().collect()
}

#[test]
fn joined_server_restores_saved_coordinator_and_roster() {
    use acheflow_media_api::server_membership::{
        ServerConnectionState, ServerMember, ServerRole, ServerRoster,
    };

    let (dir, registry, owner) = setup();
    let endpoint = "https://coordinator.example/studio".to_owned();
    let link = registry
        .prepare_upstream(&owner, endpoint.clone(), NOW)
        .unwrap();
    assert!(
        registry
            .invite_server(&owner, ServerRole::Live, NOW)
            .is_err()
    );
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
        coordinator_id: "aa".repeat(16),
        revision: 1,
        members: vec![ServerMember {
            id: registry.server_id(),
            name: "Live server".into(),
            role: ServerRole::Live,
        }],
    };
    registry.accept_upstream_roster(roster.clone()).unwrap();
    let mut explicit = roster.clone();
    explicit.network_id = Some(roster.coordinator_id.clone());
    registry.accept_upstream_roster(explicit).unwrap();
    let mut foreign = roster.clone();
    foreign.network_id = Some("bb".repeat(16));
    foreign.revision += 1;
    assert!(registry.accept_upstream_roster(foreign).is_err());
    let mut changed_coordinator = roster.clone();
    changed_coordinator.network_id = Some(roster.network_id().to_owned());
    changed_coordinator.coordinator_id = "cc".repeat(16);
    changed_coordinator.revision += 1;
    assert!(
        registry
            .accept_upstream_roster(changed_coordinator)
            .is_err()
    );
    drop(registry);

    let registry = Registry::open(dir.path()).unwrap();
    let restored = registry.upstream().unwrap();
    assert_eq!(restored.token, link.token);
    assert_eq!(restored.endpoint, endpoint);
    let status = registry.server_connection(&owner, NOW, false).unwrap();
    assert_eq!(status.state, ServerConnectionState::Unreachable);
    assert_eq!(status.roster, Some(roster));
    registry.mark_upstream_revoked().unwrap();
    drop(registry);

    let registry = Registry::open(dir.path()).unwrap();
    let status = registry.server_connection(&owner, NOW, false).unwrap();
    assert_eq!(status.state, ServerConnectionState::Revoked);
    assert!(status.roster.is_none());
}

#[test]
fn legacy_directory_pins_its_existing_network_id_on_reopen() {
    use acheflow_media_api::server_membership::{ServerJoinRequest, ServerRole};

    let (dir, registry, owner) = setup();
    let existing_id = registry.server_id();
    let invitation = registry
        .invite_server(&owner, ServerRole::Live, NOW)
        .unwrap();
    let member = registry
        .join_server(
            ServerJoinRequest {
                code: invitation.code,
                server_id: "34".repeat(16),
                name: "Live".into(),
            },
            None,
            NOW,
        )
        .unwrap();
    assert_eq!(member.roster.network_id(), existing_id);
    assert_eq!(member.roster.network_id, None);
    drop(registry);

    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path()).unwrap()).unwrap();
    legacy["server_membership"]
        .as_object_mut()
        .unwrap()
        .remove("network_id");
    std::fs::write(dir.path(), serde_json::to_vec(&legacy).unwrap()).unwrap();

    let reopened = Registry::open(dir.path()).unwrap();
    let recovered: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path()).unwrap()).unwrap();
    assert_eq!(recovered["server_membership"]["network_id"], existing_id);
    let roster = reopened.peer_roster(&member.token, 2).unwrap().0;
    assert_eq!(roster, member.roster);
    assert_eq!(roster.network_id(), existing_id);
}

#[test]
fn signed_network_directory_pins_the_coordinator_key_across_restarts() {
    use acheflow_media_api::server_membership::{PeerSnapshot, ServerJoinRequest, ServerRole};
    use tokio::time::Instant;

    let (coordinator_dir, coordinator, coordinator_owner) = setup();
    let (member_dir, member, member_owner) = setup();
    let link = member
        .prepare_upstream(&member_owner, "https://coordinator.invalid".into(), NOW)
        .unwrap();
    let invite = coordinator
        .invite_server(&coordinator_owner, ServerRole::Live, NOW)
        .unwrap();
    let joined = coordinator
        .join_server(
            ServerJoinRequest {
                code: invite.code,
                server_id: member.server_id(),
                name: "Live".into(),
            },
            Some(&link.token),
            NOW,
        )
        .unwrap();
    let snapshot = |coordinator: &Registry| {
        let (roster, workspace_voters, authority) =
            coordinator.peer_roster(&link.token, 2).unwrap();
        PeerSnapshot {
            roster,
            saved_project: None,
            executor_rules: None,
            message_support: Vec::new(),
            workspace_voters,
            directory_authority: Some(authority),
        }
    };
    member.accept_upstream_roster(joined.roster).unwrap();
    let original = snapshot(&coordinator);
    let public_key = original.directory_authority.as_ref().unwrap().public_key;
    member
        .accept_upstream_snapshot(original, Instant::now())
        .unwrap();
    let mut tampered = snapshot(&coordinator);
    tampered.roster.revision += 1;
    tampered.roster.members[0].role = ServerRole::Relay;
    assert!(
        member
            .accept_upstream_snapshot(tampered, Instant::now())
            .is_err()
    );
    let mut unsigned = snapshot(&coordinator);
    unsigned.directory_authority = None;
    assert!(
        member
            .accept_upstream_snapshot(unsigned, Instant::now())
            .is_err()
    );

    drop(member);
    drop(coordinator);
    let member = Registry::open(member_dir.path()).unwrap();
    let coordinator = Registry::open(coordinator_dir.path()).unwrap();
    let restored = snapshot(&coordinator);
    assert_eq!(
        restored.directory_authority.as_ref().unwrap().public_key,
        public_key
    );
    member
        .accept_upstream_snapshot(restored, Instant::now())
        .unwrap();

    // Replacing the coordinator's durable key changes the signature authority
    // even if its TLS endpoint and roster remain the same.
    drop(coordinator);
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(coordinator_dir.path()).unwrap()).unwrap();
    disk["server_membership"]
        .as_object_mut()
        .unwrap()
        .remove("directory_signing_key");
    std::fs::write(coordinator_dir.path(), serde_json::to_vec(&disk).unwrap()).unwrap();
    let coordinator = Registry::open(coordinator_dir.path()).unwrap();
    let changed = snapshot(&coordinator);
    assert_ne!(
        changed.directory_authority.as_ref().unwrap().public_key,
        public_key
    );
    assert!(
        member
            .accept_upstream_snapshot(changed, Instant::now())
            .is_err()
    );
}

#[test]
fn directory_voters_are_attested_versioned_and_durable() {
    use acheflow_media_api::server_membership::{
        PeerSnapshot, ServerJoinRequest, ServerRole, SetDirectoryVoters,
    };
    use tokio::time::Instant;

    let (directory, coordinator, owner) = setup();
    let (peer_directory, peer, peer_owner) = setup();
    let local = coordinator.server_id();
    let remote = peer.server_id();
    let link = peer
        .prepare_upstream(&peer_owner, "https://coordinator.invalid".into(), NOW)
        .unwrap();
    let invite = coordinator
        .invite_server(&owner, ServerRole::Moderation, NOW)
        .unwrap();
    let joined = coordinator
        .join_server(
            ServerJoinRequest {
                code: invite.code,
                server_id: remote.clone(),
                name: "Moderation".into(),
            },
            Some(&link.token),
            NOW,
        )
        .unwrap();
    peer.accept_upstream_roster(joined.roster).unwrap();
    let save = |expected_revision, server_ids| {
        coordinator.set_directory_voters(
            &owner,
            SetDirectoryVoters {
                expected_revision,
                server_ids,
            },
            NOW,
        )
    };
    assert_eq!(save(0, vec![remote.clone()]).unwrap_err().status(), 409);
    coordinator
        .announce_message_support(
            &link.token,
            super::peer_messages::support(),
            None,
            peer.quorum_registration(&link.token).unwrap(),
            peer.quorum_agreement(&link.token).unwrap(),
            3,
        )
        .unwrap();
    assert_eq!(
        save(0, vec![local.clone(), local.clone()])
            .unwrap_err()
            .status(),
        400
    );
    let config = save(0, vec![local.clone(), remote.clone()]).unwrap();
    assert_eq!(config.revision, 1);
    assert_eq!(save(0, vec![local.clone()]).unwrap_err().status(), 409);
    assert_eq!(save(0, vec![remote.clone(), local]).unwrap(), config);
    let snapshot = |version| {
        let (roster, workspace_voters, authority) =
            coordinator.peer_roster(&link.token, version).unwrap();
        PeerSnapshot {
            roster,
            saved_project: None,
            executor_rules: None,
            message_support: Vec::new(),
            workspace_voters,
            directory_authority: Some(authority),
        }
    };
    let legacy = snapshot(2);
    assert!(legacy.roster.directory_voters.is_none());
    assert!(legacy.roster.quorum_agreement_keys.contains_key(&remote));
    peer.accept_upstream_snapshot(legacy, Instant::now())
        .unwrap();

    let mut tampered = snapshot(3);
    tampered.roster.directory_voters.as_mut().unwrap().revision += 1;
    assert!(
        peer.accept_upstream_snapshot(tampered, Instant::now())
            .is_err()
    );
    let signed = snapshot(3);
    assert!(signed.workspace_voters.is_empty());
    assert_eq!(signed.roster.directory_voters.as_ref(), Some(&config));
    peer.accept_upstream_snapshot(signed, Instant::now())
        .unwrap();
    assert!(
        peer.accept_upstream_snapshot(snapshot(2), Instant::now())
            .is_err()
    );
    coordinator.revoke_server(&owner, &remote, NOW).unwrap();

    drop(peer);
    drop(coordinator);
    let coordinator = Registry::open(directory.path()).unwrap();
    let peer = Registry::open(peer_directory.path()).unwrap();
    let roster = coordinator.server_roster(&owner, NOW).unwrap();
    assert!(!roster.members.iter().any(|member| member.id == remote));
    assert_eq!(roster.directory_voters.as_ref(), Some(&config));
    assert_eq!(
        peer.upstream().unwrap().roster.unwrap().directory_voters,
        Some(config)
    );
}

#[test]
fn server_membership_survives_restart_without_storing_bearer_secrets() {
    use acheflow_media_api::server_membership::{ServerJoinRequest, ServerRole};

    let (dir, registry, owner) = setup();
    let expired = registry
        .invite_server(&owner, ServerRole::Live, NOW)
        .unwrap();
    let id = "33".repeat(16);
    let join = |code: String| ServerJoinRequest {
        code,
        server_id: id.clone(),
        name: "Local live".into(),
    };
    assert_eq!(
        registry
            .join_server(join(expired.code), None, expired.expires_at_ms)
            .err()
            .unwrap()
            .status(),
        401
    );
    let invite = registry
        .invite_server(&owner, ServerRole::Live, NOW)
        .unwrap();
    let stored = std::fs::read_to_string(dir.path()).unwrap();
    assert!(!stored.contains(&invite.code));
    drop(registry);

    let registry = Registry::open(dir.path()).unwrap();
    let peer = registry.join_server(join(invite.code), None, NOW).unwrap();
    assert!(
        !std::fs::read_to_string(dir.path())
            .unwrap()
            .contains(&peer.token)
    );
    drop(registry);

    let registry = Registry::open(dir.path()).unwrap();
    assert_eq!(registry.peer_roster(&peer.token, 2).unwrap().0, peer.roster);
    registry.revoke_server(&owner, &id, NOW).unwrap();
    drop(registry);

    let registry = Registry::open(dir.path()).unwrap();
    assert_eq!(
        registry.peer_roster(&peer.token, 2).unwrap_err().status(),
        401
    );
    let roster = registry.server_roster(&owner, NOW).unwrap();
    assert_eq!(roster.revision, 2);
    assert!(roster.members.is_empty());
}

#[test]
fn named_invitation_survives_restart_and_labels_each_linked_device() {
    let (dir, registry, owner) = setup();
    let grants = permissions(&[P::StudioView]);
    for invalid in ["  ", "bad\nname", &"я".repeat(41)] {
        assert!(
            registry
                .participant_invite(&owner, grants.clone(), Some(invalid.into()), NOW)
                .is_err()
        );
    }
    let invite = registry
        .participant_invite(&owner, grants.clone(), Some("  Анна  ".into()), NOW)
        .unwrap();
    drop(registry);
    let registry = Registry::open(dir.path()).unwrap();
    let phone = registry
        .pair(&invite.code, "Phone", "phone", NOW)
        .unwrap()
        .session;
    assert_eq!(phone.user.name, "Анна");
    assert_eq!(phone.device.name, "Phone");
    let link = registry.link_invite(&phone, grants, NOW).unwrap();
    let laptop = registry
        .pair(&link.code, "Laptop", "laptop", NOW)
        .unwrap()
        .session;
    assert_eq!(laptop.user, phone.user);
    assert_eq!(laptop.device.name, "Laptop");
    let list = registry.devices(&owner, NOW).unwrap();
    assert_eq!(list.devices.len(), 2);
    for device in list.devices {
        assert_eq!(list.participant_names[&device.user_id], "Анна");
    }
}

#[test]
fn invitations_are_one_use_scoped_and_device_sessions_survive_restart() {
    let (dir, registry, owner) = setup();
    let invitation = registry
        .invite(&owner, permissions(&[P::StudioView]), NOW)
        .unwrap();
    let paired = registry
        .pair(&invitation.code, "Phone", "peer", NOW)
        .unwrap();
    let token = paired.token.unwrap();
    assert_eq!(
        paired.session.device.permissions,
        permissions(&[P::StudioView])
    );
    assert!(
        registry
            .pair(&invitation.code, "Replay", "peer", NOW)
            .is_err()
    );
    let identity = paired.session.server_id;
    drop(registry);
    let restarted = Registry::open(dir.path()).unwrap();
    let session = restarted.authenticate(&token, NOW + 1).unwrap();
    assert_eq!(session.server_id, identity);
    assert_eq!(session.device.name, "Phone");
    let saved = std::fs::read_to_string(dir.path()).unwrap();
    assert!(!saved.contains(&token));
    assert!(!saved.contains(&invitation.code));
}

#[test]
fn viewers_cannot_issue_invites_or_revoke_other_devices_and_revocation_is_durable() {
    let (dir, registry, owner) = setup();
    let invitation = registry
        .invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    let paired = registry
        .pair(&invitation.code, "Reader", "peer", NOW)
        .unwrap();
    assert!(
        registry
            .invite(&paired.session, permissions(&[P::AccessManage]), NOW)
            .is_err()
    );
    assert!(
        registry
            .revoke(&paired.session, &owner.device.id, NOW)
            .is_err()
    );
    registry
        .revoke(&owner, &paired.session.device.id, NOW)
        .unwrap();
    assert!(
        registry
            .authenticate(paired.token.as_ref().unwrap(), NOW)
            .is_none()
    );
    drop(registry);
    let restarted = Registry::open(dir.path()).unwrap();
    assert!(
        restarted
            .authenticate(paired.token.as_ref().unwrap(), NOW)
            .is_none()
    );
}

#[test]
fn delegated_admin_cannot_grant_rights_they_do_not_have_and_revocation_cancels_their_invites() {
    let (_dir, registry, owner) = setup();
    let grants = permissions(&[P::AccessManage, P::StudioView]);
    let code = registry.invite(&owner, grants.clone(), NOW).unwrap().code;
    let delegated = registry.pair(&code, "Limited admin", "peer", NOW).unwrap();
    assert!(
        registry
            .invite(&delegated.session, permissions(&[P::ExtensionsRun]), NOW)
            .is_err()
    );
    let next = registry
        .invite(&delegated.session, permissions(&[P::StudioView]), NOW)
        .unwrap();
    registry
        .revoke(&owner, &delegated.session.device.id, NOW)
        .unwrap();
    assert!(registry.pair(&next.code, "Reader", "peer", NOW).is_err());
}

#[test]
fn expired_invites_and_sessions_are_rejected_and_pairing_failures_are_bounded() {
    let (_dir, registry, owner) = setup();
    let invite = registry
        .invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    assert!(
        registry
            .pair(&invite.code, "Expired", "peer", invite.expires_at_ms)
            .is_err()
    );
    let invite = registry
        .invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    let paired = registry
        .pair(&invite.code, "Reader", "other-peer", NOW)
        .unwrap();
    assert!(
        registry
            .authenticate(
                paired.token.as_ref().unwrap(),
                paired.session.device.expires_at_ms
            )
            .is_none()
    );
    for _ in 0..10 {
        assert!(
            registry
                .pair("invalid", "Unknown", "bad-peer", NOW)
                .is_err()
        );
    }
    assert_eq!(
        registry
            .pair(&invite.code, "Limited", "bad-peer", NOW)
            .err()
            .unwrap()
            .status(),
        429
    );
}

#[test]
fn another_process_cannot_open_the_same_access_store_and_corruption_is_not_reset() {
    let (dir, registry, _owner) = setup();
    assert!(Registry::open(dir.path()).is_err());
    drop(registry);
    std::fs::write(dir.path(), b"invalid").unwrap();
    assert!(Registry::open(dir.path()).is_err());
    assert_eq!(std::fs::read(dir.path()).unwrap(), b"invalid");
}

#[test]
fn failed_save_neither_consumes_an_invitation_nor_issues_a_session() {
    let (dir, registry, owner) = setup();
    let invitation = registry
        .invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    // A nonempty directory makes atomic replacement fail without touching saved data.
    let link = registry
        .link_invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    let original = std::fs::read(dir.path()).unwrap();
    std::fs::remove_file(dir.path()).unwrap();
    std::fs::create_dir(dir.path()).unwrap();
    std::fs::write(dir.path().join("blocker"), b"fixture").unwrap();
    assert!(
        registry
            .pair(&invitation.code, "Reader", "peer", NOW)
            .is_err()
    );
    assert!(registry.pair(&link.code, "Linked", "peer", NOW).is_err());
    assert!(registry.profile(&owner, "Unsaved", NOW).is_err());
    assert_eq!(
        registry
            .authenticate(
                serde_json::from_slice::<serde_json::Value>(&original).unwrap()["owner_key"]
                    .as_str()
                    .unwrap(),
                NOW
            )
            .unwrap()
            .user
            .name,
        owner.user.name
    );
    std::fs::remove_dir_all(dir.path()).unwrap();
    std::fs::write(dir.path(), original).unwrap();
    assert!(registry.pair(&link.code, "Linked", "peer", NOW).is_ok());
    assert!(
        registry
            .pair(&invitation.code, "Reader", "peer", NOW)
            .is_ok()
    );
}

#[test]
fn linked_devices_share_identity_but_never_union_permissions() {
    let (_dir, registry, owner) = setup();
    let code = registry
        .link_invite(&owner, permissions(&[P::StudioView]), NOW)
        .unwrap();
    let phone = registry.pair(&code.code, "Phone", "phone", NOW).unwrap();
    assert_eq!(phone.session.user, owner.user);
    assert_eq!(phone.session.device.user_id, owner.user.id);
    assert_eq!(
        phone.session.device.permissions,
        permissions(&[P::StudioView])
    );
    assert!(registry.pair(&code.code, "Replay", "phone", NOW).is_err());
    assert!(
        registry
            .link_invite(&phone.session, permissions(&[P::AccessManage]), NOW)
            .is_err()
    );
    assert!(
        registry
            .invite(&phone.session, permissions(&[P::StudioView]), NOW)
            .is_err()
    );
    let code = registry
        .link_invite(&phone.session, permissions(&[P::StudioView]), NOW)
        .unwrap();
    let tablet = registry.pair(&code.code, "Tablet", "tablet", NOW).unwrap();
    assert_eq!(tablet.session.user.id, owner.user.id);
    let other = registry
        .invite(&owner, permissions(&[P::StudioView]), NOW)
        .unwrap();
    let other = registry.pair(&other.code, "Phone", "other", NOW).unwrap();
    assert_ne!(other.session.user.id, phone.session.user.id);
    assert_eq!(registry.my_devices(&phone.session, NOW).unwrap().len(), 2);
    assert_eq!(registry.my_devices(&other.session, NOW).unwrap().len(), 1);
    assert!(
        registry
            .revoke(&other.session, &phone.session.device.id, NOW)
            .is_err()
    );
    registry
        .revoke(&phone.session, &tablet.session.device.id, NOW)
        .unwrap();
    assert!(
        registry
            .authenticate(tablet.token.as_ref().unwrap(), NOW)
            .is_none()
    );
}

#[test]
fn linked_profile_is_durable_and_forged_identity_is_rejected() {
    let (dir, registry, owner) = setup();
    let code = registry
        .link_invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    let phone = registry.pair(&code.code, "Phone", "phone", NOW).unwrap();
    let renamed = registry.profile(&phone.session, " Alice ", NOW).unwrap();
    assert_eq!(renamed.user.name, "Alice");
    assert_eq!(renamed.device.name, "Phone");
    assert_eq!(
        registry.authenticate(&dir.owner(), NOW).unwrap().user,
        renamed.user
    );
    for name in ["", "\nAlice", &"x".repeat(81)] {
        assert!(registry.profile(&phone.session, name, NOW).is_err());
    }
    let mut forged = phone.session.clone();
    forged.user.id = "0".repeat(32);
    assert!(registry.profile(&forged, "Forged", NOW).is_err());
    assert!(
        registry
            .link_invite(&forged, permissions(&[P::ChatRead]), NOW)
            .is_err()
    );
    assert!(registry.my_devices(&forged, NOW).is_err());
    assert!(
        registry
            .revoke(&forged, &phone.session.device.id, NOW)
            .is_err()
    );
    drop(registry);
    let registry = Registry::open(dir.path()).unwrap();
    assert_eq!(
        registry
            .authenticate(phone.token.as_ref().unwrap(), NOW)
            .unwrap()
            .user,
        renamed.user
    );
}

#[test]
fn revoked_or_expired_issuer_cannot_link_another_device() {
    let (_dir, registry, owner) = setup();
    let phone = registry
        .pair(
            &registry
                .link_invite(&owner, permissions(&[P::StudioView]), NOW)
                .unwrap()
                .code,
            "Phone",
            "phone",
            NOW,
        )
        .unwrap();
    let code = registry
        .link_invite(&phone.session, permissions(&[P::StudioView]), NOW)
        .unwrap();
    registry
        .revoke(&owner, &phone.session.device.id, NOW)
        .unwrap();
    assert!(registry.pair(&code.code, "Late", "late", NOW).is_err());
    let code = registry
        .link_invite(&owner, permissions(&[P::StudioView]), NOW)
        .unwrap();
    assert!(
        registry
            .pair(&code.code, "Late", "late", NOW + 600_000)
            .is_err()
    );
}

#[test]
fn legacy_migration_preserves_tokens_without_guessing_user_ownership() {
    let (dir, registry, owner) = setup();
    let a = registry.pair(&dir.owner(), "Same name", "a", NOW).unwrap();
    let b = registry.pair(&dir.owner(), "Same name", "b", NOW).unwrap();
    let invitation = registry
        .invite(&owner, permissions(&[P::StudioView]), NOW)
        .unwrap();
    drop(registry);
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path()).unwrap()).unwrap();
    disk["version"] = 1.into();
    disk.as_object_mut().unwrap().remove("users");
    disk.as_object_mut().unwrap().remove("owner_user");
    for device in disk["devices"].as_array_mut().unwrap() {
        device["device"].as_object_mut().unwrap().remove("user_id");
    }
    for invite in disk["invitations"].as_array_mut().unwrap() {
        invite.as_object_mut().unwrap().remove("target_user");
    }
    std::fs::write(dir.path(), serde_json::to_vec(&disk).unwrap()).unwrap();
    let registry = Registry::open(dir.path()).unwrap();
    let root = registry.authenticate(&dir.owner(), NOW).unwrap();
    let a_session = registry
        .authenticate(a.token.as_ref().unwrap(), NOW)
        .unwrap();
    let b_session = registry
        .authenticate(b.token.as_ref().unwrap(), NOW)
        .unwrap();
    assert_ne!(a_session.user.id, b_session.user.id);
    assert_ne!(a_session.user.id, root.user.id);
    assert_eq!(a_session.device.id, a.session.device.id);
    assert_eq!(a_session.device.permissions, a.session.device.permissions);
    let c = registry.pair(&invitation.code, "Guest", "c", NOW).unwrap();
    assert_ne!(c.session.user.id, root.user.id);
    drop(registry);
    let registry = Registry::open(dir.path()).unwrap();
    assert_eq!(
        registry
            .authenticate(a.token.as_ref().unwrap(), NOW)
            .unwrap()
            .user,
        a_session.user
    );
    drop(registry);
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path()).unwrap()).unwrap();
    disk["devices"][0]["device"]["user_id"] = "missing".into();
    let bytes = serde_json::to_vec(&disk).unwrap();
    std::fs::write(dir.path(), &bytes).unwrap();
    assert!(Registry::open(dir.path()).is_err());
    assert_eq!(std::fs::read(dir.path()).unwrap(), bytes);
}

#[test]
fn own_session_revocation_does_not_require_or_inherit_its_grants() {
    let (dir, registry, owner) = setup();
    let admin = registry
        .pair(&dir.owner(), "Own desktop", "desktop", NOW)
        .unwrap();
    let link = registry
        .link_invite(&owner, permissions(&[P::StudioView]), NOW)
        .unwrap();
    let phone = registry
        .pair(&link.code, "Own phone", "phone", NOW)
        .unwrap();
    registry
        .revoke(&phone.session, &admin.session.device.id, NOW)
        .unwrap();
    assert!(
        registry
            .authenticate(admin.token.as_ref().unwrap(), NOW)
            .is_none()
    );
    assert_eq!(
        registry
            .authenticate(phone.token.as_ref().unwrap(), NOW)
            .unwrap()
            .device
            .permissions,
        permissions(&[P::StudioView])
    );
    assert!(registry.revoke(&phone.session, "owner", NOW).is_err());
}

#[test]
fn upload_permission_migration_preserves_admin_roles_without_expanding_install_only_devices() {
    let (directory, registry, owner) = setup();
    let admin = registry
        .invite(
            &owner,
            permissions(&[P::AccessManage, P::ExtensionsInstall]),
            NOW,
        )
        .unwrap();
    let admin = registry
        .pair(&admin.code, "Administrator", "fixture", NOW)
        .unwrap();
    let installer = registry
        .invite(&owner, permissions(&[P::ExtensionsInstall]), NOW)
        .unwrap();
    let installer = registry
        .pair(&installer.code, "Installer", "fixture", NOW)
        .unwrap();
    drop(registry);
    let path = directory.path();
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    disk["version"] = 2.into();
    std::fs::write(&path, serde_json::to_vec(&disk).unwrap()).unwrap();
    let restored = Registry::open(path).unwrap();
    assert!(
        restored
            .authenticate(admin.token.as_deref().unwrap(), NOW + 1)
            .unwrap()
            .device
            .permissions
            .contains(&P::ExtensionsUpload)
    );
    assert!(
        !restored
            .authenticate(installer.token.as_deref().unwrap(), NOW + 1)
            .unwrap()
            .device
            .permissions
            .contains(&P::ExtensionsUpload)
    );
}

#[test]
fn mode_migration_keeps_chat_only_and_relay_only_access_separate() {
    let (directory, registry, owner) = setup();
    let chat = registry
        .invite(&owner, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    let chat = registry.pair(&chat.code, "Reader", "fixture", NOW).unwrap();
    let relay = registry
        .invite(&owner, permissions(&[P::RelayManage]), NOW)
        .unwrap();
    drop(registry);
    let path = directory.path();
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    disk["version"] = 4.into();
    std::fs::write(&path, serde_json::to_vec(&disk).unwrap()).unwrap();
    let registry = Registry::open(path).unwrap();
    let reader = registry
        .authenticate(chat.token.as_deref().unwrap(), NOW)
        .unwrap();
    assert_eq!(
        reader.device.permissions,
        permissions(&[P::ChatRead, P::LiveMode, P::ModerationMode])
    );
    let operator = registry.pair(&relay.code, "Relay", "fixture", NOW).unwrap();
    assert_eq!(
        operator.session.device.permissions,
        permissions(&[P::RelayManage, P::RelayMode])
    );
    assert!(
        registry
            .link_invite(&reader, permissions(&[P::RelayMode]), NOW)
            .is_err()
    );
}

#[test]
fn legacy_devices_and_invites_keep_equivalent_rights_once() {
    let (directory, registry, owner) = setup();
    let legacy = permissions(&[P::StudioView, P::MediaManage, P::AccessManage]);
    let first = registry.invite(&owner, legacy.clone(), NOW).unwrap();
    let old_device = registry
        .pair(&first.code, "Old device", "fixture", NOW)
        .unwrap();
    let pending = registry
        .link_invite(&old_device.session, legacy.clone(), NOW)
        .unwrap();
    drop(registry);
    let path = directory.path();
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    disk["version"] = 3.into();
    std::fs::write(&path, serde_json::to_vec(&disk).unwrap()).unwrap();
    let registry = Registry::open(path.clone()).unwrap();
    let expected = legacy
        .iter()
        .copied()
        .chain(P::MODES)
        .chain([
            P::RelayManage,
            P::AudioMonitor,
            P::ServerConfigure,
            P::ServerLogsRead,
        ])
        .collect::<BTreeSet<_>>();
    assert_eq!(
        registry
            .authenticate(old_device.token.as_deref().unwrap(), NOW)
            .unwrap()
            .device
            .permissions,
        expected
    );
    let linked = registry
        .pair(&pending.code, "Linked device", "fixture", NOW)
        .unwrap();
    assert_eq!(linked.session.device.permissions, expected);
    let current = registry.authenticate(&directory.owner(), NOW).unwrap();
    let fresh = registry.invite(&current, legacy.clone(), NOW).unwrap();
    let fresh = registry
        .pair(&fresh.code, "New device", "fixture", NOW)
        .unwrap();
    drop(registry);
    assert_eq!(
        Registry::open(path)
            .unwrap()
            .authenticate(fresh.token.as_deref().unwrap(), NOW)
            .unwrap()
            .device
            .permissions,
        legacy
    );
}
