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
fn incompatible_access_stores_are_left_intact() {
    let (dir, registry, _) = setup();
    drop(registry);
    let mut disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path()).unwrap()).unwrap();
    for version in 1..=7 {
        disk["version"] = version.into();
        let bytes = serde_json::to_vec(&disk).unwrap();
        std::fs::write(dir.path(), &bytes).unwrap();
        assert!(Registry::open(dir.path()).is_err());
        assert_eq!(std::fs::read(dir.path()).unwrap(), bytes);
    }
}

#[test]
fn user_grants_and_per_registration_limits_survive_restart_and_removal() {
    use acheflow_media_api::access::{Ceiling, DeviceLimits, PermissionRegistry};
    let (dir, registry, owner) = setup();
    let mut user = PermissionRegistry::default()
        .split(" Alice ".into(), permissions(&[P::ChatRead, P::ChatSend]));
    let id = registry.save_user(&owner, None, user.clone(), NOW).unwrap();
    assert_eq!(
        registry.directory(&owner, NOW).unwrap().users[&id].name,
        "Alice"
    );
    let pair = |name: &str| {
        let invite = registry.user_invite(&owner, id.clone(), NOW).unwrap();
        registry.pair(&invite.code, name, name, NOW).unwrap()
    };
    let a = pair("Laptop");
    let b = pair("Phone");
    assert_ne!(a.session.device.id, b.session.device.id);
    assert_eq!(a.session.user, b.session.user);
    assert!(
        registry
            .remove_user(&owner, owner.user.id.clone(), NOW)
            .is_err()
    );
    assert!(
        registry
            .save_user(&a.session, None, user.clone(), NOW)
            .is_err()
    );
    let limits = DeviceLimits {
        ceiling: Ceiling::Only(permissions(&[P::ChatRead, P::ChatSend, P::ServerConfigure])),
        exclusions: permissions(&[P::ChatSend]),
    };
    registry
        .limits(&owner, &b.session.device.id, limits.clone(), NOW)
        .unwrap();
    let pending = registry.user_invite(&owner, id.clone(), NOW).unwrap();
    user.server.grants.insert(P::LiveMode);
    user.name = "New name".into();
    registry
        .save_user(&owner, Some(id.clone()), user.clone(), NOW)
        .unwrap();
    assert!(registry.pair(&pending.code, "Other", "peer", NOW).is_err());
    drop(registry);
    let registry = Registry::open(dir.path()).unwrap();
    let current = |token: &Option<String>| registry.authenticate(token.as_ref().unwrap(), NOW);
    assert_eq!(
        current(&a.token).unwrap().device.permissions,
        permissions(&[P::ChatRead, P::ChatSend, P::LiveMode])
    );
    assert_eq!(
        current(&b.token).unwrap().device.permissions,
        permissions(&[P::ChatRead])
    );
    assert_eq!(current(&b.token).unwrap().user.name, user.name);
    let pending = registry
        .link_invite(&a.session, permissions(&[P::ChatRead]), NOW)
        .unwrap();
    let other = registry.user_invite(&owner, id.clone(), NOW).unwrap();
    assert_eq!(
        registry.remove_user(&owner, id.clone(), NOW).unwrap().len(),
        2
    );
    assert!(current(&a.token).is_none() && current(&b.token).is_none());
    for code in [pending.code, other.code] {
        assert!(registry.pair(&code, "Again", "peer", NOW).is_err())
    }
    assert_ne!(registry.save_user(&owner, None, user, NOW).unwrap(), id);
    drop(registry);
    assert!(
        Registry::open(dir.path())
            .unwrap()
            .authenticate(a.token.as_ref().unwrap(), NOW)
            .is_none()
    );
}

