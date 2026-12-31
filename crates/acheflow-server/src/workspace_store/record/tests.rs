use super::*;
use crate::workspace_store::{Store, tests::Directory};
use acheflow_extension_api::client_execution::Capability;
use acheflow_media_api::workspace::Orientation;
use std::fs;

const SERVER: &str = "fixture-server";

fn fixture(id: &str) -> Workspace {
    let grant = CapabilityGrant {
        provider: "sample".into(),
        account_id: "account".into(),
        channel_id: "channel".into(),
        capabilities: [Capability::ChatRead].into(),
    };
    let mut w = Workspace {
        id: id.into(),
        edit_revision: 7,
        callback_proxy_url: "https://callbacks.example".into(),
        extensions: [("sample".into(), ExtensionSettings::default())].into(),
        server_integrations: [(
            "sample".into(),
            ServerIntegration {
                account_id: grant.account_id.clone(),
                channel_id: grant.channel_id.clone(),
                ..Default::default()
            },
        )]
        .into(),
        client_capabilities: vec![grant.clone()],
        executor_rules: SharedExecutorRules::Restricted {
            grants: vec![grant],
        },
        ..Default::default()
    };
    w.add_source();
    let scene = w.add_scene(Orientation::Horizontal);
    w.add_layer(scene, w.sources[0].id);
    w.migrate_spatial();
    w
}

#[test]
fn v3_round_trip_keeps_bindings_and_project_identity_after_rename() {
    let root = Directory::new();
    let store = Store::open(root.path(), SERVER).unwrap();
    let mut workspace = fixture("first");
    store.save(7, Some(&workspace), None).unwrap();
    let read =
        || serde_json::from_slice::<serde_json::Value>(&fs::read(root.path()).unwrap()).unwrap();
    let json = read();
    let active = &json["state"]["active"];
    assert_eq!(json["version"], 3);
    assert_eq!(active["workspace"]["id"], "first");
    assert_eq!(active["project"]["workspace_id"], "first");

    assert_eq!(active["project"]["id"], workspace.project_id.as_str());
    assert_eq!(active["project"]["revision"], 7);
    assert_eq!(active["project"]["definition"]["type_id"], "acheflow:live");
    assert_eq!(active["project"]["definition"]["data_schema_version"], 1);
    assert_eq!(active["project"]["scenes"].as_array().unwrap().len(), 1);
    assert!(active["workspace"].get("scenes").is_none());
    assert!(active["project"].get("channel_permissions").is_none());
    assert_eq!(
        active["host"]["server_integrations"]["sample"]["account_id"],
        "account"
    );
    assert!(store.load().unwrap() == (7, Some(workspace.clone())));
    workspace.name = "renamed".into();
    workspace.edit_revision += 1;
    store.save(8, Some(&workspace), Some(&workspace)).unwrap();
    let reopened = Store::open(root.path(), SERVER).unwrap();
    assert!(reopened.load().unwrap() == (8, Some(workspace)));
    assert_eq!(
        read()["state"]["active"]["project"]["id"],
        active["project"]["id"]
    );
}

#[test]
fn empty_state_preserves_revision_and_stale_saves_cannot_replace_it() {
    let root = Directory::new();
    let store = Store::open(root.path(), SERVER).unwrap();
    assert_eq!(store.load().unwrap(), (0, None));
    let workspace = fixture("first");
    assert!(store.save(6, Some(&workspace), None).is_err());
    store.save(7, Some(&workspace), None).unwrap();
    store.save(8, None, Some(&workspace)).unwrap();
    let reopened = Store::open(root.path(), SERVER).unwrap();
    assert_eq!(reopened.load().unwrap(), (8, None));
    assert!(store.save(7, Some(&workspace), None).is_err());
    assert!(store.save(8, None, None).is_err());
    assert!(store.save(10, None, None).is_err());
    assert_eq!(store.load().unwrap(), (8, None));
    let mut next = fixture("second");
    next.edit_revision = 9;
    reopened.save(9, Some(&next), None).unwrap();
    assert!(store.load().unwrap() == (9, Some(next)));
}

#[test]
fn incompatible_store_reports_version_and_is_never_overwritten() {
    let root = Directory::new();
    let store = Store::open(root.path(), SERVER).unwrap();
    let original = br#"{"version":1,"server_id":"fixture-server","revision":7,"workspace":null}"#;
    super::super::atomic_write(&root.path(), original).unwrap();
    for error in [
        store.load().unwrap_err(),
        store.save(8, None, None).unwrap_err(),
    ] {
        assert!(error.contains("v1") && error.contains("v3"));
    }
    assert_eq!(fs::read(root.path()).unwrap(), original);
}

#[test]
fn invalid_project_binding_and_revision_are_rejected_on_disk() {
    let root = Directory::new();
    let store = Store::open(root.path(), SERVER).unwrap();
    store.save(7, Some(&fixture("first")), None).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&fs::read(root.path()).unwrap()).unwrap();

    for (field, value) in [
        ("/version", serde_json::json!(VERSION + 1)),
        ("/version", serde_json::json!(2)),
        ("/server_id", serde_json::json!("another")),
        ("/state/active/workspace/id", serde_json::json!("second")),
        (
            "/state/active/project/workspace_id",
            serde_json::json!("second"),
        ),
        (
            "/state/active/project/id",
            serde_json::json!(ProjectId::new()),
        ),
        ("/state/active/project/revision", serde_json::json!(8)),
        ("/state", serde_json::Value::Null),
    ] {
        let mut bad = json.clone();
        *bad.pointer_mut(field).unwrap() = value;
        let bytes = serde_json::to_vec(&bad).unwrap();
        fs::write(root.path(), &bytes).unwrap();
        assert!(store.load().is_err(), "{field}");
        assert!(store.save(8, None, None).is_err(), "{field}");
        assert!(fs::read(root.path()).unwrap() == bytes);
    }
}

#[test]
fn replacing_a_project_requires_the_exact_previous_identity_even_at_equal_revision() {
    let root = Directory::new();
    let store = Store::open(root.path(), SERVER).unwrap();
    let first = fixture("same-workspace");
    let other = fixture("same-workspace");
    assert_ne!(first.project_id, other.project_id);
    store.save(7, Some(&first), None).unwrap();
    let mut next = other.clone();
    next.edit_revision = 8;
    assert!(store.save(8, Some(&next), Some(&other)).is_err());
    assert!(store.load().unwrap() == (7, Some(first.clone())));
    store.save(8, Some(&next), Some(&first)).unwrap();
    let reopened = Store::open(root.path(), SERVER).unwrap();
    assert!(reopened.load().unwrap() == (8, Some(next)));
}
