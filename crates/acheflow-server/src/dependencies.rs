//! Scope a graph to one server project snapshot, never to the global package list.
use crate::{control::ControlHost, extension_registry::Installed};
use acheflow_extension_api::{
    dependency::{Catalog, Plan},
    parts::ExecutionHost,
};
use acheflow_media_api::workspace::Workspace;
use std::collections::BTreeMap;

fn catalog<'a>(installed: &'a BTreeMap<String, Installed>, w: &Workspace) -> Catalog<'a> {
    Catalog {
        host: ExecutionHost::Server,
        installed: installed
            .iter()
            .map(|(k, v)| (k.clone(), &v.manifest))
            .collect(),
        active: w
            .extensions
            .iter()
            .filter(|(_, s)| s.enabled)
            .map(|(k, _)| k.clone())
            .collect(),
        locks: w
            .extensions
            .iter()
            .map(|(k, s)| (k.clone(), s.dependencies.clone()))
            .collect(),
    }
}
pub fn activation(
    host: &ControlHost,
    w: &Workspace,
    id: &str,
    ready: impl Fn(&str) -> bool,
) -> Result<Plan, String> {
    let installed = host.installed.read().unwrap();
    let mut c = catalog(&installed, w);
    c.active.retain(|key| ready(key));
    c.active.insert(id.into());
    c.resolve(id)
}
pub fn order(host: &ControlHost, w: &Workspace) -> Vec<String> {
    let installed = host.installed.read().unwrap();
    let c = catalog(&installed, w);
    let mut ids = vec![];
    for id in &c.active {
        if let Ok(p) = c.resolve(id) {
            for node in p.order {
                if !ids.contains(&node) {
                    ids.push(node)
                }
            }
        }
    }
    for id in &c.active {
        if !ids.contains(id) {
            ids.push(id.clone())
        }
    }
    ids
}
pub fn pin(host: &ControlHost, w: &mut Workspace) -> Result<(), String> {
    let installed = host.installed.read().unwrap();
    let mut c = catalog(&installed, w);
    for id in &c.active {
        if !installed.contains_key(id) {
            continue;
        }
        let plan = c.resolve(id)?;
        for (key, bindings) in plan.edges {
            c.locks.entry(key).or_default().extend(bindings)
        }
    }
    for (id, s) in &mut w.extensions {
        if let Some(lock) = c.locks.remove(id) {
            s.dependencies = lock
        }
    }
    Ok(())
}
pub fn impact(
    host: &ControlHost,
    id: &str,
    replacement: Option<&acheflow_control::extensions::GuestManifest>,
) -> Result<(), String> {
    let workspace = host.runtime.workspace.read().unwrap();
    let Some(w) = workspace.as_ref() else {
        return Ok(());
    };
    let installed = host.installed.read().unwrap();
    let before = catalog(&installed, w);
    let mut after = catalog(&installed, w);
    if let Some(m) = replacement {
        after.installed.insert(id.into(), m);
    } else {
        after.active.remove(id);
    }
    for root in &before.active {
        if root == id && replacement.is_none() {
            continue;
        }
        if let Ok(plan) = before.resolve(root) {
            if root != id && plan.order.iter().any(|k| k == id) {
                return Err(format!(
                    "stop dependent {root} before changing {id}: {:?}",
                    plan.order
                ));
            }
            after.resolve(root)?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_extensions::{configure, set_extension, suspend};
    use axum::{Json, extract::State};
    use serde_json::json;
    #[tokio::test]
    async fn wasm_service_project_activation_shutdown_and_recovery() {
        let (host, mut w) = crate::control::tests::host();
        let module = include_bytes!("../tests/fixtures/domain.wasm");
        for (id, caps, contract) in [
            (
                "consumer",
                json!(["service_call", "storage"]),
                json!({"requires":{"echo":{"target":{"capability":"echo","api":"^2","release":">=1.2"}}}}),
            ),
            (
                "library",
                json!(["service_reply"]),
                json!({"exports":{"echo":{"version":"2.1.0","callers":["consumer"]}}}),
            ),
        ] {
            let manifest=serde_json::from_value(json!({"id":id,"name":id,"version":"1.2.0","api_version":2,"module":"fixture.wasm","capabilities":caps,"dependencies":contract})).unwrap();
            host.installed.write().unwrap().insert(
                id.into(),
                Installed {
                    manifest,
                    module: module.to_vec(),
                },
            );
            w.extensions.entry(id.into()).or_default().enabled = true;
        }
        let mut missing = w.clone();
        missing.extensions.remove("library");
        assert!(pin(&host, &mut missing).is_err());
        let _ = configure(State(host.clone()), Json(w.clone()))
            .await
            .unwrap();
        let saved = host.runtime.workspace.read().unwrap().clone().unwrap();
        let binding = &saved.extensions["consumer"].dependencies["echo"];
        assert_eq!(binding.api.as_deref(), Some("2.1.0"));
        let provider = host.extension("library").unwrap();
        assert!(
            acheflow_control::extensions::service(
                module,
                &provider.manifest,
                "other",
                binding,
                &json!(null)
            )
            .is_err()
        );
        let key = (w.id.clone(), w.project_id.clone(), "consumer".to_owned());
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if host.extension_storage.lock().unwrap().get(&key)
                    == Some(&json!({"echo":"hello","provider":"library"}))
                {
                    break;
                }
                tokio::task::yield_now().await
            }
        })
        .await
        .unwrap();
        assert!(
            set_extension(&host, &w.id, "library", false, None)
                .await
                .unwrap_err()
                .contains("consumer")
        );
        assert!(impact(&host, "library", Some(&provider.manifest)).is_err());
        let prior = host.services.lock().unwrap().instances["consumer"].clone();
        host.disconnect_extension(&w.id, "library");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while host.extension_is_live(&w.id, "consumer", &prior) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        crate::workspace_extensions::reconcile(&host).await;
        assert_ne!(host.services.lock().unwrap().instances["consumer"], prior);
        assert!(!host.extension_is_live(&w.id, "consumer", &prior));
        suspend(&host).await;
        assert!(host.guests.lock().await.is_empty());
        let mut reopened: Workspace =
            serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
        host.installed
            .write()
            .unwrap()
            .get_mut("library")
            .unwrap()
            .manifest
            .version = Some("1.3.0".into());
        assert!(pin(&host, &mut reopened).is_err());
        host.installed
            .write()
            .unwrap()
            .insert("library".into(), provider);
        reopened.edit_revision = host.runtime.saved_state().0;
        let _ = configure(State(host.clone()), Json(reopened))
            .await
            .unwrap();
        assert_eq!(host.guests.lock().await.len(), 2);
        suspend(&host).await;
    }
}