#[test]
fn restricted_manager_cannot_restore_own_rights_or_manage_more_powerful_users() {
    use acheflow_media_api::access::{Ceiling, DeviceLimits, PermissionRegistry};
    let (_dir, registry, owner) = setup();
    let rights = permissions(&[P::AccessManage, P::StudioView]);
    let code = registry.invite(&owner, rights.clone(), NOW).unwrap().code;
    let manager = registry
        .pair(&code, "Manager", "peer", NOW)
        .unwrap()
        .session;
    let target =
        PermissionRegistry::default().split("Viewer".into(), permissions(&[P::StudioView]));
    let user = registry
        .save_user(&manager, None, target.clone(), NOW)
        .unwrap();
    let pending = registry.user_invite(&manager, user.clone(), NOW).unwrap();
    let mut limits = DeviceLimits {
        ceiling: Ceiling::Unrestricted,
        exclusions: permissions(&[P::StudioView]),
    };
    registry
        .limits(&owner, &manager.device.id, limits.clone(), NOW)
        .unwrap();
    limits.exclusions.clear();
    assert!(
        registry
            .limits(&manager, &manager.device.id, limits.clone(), NOW)
            .is_err()
    );
    assert!(
        registry
            .save_user(
                &manager,
                Some(user.clone()),
                PermissionRegistry::default().split("Other".into(), Default::default()),
                NOW
            )
            .is_err()
    );
    assert!(registry.remove_user(&manager, user.clone(), NOW).is_err());
    assert!(registry.user_invite(&manager, user, NOW).is_err());
    registry
        .limits(&owner, &manager.device.id, limits, NOW)
        .unwrap();
    assert!(
        registry
            .pair(&pending.code, "Expired", "peer", NOW)
            .is_err()
    );
}

#[test]
fn registered_permissions_require_explicit_grants_and_matching_scope_after_restart() {
    use acheflow_media_api::access::{PermissionRegistry, RoleChange, Scope};
    let (dir, registry, owner) = setup();
    for bad in ["foo", "foo:", "a:b:c", "A:b", "foo:.test", "a:b ", "a.b:c"] {
        assert!(P::parse(bad).is_none());
    }
    let custom = P::parse("review:inspect").unwrap();
    let definition = ("review".into(), custom, Scope::Project);
    assert!(
        registry
            .register_permissions(vec![("other".into(), custom, Scope::Project)])
            .is_err()
    );
    assert!(
        registry
            .register_permissions(vec![definition.clone(), definition.clone()])
            .is_err()
    );
    registry
        .register_permissions(vec![definition.clone()])
        .unwrap();
    let update = RoleChange::OwnerPermission {
        permission: custom,
        grant: true,
    };
    assert!(
        !registry
            .current(&owner, NOW)
            .unwrap()
            .device
            .permissions
            .contains(&custom)
    );
    let mut user = PermissionRegistry::default().split("Reader".into(), Default::default());
    user.projects
        .get_mut(&PermissionRegistry::studio())
        .unwrap()
        .grants
        .insert(custom);
    assert!(registry.save_user(&owner, None, user.clone(), NOW).is_err());
    registry.change_role(&owner, update.clone(), NOW).unwrap();
    let mut wrong = user.clone();
    wrong.server.grants.insert(custom);
    assert!(registry.save_user(&owner, None, wrong, NOW).is_err());
    let id = registry.save_user(&owner, None, user, NOW).unwrap();
    let code = registry.user_invite(&owner, id, NOW).unwrap().code;
    let reader = registry.pair(&code, "Tablet", "peer", NOW).unwrap().session;
    assert_eq!(reader.device.permissions, permissions(&[custom]));
    assert!(registry.change_role(&reader, update, NOW).is_err());
    drop(registry);
    let registry = Registry::open(dir.path()).unwrap();
    assert!(
        registry
            .current(&reader, NOW)
            .unwrap()
            .device
            .permissions
            .is_empty()
    );
    assert!(
        registry
            .register_permissions(vec![("review".into(), custom, Scope::Server)])
            .is_err()
    );
    registry.register_permissions(vec![definition]).unwrap();
    assert_eq!(registry.current(&reader, NOW).unwrap(), reader);
}

