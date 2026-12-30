use acheflow_client::runtime::{Identity, ProviderRuntime};
use acheflow_extension_api::{client_execution::*, integration::GuestManifest};
use serde_json::json;
use std::collections::BTreeMap;

fn runtime(id: &str, network: Option<String>) -> ProviderRuntime {
    runtime_with_actions(id, network, None)
}
fn runtime_with_actions(
    id: &str,
    network: Option<String>,
    actions: Option<Vec<&str>>,
) -> ProviderRuntime {
    let manifest:GuestManifest=serde_json::from_value(json!({"id":id,"name":id,"api_version":2,"module":"fixture.wasm","execution_side":"client","capabilities":if network.is_some(){vec!["http"]}else{vec!["channel","chat","delivery","poll","donation","interaction"]},"services":network.iter().collect::<Vec<_>>(),"subscriptions":["chat.send","interaction.trigger"],"supported_actions":actions})).unwrap();
    let connection = Connection {
        channel_label: None,
        player_url: None,
        stream_id: None,
        id: "local".into(),
        provider: id.into(),
        account_id: "bot".into(),
        channel_id: "channel".into(),
        capabilities: [Capability::ChatSend, Capability::InteractionTrigger].into(),
    };
    let config = network
        .map(|url| BTreeMap::from([("transport_url".into(), url)]))
        .unwrap_or_default();
    ProviderRuntime::new(
        manifest,
        include_bytes!("../../acheflow-server/tests/fixtures/domain.wasm"),
        Identity {
            workspace_id: "workspace".into(),
            client_id: "client".into(),
            generation: 1,
            connection,
        },
        config,
    )
    .unwrap()
}
#[tokio::test]
async fn cancelling_a_client_turn_drops_inflight_transport_without_waiting_for_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    let mut runtime = runtime("network", Some(url));
    let task = tokio::spawn(async move { runtime.turn(json!({"type":"start"}), 1000).await });
    let (_connection, _) =
        tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
    task.abort();
    tokio::time::timeout(std::time::Duration::from_millis(500), task)
        .await
        .unwrap()
        .unwrap_err();
}
#[tokio::test]
async fn client_checks_workspace_generation_expiry_and_replay_before_any_write() {
    let mut runtime = runtime("alpha", None);
    let claim = ClaimedInstruction {
        lease: 1,
        instruction: Instruction {
            connection: runtime.identity().connection.clone(),
            id: "1000:send".into(),
            request_id: None,
            workspace_id: "workspace".into(),
            client_id: "client".into(),
            generation: 1,
            connection_id: "local".into(),
            action: ClientAction::SendChat {
                text: "hello".into(),
            },
            created_at_ms: 1000,
            expires_at_ms: 2000,
            state: InstructionState::InFlight,
            external_id: None,
        },
    };
    let mut wrong = claim.clone();
    wrong.instruction.workspace_id = "another".into();
    assert_eq!(
        runtime.execute(wrong, 1001).await.unwrap().0.outcome,
        ExecutionOutcome::Rejected
    );
    let (receipt, output) = runtime.execute(claim.clone(), 1001).await.unwrap();
    assert_eq!(receipt.outcome, ExecutionOutcome::Sent);
    assert!(output.iter().any(|e| e["type"] == "delivery"));
    let (again, output) = runtime.execute(claim.clone(), 1002).await.unwrap();
    assert_eq!(again, receipt);
    assert!(output.is_empty());
    let mut changed = claim.clone();
    changed.lease += 1;
    assert!(runtime.execute(changed, 1002).await.is_err());
    let mut expired = claim.clone();
    expired.instruction.id = "1000:expired".into();
    assert_eq!(
        runtime.execute(expired, 2000).await.unwrap().0.outcome,
        ExecutionOutcome::Rejected
    );
    let mut unleased = claim.clone();
    unleased.instruction.id = "1000:no-lease".into();
    unleased.lease = 0;
    assert_eq!(
        runtime.execute(unleased, 1001).await.unwrap().0.outcome,
        ExecutionOutcome::Rejected
    );
    let mut stale = claim;
    stale.instruction.id = "1000:stale".into();
    stale.instruction.generation = 2;
    assert_eq!(
        runtime.execute(stale, 1001).await.unwrap().0.outcome,
        ExecutionOutcome::Rejected
    );
}

#[tokio::test]
async fn real_provider_guests_keep_oauth_and_authorization_ui_on_the_client() {
    for id in ["twitch", "youtube", "vklive"] {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../extensions")
            .join(id);
        let manifest: GuestManifest =
            serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
        let manifest = manifest
            .select_part(acheflow_extension_api::parts::ExecutionHost::Client)
            .unwrap()
            .unwrap();
        let module = std::fs::read(root.join(&manifest.module)).unwrap();
        let identity = Identity {
            workspace_id: "workspace".into(),
            client_id: "client".into(),
            generation: 1,
            connection: Connection {
                channel_label: None,
                player_url: None,
                stream_id: None,
                id: "local".into(),
                provider: id.into(),
                account_id: "bot".into(),
                channel_id: "channel".into(),
                capabilities: [Capability::ChatSend].into(),
            },
        };
        let mut runtime = ProviderRuntime::new(
            manifest,
            &module,
            identity,
            if id == "vklive" {
                BTreeMap::from([("channel".into(), "streamer".into())])
            } else {
                Default::default()
            },
        )
        .unwrap();
        let output = runtime.turn(json!({"type":"start"}), 1000).await.unwrap();
        assert!(
            output
                .iter()
                .any(|e| e["type"] == "status" && e["state"] == "needs_authorization"),
            "{id}: {output:?}"
        );
        assert!(
            output
                .iter()
                .all(|e| e["type"] != "http" && e["type"] != "websocket")
        );
    }
}

