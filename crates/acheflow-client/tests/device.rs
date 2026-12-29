use acheflow_client::runtime::{Identity, ProviderRuntime};
use acheflow_extension_api::{
    client_execution::*, integration::GuestManifest, parts::ExecutionHost,
};

fn device(actor: &str) -> ProviderRuntime {
    let package: GuestManifest =
        serde_json::from_str(include_str!("../../../extensions/cue/manifest.json")).unwrap();
    let part = package.select_part(ExecutionHost::Client).unwrap().unwrap();
    ProviderRuntime::new(
        part,
        include_bytes!("../../../extensions/cue/cue.wasm"),
        Identity {
            workspace_id: "workspace".into(),
            client_id: actor.into(),
            generation: 1,
            connection: Connection {
                id: "local".into(),
                provider: "cue".into(),
                channel_id: "pulse".into(),
                account_id: "device".into(),
                capabilities: [Capability::InteractionTrigger].into(),
                channel_label: None,
                player_url: None,
                stream_id: None,
            },
        },
        Default::default(),
    )
    .unwrap()
}
#[tokio::test]
async fn headless_wasm_pulse_is_local_leased_and_idempotent() {
    let mut runtime = device("first");
    let connection = runtime.identity().connection.clone();
    let claim = |id: &str, action: &str| ClaimedInstruction {
        lease: 1,
        instruction: Instruction {
            id: format!("1000:{id}"),
            connection: connection.clone(),
            connection_id: connection.id.clone(),
            client_id: "first".into(),
            workspace_id: "workspace".into(),
            generation: 1,
            request_id: None,
            action: ClientAction::TriggerInteraction { id: action.into() },
            created_at_ms: 1000,
            expires_at_ms: 2000,
            state: InstructionState::InFlight,
            external_id: None,
        },
    };
    let pulse = |id| claim(id, "cue:pulse");
    assert_eq!(
        runtime.execute(pulse("off"), 1001).await.unwrap().0.outcome,
        ExecutionOutcome::Rejected
    );
    let permit = runtime.allow_local_pulse().unwrap();
    let first = runtime.execute(pulse("ok"), 1001).await.unwrap().0;
    assert_eq!(first.outcome, ExecutionOutcome::Sent);
    assert_eq!(runtime.execute(pulse("ok"), 1002).await.unwrap().0, first);
    for (request, time) in [
        (pulse("late"), 2000),
        (claim("bad", "cue:pulse;command"), 1002),
        (claim("wrong", "cue:other"), 1003),
    ] {
        assert_eq!(
            runtime.execute(request, time).await.unwrap().0.outcome,
            ExecutionOutcome::Rejected
        );
    }
    assert_eq!(permit.observed(), 1);
    drop(permit);
    assert_eq!(
        runtime
            .execute(pulse("withdrawn"), 1005)
            .await
            .unwrap()
            .0
            .outcome,
        ExecutionOutcome::Rejected
    );
    let mut replacement = device("second");
    let permit = replacement.allow_local_pulse().unwrap();
    assert_eq!(
        replacement
            .execute(pulse("ok"), 1006)
            .await
            .unwrap()
            .0
            .outcome,
        ExecutionOutcome::Rejected
    );
    assert_eq!(permit.observed(), 0);
}