#[test]
fn scoped_roles_are_live_template_copies_and_denials_precede_device_limits() {
    use acheflow_media_api::access::{
        AccessRole, Ceiling, DeviceLimits, PermissionRegistry, RoleChange, Scope,
    };
    let (dir, registry, owner) = setup();
    let change = |op| registry.change_role(&owner, op, NOW).unwrap();
    let first = change(RoleChange::Copy {
        template: "viewer".into(),
        name: "Reader".into(),
    });
    let role = AccessRole {
        name: "Chat".into(),
        scope: Scope::Project,
        template: false,
        grants: permissions(&[P::ChatRead, P::ChatSend]),
    };
    let second = change(RoleChange::Save {
        id: None,
        role: role.clone(),
    });
    change(RoleChange::Save {
        id: Some("viewer".into()),
        role: AccessRole {
            template: true,
            grants: Default::default(),
            ..role.clone()
        },
    });
    let mut user = PermissionRegistry::default()
        .split("Member".into(), permissions(&[P::ChatSend, P::LiveMode]));
    for invalid in ["viewer", &first, "missing"] {
        user.server.roles = [invalid.to_owned()].into();
        assert!(registry.save_user(&owner, None, user.clone(), NOW).is_err());
    }
    user.server.roles.clear();
    let project = user
        .projects
        .get_mut(&PermissionRegistry::studio())
        .unwrap();
    project.roles = [first.clone(), second.clone()].into();
    project.denials.insert(P::ChatSend);
    let id = registry.save_user(&owner, None, user.clone(), NOW).unwrap();
    let pair = |name| {
        let code = registry.user_invite(&owner, id.clone(), NOW).unwrap().code;
        registry.pair(&code, name, name, NOW).unwrap().session
    };
    let a = pair("Laptop");
    let b = pair("Phone");
    registry
        .limits(
            &owner,
            &b.device.id,
            DeviceLimits {
                ceiling: Ceiling::Only(permissions(&[P::ChatSend, P::ChatRead])),
                exclusions: permissions(&[P::ChatRead]),
            },
            NOW,
        )
        .unwrap();
    let rights = |session| registry.current(session, NOW).unwrap().device.permissions;
    assert_eq!(
        rights(&a),
        permissions(&[P::LiveMode, P::StudioView, P::InteractiveView, P::ChatRead])
    );
    assert!(rights(&b).is_empty());
    let pending = registry.user_invite(&owner, id.clone(), NOW).unwrap();
    change(RoleChange::Remove { id: first.clone() });
    assert!(registry.pair(&pending.code, "Other", "peer", NOW).is_err());
    assert_eq!(rights(&a), permissions(&[P::LiveMode, P::ChatRead]));
    user.projects
        .get_mut(&PermissionRegistry::studio())
        .unwrap()
        .roles
        .remove(&first);
    user.projects
        .get_mut(&PermissionRegistry::studio())
        .unwrap()
        .denials
        .clear();
    registry
        .save_user(&owner, Some(id.clone()), user, NOW)
        .unwrap();
    assert_eq!(rights(&b), permissions(&[P::ChatSend]));
    change(RoleChange::Save {
        id: Some(second),
        role: AccessRole {
            grants: Default::default(),
            ..role
        },
    });
    assert_eq!(rights(&a), permissions(&[P::LiveMode, P::ChatSend]));
    drop(registry);
    let registry = Registry::open(dir.path()).unwrap();
    assert_eq!(
        registry.current(&a, NOW).unwrap().device.permissions,
        permissions(&[P::LiveMode, P::ChatSend])
    );
}