#[tokio::test]
async fn a_part_cannot_execute_an_action_it_did_not_declare() {
    for allowed in [vec![], vec!["chat.send"]] {
        let mut runtime = runtime_with_actions("alpha", None, Some(allowed.clone()));
        let claim = ClaimedInstruction {
            lease: 1,
            instruction: Instruction {
                connection: runtime.identity().connection.clone(),
                id: "1000:declared".into(),
                request_id: None,
                workspace_id: "workspace".into(),
                client_id: "client".into(),
                generation: 1,
                connection_id: "local".into(),
                action: ClientAction::SendChat {
                    text: "hello".into(),
                },
                created_at_ms: 1000,
                expires_at_ms: 2000,
                state: InstructionState::InFlight,
                external_id: None,
            },
        };
        let (receipt, effects) = runtime.execute(claim, 1001).await.unwrap();
        if allowed.is_empty() {
            assert_eq!(receipt.outcome, ExecutionOutcome::Rejected);
            assert!(effects.is_empty());
        } else {
            assert_eq!(receipt.outcome, ExecutionOutcome::Sent);
        }
    }
}

#[tokio::test]
async fn client_executes_only_its_declared_interaction_once() {
    let mut runtime = runtime_with_actions("alpha", None, Some(vec!["interaction.trigger"]));
    let claim = ClaimedInstruction {
        lease: 1,
        instruction: Instruction {
            connection: runtime.identity().connection.clone(),
            id: "1000:interaction".into(),
            request_id: None,
            workspace_id: "workspace".into(),
            client_id: "client".into(),
            generation: 1,
            connection_id: "local".into(),
            action: ClientAction::TriggerInteraction {
                id: "alpha:launch".into(),
            },
            created_at_ms: 1000,
            expires_at_ms: 2000,
            state: InstructionState::InFlight,
            external_id: None,
        },
    };
    let mut foreign = claim.clone();
    foreign.instruction.action = ClientAction::TriggerInteraction {
        id: "beta:launch".into(),
    };
    assert_eq!(
        runtime.execute(foreign, 1001).await.unwrap().0.outcome,
        ExecutionOutcome::Rejected
    );
    let (receipt, effects) = runtime.execute(claim.clone(), 1001).await.unwrap();
    assert_eq!(receipt.outcome, ExecutionOutcome::Sent);
    assert_eq!(receipt.external_id.as_deref(), Some("fixture-interaction"));
    assert_eq!(effects.len(), 1);
    let (same, effects) = runtime.execute(claim, 1002).await.unwrap();
    assert_eq!(same, receipt);
    assert!(effects.is_empty());
}

#[path = "runtime/reconciliation.rs"]
mod reconciliation;

#[tokio::test]
async fn local_entries_use_the_selected_part_and_cannot_grant_host_authority() {
    use acheflow_extension_api::parts::ExecutionHost;
    for (id, module) in [
        (
            "counter",
            include_bytes!("../../../extensions/sample/sample.wasm").as_slice(),
        ),
        (
            "meter",
            include_bytes!("../../acheflow-server/tests/fixtures/domain.wasm").as_slice(),
        ),
    ] {
        let connection = runtime(id, None).identity().connection.clone();
        let grant = format!("{id}:allow");
        let key = format!("{id}:count");
        let package:GuestManifest=serde_json::from_value(json!({
            "id":id,"name":id,"version":"2.1.0","api_version":2,"parts_version":1,
            "parts":{"client":{"kind":"provider","module":"local.wasm","capabilities":["panel","entry"],
                "settings":[{"id":grant,"label":"Allow","toggle":true,"default_value":"false"}],
                "entries":[{"point":"permission","label":"Allow","id":grant,"schema_version":1},
                           {"point":"event","label":"Count","id":key,"permission":grant,"schema_version":3}]
            }}
        })).unwrap();
        let manifest = package.select_part(ExecutionHost::Client).unwrap().unwrap();
        assert!(!manifest.allows_action("chat.send"));
        for enabled in [false, true, false] {
            let config = [
                (grant.clone(), enabled.to_string()),
                ("visual_source_fixture".into(), "true".into()),
            ]
            .into();
            let mut provider = ProviderRuntime::new(
                manifest.clone(),
                module,
                Identity {
                    workspace_id: "workspace".into(),
                    client_id: "local".into(),
                    generation: 1,
                    connection: connection.clone(),
                },
                config,
            )
            .unwrap();
            let input = json!({"type":"entry","call":{"id":key,"schema_version":3},"entry":{"point":"permission"}});
            let result = provider.turn(input, 1).await;
            if enabled {
                let output = result.unwrap();
                assert!(output.iter().any(|e| e["type"] == "entry"
                    && e["update"]["id"] == key
                    && e["update"]["value"] == "1"));
            } else {
                assert!(result.unwrap_err().contains("permission_denied"));
            }
        }
    }
}
