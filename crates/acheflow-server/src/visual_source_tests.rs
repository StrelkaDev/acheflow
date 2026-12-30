//! Independent real-WASM source producers share the same namespace/lifecycle contract.
use acheflow_extension_api::integration::GuestManifest;
use acheflow_media_api::visual::{ExtensionSource, SourceKind};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
#[tokio::test]
async fn visual_sources_are_declared_owned_and_withdrawn_with_the_instance() {
    let (mut host, workspace) = crate::control::tests::host();
    let inner = Arc::get_mut(&mut host).unwrap();
    inner.installed.get_mut().unwrap().clear();
    for (id, type_id, module) in [
        (
            "alpha",
            "actions",
            include_bytes!("../../../extensions/sample/sample.wasm").as_slice(),
        ),
        (
            "beta",
            "fixture-text",
            include_bytes!("../tests/fixtures/domain.wasm").as_slice(),
        ),
    ] {
        let permission = format!("{id}:write");
        let mut entries = vec![
            json!({"id":permission,"point":"permission","label":"Allow changes","schema_version":1}),
        ];
        for point in [
            "section",
            "mode",
            "channel",
            "event",
            "command",
            "capability",
            "action",
        ] {
            entries.push(json!({"point":point,"id":format!("{id}:{point}"),"label":point,"schema_version":2,"permission":permission}));
        }
        let package:GuestManifest=serde_json::from_value(json!({
            "id":id,"name":id,"api_version":2,"version":if id=="alpha"{"1.0.0"}else{"3.2.1"},"parts_version":1,
            "parts":{"server":{"kind":"logic","module":"source.wasm","capabilities":["panel","source","entry"],"services":[],
            "settings":[{"id":permission,"label":"Allow changes","toggle":true,"default_value":"false"},{"id":"visual_source_fixture","label":"Fixture"}],
            "entries":entries,"source_types":[{"id":type_id,"name":type_id}]}}
        })).unwrap();
        let manifest = package
            .select_part(acheflow_extension_api::parts::ExecutionHost::Server)
            .unwrap()
            .unwrap();
        inner.installed.get_mut().unwrap().insert(
            id.into(),
            crate::extension_registry::Installed {
                manifest,
                module: module.to_vec(),
            },
        );
        let mut current = inner.runtime.workspace.write().unwrap();
        let current = current.as_mut().unwrap();
        current.add_source();
        let source = current.sources.last_mut().unwrap();
        source.kind = SourceKind::Extension(ExtensionSource {
            extension_id: id.into(),
            type_id: type_id.into(),
            ..Default::default()
        });
        source.url.clear();
        source.key.clear();
        let config = current.extensions.entry(id.into()).or_default();
        config.enabled = true;
        if id == "beta" {
            config
                .config
                .insert("visual_source_fixture".into(), "true".into());
        }
    }
    host.snapshot(0, 1);
    for id in ["alpha", "beta"] {
        crate::extension_host::set_enabled(host.clone(), &workspace.id, id, true)
            .await
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if host.snapshot(0, 1).source_frames.len() == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "source producers did not publish"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let snapshot = host.snapshot(0, 1);
    assert_eq!(snapshot.source_types.len(), 2);
    for id in ["alpha", "beta"] {
        let status = snapshot.extensions.iter().find(|e| e.id == id).unwrap();
        assert_eq!(status.entries.len(), 8);
        let instance = status.instance_id.as_ref().unwrap();
        let call = (&status.entries[1]).into();
        assert!(
            host.invoke_entry(&workspace.id, id, instance, &call)
                .await
                .unwrap_err()
                .contains("permission_denied")
        );
        assert!(
            host.invoke_entry("other", id, instance, &call)
                .await
                .is_err()
        );
        let grant = format!("{id}:write");
        crate::workspace_extensions::update_settings(&host, &workspace.id, id, |s| {
            s.config.insert(grant.clone(), "true".into());
        })
        .unwrap();
        for entry in &status.entries[1..] {
            let mut call = acheflow_extension_api::registration::Invocation::from(entry);
            host.invoke_entry(&workspace.id, id, instance, &call)
                .await
                .unwrap();
            call.schema_version += 1;
            assert!(
                host.invoke_entry(&workspace.id, id, instance, &call)
                    .await
                    .is_err()
            );
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let current = host.snapshot(0, 1);
                if current.source_frames.iter().any(|f| {
                    f.extension_id == id
                        && f.document.nodes[0]
                            .text
                            .ends_with(if id == "alpha" { "6" } else { "7" })
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let current = host.snapshot(0, 1);
        let values = &current
            .extensions
            .iter()
            .find(|e| e.id == id)
            .unwrap()
            .entry_values;
        assert_eq!(values.len(), 3);
        for point in ["channel", "event", "capability"] {
            assert!(values.contains_key(&format!("{id}:{point}")));
        }
        crate::workspace_extensions::update_settings(&host, &workspace.id, id, |s| {
            s.config.remove(&grant);
        })
        .unwrap();
        assert!(
            host.snapshot(0, 1)
                .extensions
                .iter()
                .find(|e| e.id == id)
                .unwrap()
                .entry_values
                .is_empty()
        );
        assert!(
            host.invoke_entry(&workspace.id, id, instance, &call)
                .await
                .is_err()
        );
        crate::workspace_extensions::update_settings(&host, &workspace.id, id, |s| {
            s.config.insert(grant, "true".into());
        })
        .unwrap();
    }
    let alpha = snapshot
        .source_frames
        .iter()
        .find(|f| f.extension_id == "alpha")
        .unwrap();
    let beta = snapshot
        .source_frames
        .iter()
        .find(|f| f.extension_id == "beta")
        .unwrap();
    let old = host.services.lock().unwrap().instances["alpha"].clone();
    let spoof = json!({"type":"source","frame":{"extension_id":"beta","source_id":beta.source_id,"type_id":beta.type_id,"document":beta.document}});
    assert!(
        host.publish_from(&workspace.id, "alpha", &old, spoof, 0)
            .await
            .is_err()
    );
    let effect = json!({"type":"source","frame":alpha});
    let unchanged = host.services.lock().unwrap().instances["beta"].clone();
    crate::workspace_extensions::set_extension(&host, &workspace.id, "alpha", false, None)
        .await
        .unwrap();
    let remaining = host.snapshot(0, 1);
    assert_eq!(remaining.source_types.len(), 1);
    assert_eq!(remaining.source_types[0].extension_id, "beta");
    assert!(
        remaining
            .extensions
            .iter()
            .find(|e| e.id == "alpha")
            .unwrap()
            .entries
            .is_empty()
    );
    assert_eq!(
        remaining
            .extensions
            .iter()
            .find(|e| e.id == "beta")
            .unwrap()
            .entries
            .len(),
        8
    );
    crate::workspace_extensions::set_extension(&host, &workspace.id, "alpha", true, None)
        .await
        .unwrap();
    assert!(
        host.publish_from(&workspace.id, "alpha", &old, effect.clone(), 0)
            .await
            .is_err()
    );
    let current = host.snapshot(0, 1);
    let status = current.extensions.iter().find(|e| e.id == "alpha").unwrap();
    let call = (&status.entries[1]).into();
    assert!(
        host.invoke_entry(&workspace.id, "alpha", &old, &call)
            .await
            .is_err()
    );
    host.invoke_entry(
        &workspace.id,
        "alpha",
        status.instance_id.as_ref().unwrap(),
        &call,
    )
    .await
    .unwrap();
    assert_eq!(host.services.lock().unwrap().instances["beta"], unchanged);
    for id in ["alpha", "beta"] {
        host.runtime
            .workspace
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .extensions
            .get_mut(id)
            .unwrap()
            .enabled = false;
        crate::extension_host::set_enabled(host.clone(), &workspace.id, id, false)
            .await
            .unwrap();
    }
    assert!(host.snapshot(0, 1).source_frames.is_empty());
    assert!(
        host.publish_from(&workspace.id, "alpha", &old, effect, 0)
            .await
            .is_err()
    );
    *host.runtime.workspace.write().unwrap() =
        Some(acheflow_media_api::workspace::Workspace::default());
    assert!(host.snapshot(0, 1).source_frames.is_empty());
    host.runtime.shutdown.cancel();
}