#[test]
fn shared_role_cannot_delegate_an_active_grant_to_another_project_and_audit_is_atomic() {
    use acheflow_media_api::{
        access::{AccessRole, Assignment, PermissionRegistry, RoleChange, Scope},
        server_workspace::ProjectId,
    };
    let (dir, registry, owner) = setup();
    let other = ProjectId::new();
    let permissions_registry = PermissionRegistry::default();
    let mut admin = permissions_registry.split(
        "Manager".into(),
        permissions(&[P::AccessManage, P::StudioView, P::ScenesManage]),
    );
    admin.projects.insert(
        other.clone(),
        Assignment {
            grants: permissions(&[P::StudioView]),
            ..Default::default()
        },
    );
    let admin_id = registry.save_user(&owner, None, admin, NOW).unwrap();
    let invite = registry.user_invite(&owner, admin_id, NOW).unwrap();
    let admin = registry
        .pair(&invite.code, "Manager", "peer", NOW)
        .unwrap()
        .session;
    let mut role = AccessRole {
        name: "Shared".into(),
        scope: Scope::Project,
        template: false,
        grants: permissions(&[P::StudioView]),
    };
    let id = registry
        .change_role(
            &admin,
            RoleChange::Save {
                id: None,
                role: role.clone(),
            },
            NOW,
        )
        .unwrap();
    let mut member = permissions_registry.split("Member".into(), Default::default());
    for project in [owner.project_id.clone(), other.clone()] {
        member
            .projects
            .entry(project)
            .or_default()
            .roles
            .insert(id.clone());
    }
    let uid = registry.save_user(&admin, None, member, NOW).unwrap();
    let before = registry.directory(&owner, NOW).unwrap().audit;
    assert!(before.iter().any(|e| e.actor == admin.user.id
        && e.action == "access.add"
        && e.target == format!("{uid}/{other}/role/{id}")));
    role.grants.insert(P::ScenesManage);
    assert_eq!(
        registry
            .change_role(
                &admin,
                RoleChange::Save {
                    id: Some(id.clone()),
                    role
                },
                NOW
            )
            .unwrap_err()
            .status(),
        403
    );
    drop(registry);
    let reopened = Registry::open(dir.path())
        .unwrap()
        .directory(&owner, NOW)
        .unwrap();
    assert_eq!(reopened.audit, before);
    assert_eq!(reopened.roles[&id].grants, permissions(&[P::StudioView]));
}

#[test]
fn typed_projects_survive_restart_component_loss_device_limits_and_deletion() {
    use acheflow_media_api::{
        access::{Assignment, Ceiling, DeviceLimits, UserAccess},
        projects::{ProjectAction::*, ProjectTypes},
        server::{LIVE, MODERATION, RELAY},
    };
    use serde_json::json;
    let (dir, r, owner) = setup();
    let types = ProjectTypes::default();
    let services = crate::services::ServicesState::default().report();
    let run = |a| r.projects(&owner, NOW, a, &types, &services).unwrap();
    let create = |id: &str| {
        run(Create {
            name: id.into(),
            type_id: id.into(),
            owner: None,
        })
        .projects
        .remove(0)
        .project_id
    };
    let live = create(LIVE);
    let relay = create(RELAY);
    let open = |id| Open { project_id: id };
    let mut w = run(open(live.clone())).workspace.unwrap();
    w.horizontal.fps = 60;
    w.project.settings = json!({"preview":true});
    run(Save {
        workspace: Box::new(w),
    });
    let mut w = run(open(relay.clone())).workspace.unwrap();
    w.project.settings = json!({"input":"srt"});
    w.project.data = json!({"outputs":[{"destination":"rtmp://example.test/live"}]});
    run(Save {
        workspace: Box::new(w.clone()),
    });
    assert!(
        r.projects(
            &owner,
            NOW,
            Save {
                workspace: Box::new(w)
            },
            &types,
            &services
        )
        .is_err()
    );
    let member = r
        .save_user(
            &owner,
            None,
            UserAccess {
                name: "Viewer".into(),
                server: Default::default(),
                projects: [(
                    live.clone(),
                    Assignment {
                        grants: [P::StudioView].into(),
                        ..Default::default()
                    },
                )]
                .into(),
            },
            NOW,
        )
        .unwrap();
    let code = r.user_invite(&owner, member, NOW).unwrap();
    let viewer = r.pair(&code.code, "Tablet", "local", NOW).unwrap().session;
    let copy = run(Copy {
        project_id: live.clone(),
        name: "Backup".into(),
    })
    .projects
    .remove(0);
    assert_ne!(copy.project_id, live);
    assert_eq!(
        run(open(copy.project_id.clone()))
            .workspace
            .unwrap()
            .horizontal
            .fps,
        60
    );
    drop(r);
    let r = Registry::open(dir.path()).unwrap();
    let run = |a| r.projects(&owner, NOW, a, &types, &services).unwrap();
    assert_eq!(
        r.projects(&viewer, NOW, List, &types, &services)
            .unwrap()
            .projects
            .len(),
        1
    );
    assert!(
        r.projects(&viewer, NOW, open(relay.clone()), &types, &services)
            .is_err()
    );
    let view = r
        .projects(&viewer, NOW, open(live.clone()), &types, &services)
        .unwrap();
    assert!(!view.projects[0].moderation);
    assert_eq!(view.workspace.unwrap().project.settings, json!({}));
    r.limits(
        &owner,
        &viewer.device.id,
        DeviceLimits {
            ceiling: Ceiling::Only(Default::default()),
            exclusions: Default::default(),
        },
        NOW,
    )
    .unwrap();
    assert!(
        r.projects(&viewer, NOW, open(live.clone()), &types, &services)
            .is_err()
    );
    let reduced = services
        .iter()
        .filter(|s| s.id != RELAY && s.id != MODERATION)
        .cloned()
        .collect::<Vec<_>>();
    let blocked = r
        .projects(&owner, NOW, open(relay.clone()), &types, &reduced)
        .unwrap();
    assert!(
        blocked.workspace.is_none() && blocked.projects[0].availability.blockers[0].contains(RELAY)
    );
    let available = r
        .projects(&owner, NOW, open(live.clone()), &types, &reduced)
        .unwrap();
    assert!(available.workspace.is_some() && !available.projects[0].moderation);
    let restored = run(open(relay)).workspace.unwrap();
    assert_eq!(restored.project.settings, json!({"input":"srt"}));
    assert_eq!(
        restored.project.data["outputs"][0]["destination"],
        "rtmp://example.test/live"
    );
    run(Delete {
        project_id: copy.project_id.clone(),
        revision: copy.revision,
    });
    assert!(
        r.projects(&owner, NOW, open(copy.project_id), &types, &services)
            .is_err()
    );
    assert_eq!(
        run(open(live)).workspace.unwrap().project.settings,
        json!({"preview":true})
    );
    assert_eq!(run(List).projects.len(), 2);
}

