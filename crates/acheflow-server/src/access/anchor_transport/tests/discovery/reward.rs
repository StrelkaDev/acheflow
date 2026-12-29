use super::*;
use crate::access::{remote_chat, routing};
use acheflow_client::runtime::{Identity, ProviderRuntime};
use acheflow_extension_api::{
    client_execution::*,
    integration::{GuestManifest, Interaction, SceneAction},
    parts::ExecutionHost,
};
use acheflow_media_api::{
    spatial::*,
    workspace::{Orientation, Scene},
};
pub(super) fn grant() -> CapabilityGrant {
    CapabilityGrant {
        provider: "cue".into(),
        account_id: "device".into(),
        channel_id: "pulse".into(),
        capabilities: [Capability::InteractionTrigger].into(),
    }
}

fn device(a: &Access) -> ProviderRuntime {
    let package: GuestManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../extensions/cue/manifest.json"
    )))
    .unwrap();
    let manifest = package.select_part(ExecutionHost::Client).unwrap().unwrap();
    let grant = grant();
    a.host
        .runtime
        .workspace
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .client_capabilities
        .push(grant.clone());
    a.host.snapshot(0, 0);
    let connection = Connection {
        id: "pulse-instance".into(),
        provider: grant.provider,
        account_id: grant.account_id,
        channel_id: grant.channel_id,
        capabilities: grant.capabilities,
        player_url: None,
        stream_id: None,
        channel_label: None,
    };
    a.host
        .client_execution
        .lock()
        .unwrap()
        .register(
            "live",
            "studio-local",
            ClientRegistration {
                version: CLIENT_EXECUTION_VERSION,
                generation: 1,
                connections: vec![connection.clone()],
            },
            now(),
        )
        .unwrap();
    ProviderRuntime::new(
        manifest,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../extensions/cue/cue.wasm"
        )),
        Identity {
            workspace_id: "live".into(),
            client_id: "studio-local".into(),
            generation: 1,
            connection,
        },
        Default::default(),
    )
    .unwrap()
}
fn scene(b: &Access) {
    let mut workspace = b.host.runtime.workspace.write().unwrap();
    let w = workspace.as_mut().unwrap();
    let mut spatial = SpatialScene::from_canvas(&w.horizontal.base);
    spatial.objects.push(SceneObject {
        id: 2,
        name: "Cue".into(),
        visible: true,
        transform: Transform::default(),
        kind: ObjectKind::Cube { color: [1.; 4] },
    });
    w.scenes.push(Scene {
        id: 1,
        name: "Test".into(),
        orientation: Orientation::Horizontal,
        layers: vec![],
        audio: Default::default(),
        spatial: Some(spatial),
    });
    w.horizontal_scene = Some(1);
    crate::live::validate(w).unwrap();
    drop(workspace);
    b.host
        .services
        .lock()
        .unwrap()
        .integrations
        .configure_interaction(
            "acheflow",
            Interaction {
                id: "spin".into(),
                label: "Spin".into(),
                enabled: true,
                action: Some(SceneAction {
                    scene_id: 1,
                    object_id: 2,
                    rotation: [0., 0.5, 0.],
                }),
            },
        )
        .unwrap();
}
pub(super) async fn exercise(
    a: &Arc<Access>,
    b: &Arc<Access>,
    ad: &Directory,
    bd: &Directory,
    page: &Snapshot,
) {
    let (leader, dir) = if workspace_quorum::writable(a) == Some(true) {
        (a, ad)
    } else {
        (b, bd)
    };
    let token = dir.owner();
    let app = leader.protect(leader.routes());
    let mut local = device(a);
    let consent = local.allow_local_pulse().unwrap();
    scene(b);
    let poll = async {
        loop {
            for peer in [a, b] {
                poll_inbox(peer).await;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    };
    let run = async {
        for peer in [a, b, leader] {
            remote_chat::refresh(peer).await;
        }
        let offers = remote_chat::interaction_directory(leader, "live", &test_project());
        let action = |id: &str| json!({"interaction_id":id,"executor":offers.iter().find(|o|o.supports(id)).unwrap_or_else(||panic!("missing {id} in {offers:?}")).target});
        let source = page
            .instances
            .iter()
            .find(|i| i.extension_id == "beta")
            .unwrap();
        let body = json!({"subscription":{"stream":{"workspace_id":"live","project_id":test_project(),"origin":{"host_id":source.host_id,"instance_id":source.instance_id,"generation":source.generation,"operation":source.operations.iter().find(|d|d.id=="reward.redeemed").unwrap()}}},"reward":{"id":"celebrate","reward_id":"cheer","device":action("cue:pulse"),"scene":action("acheflow:spin")}});
        let post = || {
            request(
                &app,
                Method::POST,
                routing::PATH,
                body.clone(),
                Some(&token),
            )
        };
        let result = loop {
            let reply = post().await;
            assert_eq!(reply.status(), 200);
            let response = read(reply).await;
            if !response["commands"][0].is_null() {
                break response;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(result["commands"].as_array().unwrap().len(), 2);
        assert_eq!(read(post().await).await["commands"], result["commands"]);
        for _ in 0..6 {
            for peer in [leader, a, b] {
                remote_chat::refresh(peer).await;
            }
            let claims = a
                .host
                .client_execution
                .lock()
                .unwrap()
                .claim("live", "studio-local", 1, 1, now())
                .unwrap();
            for claim in claims {
                let (receipt, _) = local.execute(claim.clone(), now()).await.unwrap();
                assert_eq!(receipt.outcome, ExecutionOutcome::Sent);
                assert_eq!(local.execute(claim, now()).await.unwrap().0, receipt);
                // Drop the first acknowledgement. A read at the deadline
                // can only return Unknown until the retained receipt arrives.
                let d = workspace_quorum::chat_dispatch(leader, "live")
                    .await
                    .unwrap();
                let delivery = result["commands"][0]["delivery_id"].as_str().unwrap();
                assert_eq!(
                    d.ledger.receipt(delivery, now() + 40000),
                    Some(Some(
                        acheflow_media_api::remote_chat::SendOutcome::Unknown {}
                    ))
                );
                a.host
                    .client_execution
                    .lock()
                    .unwrap()
                    .report("live", "studio-local", 1, receipt, now())
                    .unwrap();
            }
        }
        let replay = read(post().await).await;
        for (n, name) in ["device", "scene"].iter().enumerate() {
            assert_eq!(replay["commands"][n]["action"], *name);
            assert_eq!(
                replay["commands"][n]["outcome"]["state"], "sent",
                "{replay}"
            );
        }
        // A stale device binding must not redirect to the replacement or
        // suppress a separately authorized scene effect.
        let mut stale = body.clone();
        stale["reward"]["id"] = json!("second");
        stale["reward"]["device"]["executor"]["client"]["generation"] = json!(2);
        let retry = || {
            request(
                &app,
                Method::POST,
                routing::PATH,
                stale.clone(),
                Some(&token),
            )
        };
        let denied = read(retry().await).await;
        assert_eq!(denied["commands"][0]["outcome"]["state"], "rejected");
        for _ in 0..4 {
            for peer in [leader, b] {
                remote_chat::refresh(peer).await;
            }
        }
        let independent = read(retry().await).await;
        assert_eq!(independent["commands"][1]["outcome"]["state"], "sent");
        assert_eq!(consent.observed(), 1);
        assert_eq!(
            b.host
                .runtime
                .workspace
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .scenes[0]
                .spatial
                .as_ref()
                .unwrap()
                .objects[1]
                .transform
                .rotation,
            [0., 0.5, 0.]
        );
    };
    tokio::select! {_=run=>{},_=poll=>unreachable!(),_=tokio::time::sleep(Duration::from_secs(28))=>panic!("reward timed out")}
}