#[tokio::test]
async fn contribution_lifecycle_with_independent_wasm_guests() {
    use crate::{
        access::Access,
        extension_registry::Installed,
        workspace_extensions::{configure, set_extension},
    };
    use acheflow_media_api::access::{RoleChange, Scope};
    use axum::{Json, extract::State};
    use serde_json::json;
    let dir = Directory::new();
    let (host, mut w) = crate::control::tests::host();
    let schema = json!({"version":2,"defaults":{"label":"notes"}});
    let project = json!({"kind":"project_type","settings":schema,"data":{"version":1,"defaults":{"count":0}},"optional":["library:index"]});
    let provider = json!({"id":"library","name":"Library","api_version":2,"version":"1.0.0","module":"domain.wasm",
    "contributions":[
    {"id":"library:book","schema_version":1,"spec":project},
    {"id":"library:article","schema_version":1,"spec":project},
    {"id":"library:index","schema_version":1,"spec":{"kind":"capability"}},
    {"id":"library:admin","schema_version":1,"spec":{"kind":"permission","scope":"server"}},
    {"id":"library:read","schema_version":1,"spec":{"kind":"permission","scope":"project"}},
    {"id":"library:reader","schema_version":1,"spec":{"kind":"role","scope":"project","name":"Reader","grants":["library:read"]}}
    ]});
    let mut extra = json!({"id":"notes","name":"Notes","api_version":2,"version":"2.0.0","module":"audience.wasm",
    "dependencies":{"requires":{"project":{"target":{"package":"library","release":"^1"}}}},
    "entries":[{"id":"notes:list","point":"section","label":"Notes","schema_version":1},{"id":"notes:add","point":"command","label":"Add","schema_version":1}],
    "contributions":[
    {"id":"notes:options","schema_version":1,"spec":{"kind":"settings","target":"library:book","schema":schema}},
    {"id":"notes:write","schema_version":1,"spec":{"kind":"permission","scope":"project"}},
    {"id":"notes:create","schema_version":1,"spec":{"kind":"entry","target":"library:book","surface":"action","entry":"notes:add","permissions":["notes:write"]}}
    ]});
    for (surface, target) in [
        ("view", "library:book"),
        ("panel", "acheflow:live"),
        ("tab", "acheflow:relay"),
    ] {
        extra["contributions"].as_array_mut().unwrap().push(json!({"id":format!("notes:{surface}"),"schema_version":1,"spec":{"kind":"entry","target":target,"surface":surface,"entry":"notes:list"}}));
    }
    for (manifest, module) in [
        (
            provider,
            include_bytes!("../../tests/fixtures/domain.wasm").as_slice(),
        ),
        (
            extra,
            include_bytes!("../../tests/fixtures/audience.wasm").as_slice(),
        ),
    ] {
        let id = manifest["id"].as_str().unwrap().to_string();
        host.installed.write().unwrap().insert(
            id.clone(),
            Installed {
                manifest: serde_json::from_value(manifest).unwrap(),
                module: module.to_vec(),
            },
        );
        w.extensions.entry(id).or_default().enabled = true;
    }
    let access = Access::open(dir.path(), host.clone()).unwrap();
    let owner = || access.registry.authenticate(&dir.owner(), NOW).unwrap();
    let directory = || access.registry.directory(&owner(), NOW).unwrap();
    let read = P::parse("library:read").unwrap();
    assert_eq!(directory().permissions.scope(&read), None);
    let types = host.runtime.services.project_types();
    assert_eq!(
        types
            .descriptors()
            .filter(|d| d.id.starts_with("library:"))
            .count(),
        2
    );
    let mut data = types
        .descriptors()
        .find(|d| d.id == "library:book")
        .unwrap()
        .defaults
        .clone();
    assert!(types.check(&data, &[]).blockers.is_empty());
    w.project = data.clone();
    w.project.data = json!({"count":7});
    host.runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .project = w.project.clone();
    data.settings = json!({"label":false});
    assert!(!types.check(&data, &[]).blockers.is_empty());
    assert!(
        host.runtime
            .services
            .report()
            .iter()
            .any(|s| s.id == "library:index" && !s.ready())
    );
    w.extensions
        .get_mut("notes")
        .unwrap()
        .config
        .insert("notes:options".into(), r#"{"label":"saved"}"#.into());
    let _ = configure(State(host.clone()), Json(w.clone()))
        .await
        .unwrap();
    let snapshot = || host.contributions.lock().unwrap().snapshot(&owner());
    let rows = snapshot();
    let token = host.services.lock().unwrap().instances["notes"].clone();
    let action = acheflow_media_api::control::ControlAction::InvokeEntry {
        id: "notes".into(),
        instance_id: token.clone(),
        call: acheflow_extension_api::registration::Invocation {
            id: "notes:add".into(),
            schema_version: 1,
            value: "".into(),
        },
    };
    assert!(!host.permits_entry(&action, Some(&owner())));
    assert!(!host.permits_entry(&action, None));
    let write = P::parse("notes:write").unwrap();
    access
        .registry
        .change_role(
            &owner(),
            RoleChange::OwnerPermission {
                permission: write,
                grant: true,
            },
            NOW,
        )
        .unwrap();
    assert!(host.permits_entry(&action, Some(&owner())));
    let mut limited = owner();
    limited.device.permissions = [write].into();
    assert!(!super::Principal(limited).command(&action));
    assert_eq!(
        rows["contributions"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["owner"] == "notes" && r["active"] == true)
            .count(),
        6
    );
    assert_eq!(directory().permissions.scope(&read), Some(Scope::Project));
    assert_eq!(
        directory()
            .permissions
            .scope(&P::parse("library:admin").unwrap()),
        Some(Scope::Server)
    );
    assert!(directory().roles["library:reader"].template);
    assert!(!owner().device.permissions.contains(&read));
    access
        .registry
        .change_role(
            &owner(),
            RoleChange::OwnerPermission {
                permission: read,
                grant: true,
            },
            NOW,
        )
        .unwrap();
    assert!(owner().device.permissions.contains(&read));
    let copy = access
        .registry
        .change_role(
            &owner(),
            RoleChange::Copy {
                template: "library:reader".into(),
                name: "Book club".into(),
            },
            NOW,
        )
        .unwrap();
    assert!(!directory().roles[&copy].template);
    let mut invalid = host.extension("library").unwrap().manifest;
    invalid.contributions[4].spec = acheflow_extension_api::contributions::Spec::Permission {
        scope: acheflow_extension_api::contributions::Scope::Server,
    };
    invalid.contributions.pop();
    assert!(host.check_install(&invalid).is_err());
    assert!(
        set_extension(&host, &w.id, "library", false, None)
            .await
            .is_err()
    );
    for id in ["notes", "library"] {
        set_extension(&host, &w.id, id, false, None).await.unwrap();
    }
    assert!(!owner().device.permissions.contains(&read));
    assert!(!directory().roles.contains_key("library:reader"));
    assert!(directory().roles[&copy].grants.contains(&read));
    assert!(host.services.lock().unwrap().instances.is_empty());
    let saved = host.installed.write().unwrap().remove("library").unwrap();
    host.refresh_catalog().unwrap();
    assert!(
        !host
            .runtime
            .services
            .project_types()
            .descriptors()
            .any(|d| d.id == "library:book")
    );
    host.installed
        .write()
        .unwrap()
        .insert("library".into(), saved);
    host.refresh_catalog().unwrap();
    for id in ["library", "notes"] {
        set_extension(&host, &w.id, id, true, None).await.unwrap();
    }
    assert!(owner().device.permissions.contains(&read));
    assert_eq!(
        host.runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .extensions["notes"]
            .config,
        w.extensions["notes"].config
    );
    assert_eq!(
        host.runtime
            .workspace
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .project,
        w.project
    );
    host.withdraw("notes", &token);
    assert!(owner().device.permissions.contains(&write));
    assert!(!host.permits_entry(&action, Some(&owner())));
    crate::workspace_extensions::suspend(&host).await;
    assert!(!owner().device.permissions.contains(&read));
}

#[test]
fn linked_subjects_require_both_memberships_and_cannot_replay_a_retired_grant() {
    use super::registry::links::Link;
    use acheflow_media_api::access::PermissionRegistry;
    let (_source_dir, source, owner) = setup();
    let (dir, target, admin) = setup();
    let invitation = source
        .invite(&owner, permissions(&[P::StudioView, P::ChatRead]), NOW)
        .unwrap();
    let token = source
        .pair(&invitation.code, "Viewer", "viewer", NOW)
        .unwrap()
        .token
        .unwrap();
    let actor = source.authenticate(&token, NOW).unwrap();
    let epoch = source.attest(&actor, NOW).unwrap();
    let local = PermissionRegistry::default().split("Viewer".into(), permissions(&[P::StudioView]));
    let id = target.save_user(&admin, None, local.clone(), NOW).unwrap();
    let link = Link {
        server_id: actor.server_id.clone(),
        user_id: actor.user.id.clone(),
        project_id: actor.project_id.clone(),
        local_user: Some(id.clone()),
    };
    assert!(target.project_peer(&actor, NOW).is_none());
    target.link(&admin, link.clone(), NOW).unwrap();
    drop(target);
    let target = Registry::open(dir.path()).unwrap();
    let projected = target.project_peer(&actor, NOW).unwrap();
    assert_eq!(projected.device.permissions, permissions(&[P::StudioView]));
    assert_eq!(projected.device.id, actor.device.id);
    let mut other = actor.clone();
    other.server_id = admin.server_id.clone();
    assert!(target.project_peer(&other, NOW).is_none());
    let mut gone = local.clone();
    gone.projects.clear();
    target
        .save_user(&admin, Some(id.clone()), gone, NOW)
        .unwrap();
    target.save_user(&admin, Some(id), local, NOW).unwrap();
    assert!(target.project_peer(&actor, NOW).is_none());
    let user = source.directory(&owner, NOW).unwrap().users[&actor.user.id].clone();
    let mut removed = user.clone();
    removed.projects.clear();
    source
        .save_user(&owner, Some(actor.user.id.clone()), removed, NOW)
        .unwrap();
    assert!(source.attest(&actor, NOW).is_none());
    source
        .save_user(&owner, Some(actor.user.id.clone()), user, NOW)
        .unwrap();
    assert_ne!(source.attest(&actor, NOW).unwrap(), epoch);
}
