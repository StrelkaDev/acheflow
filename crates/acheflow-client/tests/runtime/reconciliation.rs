use super::*;
use acheflow_client::bridge::{Executor, ExecutorTransport};
use acheflow_control::client_execution::ExecutionRegistry;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "acheflow-receipts-{}",
            acheflow_media_api::workspace::new_token()
        )))
    }
    fn open(&self, provider: &str, server: &str) -> ProviderRuntime {
        let mut r = runtime(provider, None);
        r.enable_execution_journal(self.0.clone(), server).unwrap();
        r
    }
    fn file(&self) -> PathBuf {
        std::fs::read_dir(&self.0)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().unwrap() == "json")
            .unwrap()
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
enum Fault {
    Request,
    Response,
    Always,
    Revoke,
    None,
}
struct Server {
    registry: ExecutionRegistry,
    claims: usize,
    reports: Vec<ExecutionReceipt>,
    fault: Fault,
    now: u64,
}
impl Server {
    fn new(r: &ProviderRuntime, fault: Fault, seed: u64) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        Self::at(r, fault, seed, now)
    }

    fn at(r: &ProviderRuntime, fault: Fault, seed: u64, now: u64) -> Self {
        let mut registry = ExecutionRegistry::with_lease_seed(seed);
        let c = r.identity().connection.clone();
        registry
            .set_policy(
                "workspace",
                vec![CapabilityGrant {
                    provider: c.provider.clone(),
                    account_id: c.account_id.clone(),
                    channel_id: c.channel_id.clone(),
                    capabilities: c.capabilities.clone(),
                }],
                now,
            )
            .unwrap();
        registry
            .register(
                "workspace",
                "client",
                ClientRegistration {
                    version: CLIENT_EXECUTION_VERSION,
                    generation: 1,
                    connections: vec![c],
                },
                now,
            )
            .unwrap();
        registry
            .enqueue(
                "workspace",
                InstructionRequest {
                    id: format!("{now}:send"),
                    request_id: None,
                    client_id: "client".into(),
                    generation: 1,
                    connection_id: "local".into(),
                    action: ClientAction::SendChat {
                        text: "never-serialize-this-message".into(),
                    },
                    expires_at_ms: now + 60_000,
                },
                now,
            )
            .unwrap();
        Self {
            registry,
            claims: 0,
            reports: vec![],
            fault,
            now,
        }
    }
}
struct Transport(Mutex<Server>);
impl ExecutorTransport for Transport {
    async fn request(&self, request: ExecutorRequest) -> Result<Value, String> {
        let mut server = self.0.lock().unwrap();
        let now = server.now;
        match request {
            ExecutorRequest::Claim { generation, limit } => {
                server.claims += 1;
                Ok(json!(server.registry.claim(
                    "workspace",
                    "client",
                    generation,
                    limit,
                    now
                )?))
            }
            ExecutorRequest::Report {
                generation,
                receipt,
            } => {
                server.reports.push(receipt.clone());
                let fault = server.fault;
                if !matches!(fault, Fault::Always) {
                    server.fault = Fault::None
                }
                match fault {
                    Fault::Request | Fault::Always => return Err("transport lost".into()),
                    Fault::Revoke => server.registry.unregister("workspace", "client", 1, now)?,
                    _ => {}
                }
                server
                    .registry
                    .report("workspace", "client", generation, receipt, now)?;
                if matches!(fault, Fault::Response) {
                    return Err("response lost".into());
                }
                Ok(json!({"ok":true}))
            }
            ExecutorRequest::Publish { .. } => Ok(json!({"ok":true})),
            _ => panic!("recovery must not register or renew authority"),
        }
    }
}

#[tokio::test]
async fn lost_report_or_ack_recovers_without_reclaiming_or_repeating_guest_io() {
    for (provider, fault) in [("alpha", Fault::Request), ("beta", Fault::Response)] {
        let dir = Directory::new();
        let mut r = dir.open(provider, "server");
        let server = Server::new(&r, fault, 100);
        let now = server.now;
        let bridge = Executor(Transport(Mutex::new(server)));
        assert_eq!(bridge.execute_pending(&mut r, now).await.unwrap(), 1);
        let disk = std::fs::read_to_string(dir.file()).unwrap();
        assert!(!disk.contains("never-serialize-this-message"));
        assert!(!disk.contains("access_token"));
        assert!(disk.contains("\"outcome\":\"sent\""));
        drop(r);
        let mut restarted = dir.open(provider, "server");
        assert_eq!(
            bridge
                .execute_pending(&mut restarted, now + 1)
                .await
                .unwrap(),
            0
        );
        let mut s = bridge.0.0.lock().unwrap();
        assert_eq!(s.claims, 1);
        assert_eq!(s.reports.len(), 2);
        assert_eq!(s.reports[0], s.reports[1]);
        assert_eq!(
            s.registry.instructions("workspace", now + 2)[0].state,
            InstructionState::Sent
        );
        assert!(
            !std::fs::read_to_string(dir.file())
                .unwrap()
                .contains("\"pending\":true")
        );
    }
}

#[tokio::test]
async fn expiry_revocation_and_retry_limit_terminate_reporting() {
    for (fault, attempts) in [(Fault::Request, 1), (Fault::Revoke, 1), (Fault::Always, 4)] {
        let mut r = runtime("alpha", None);
        let server = Server::new(&r, fault, 101);
        let now = server.now;
        let bridge = Executor(Transport(Mutex::new(server)));
        let mut time = now;
        let mut terminated = false;
        for _ in 0..4 {
            match bridge.execute_pending(&mut r, time).await {
                Err(error) => {
                    assert!(error.contains("could not be confirmed"));
                    terminated = true;
                    break;
                }
                Ok(_) => {
                    time += if matches!(fault, Fault::Request) {
                        60_000
                    } else {
                        1
                    }
                }
            }
        }
        assert!(terminated);
        let s = bridge.0.0.lock().unwrap();
        assert_eq!(s.claims, 1);
        assert_eq!(s.reports.len(), attempts);
        assert!(s.reports.iter().all(|report| report == &s.reports[0]));
    }
}

#[tokio::test]
async fn completed_delivery_is_isolated_and_corruption_fails_closed() {
    let dir = Directory::new();
    let mut r = dir.open("alpha", "server");
    let mut server = Server::new(&r, Fault::None, 102);
    let now = server.now;
    let claim = server
        .registry
        .claim("workspace", "client", 1, 1, now)
        .unwrap()
        .pop()
        .unwrap();
    let (_, effects) = r.execute(claim.clone(), now).await.unwrap();
    assert!(!effects.is_empty());
    drop(r);
    let path = dir.file();
    let bridge = Executor(Transport(Mutex::new(server)));
    let mut isolated = dir.open("alpha", "other");
    assert_eq!(bridge.execute_pending(&mut isolated, now).await.unwrap(), 0);
    assert!(bridge.0.0.lock().unwrap().reports.is_empty());
    let mut restored = dir.open("alpha", "server");
    bridge.execute_pending(&mut restored, now).await.unwrap();
    assert_eq!(
        bridge.0.0.lock().unwrap().reports[0].outcome,
        ExecutionOutcome::Sent
    );
    let (receipt, effects) = restored.execute(claim.clone(), now).await.unwrap();
    assert_eq!(receipt.outcome, ExecutionOutcome::Sent);
    assert!(effects.is_empty());
    let mut changed = claim;
    changed.lease += 1;
    assert!(restored.execute(changed, now).await.is_err());
    std::fs::write(path, b"{truncated").unwrap();
    let mut broken = dir.open("alpha", "server");
    assert!(
        bridge
            .execute_pending(&mut broken, now)
            .await
            .unwrap_err()
            .contains("Invalid execution journal")
    );
    assert_eq!(bridge.0.0.lock().unwrap().claims, 1);
}

#[tokio::test]
async fn restarted_server_rejects_the_previous_lease_even_for_the_same_intent() {
    let dir = Directory::new();
    let mut r = dir.open("alpha", "server");
    let mut old = Server::new(&r, Fault::None, 42);
    let now = old.now;
    let claim = old
        .registry
        .claim("workspace", "client", 1, 1, now)
        .unwrap()
        .pop()
        .unwrap();
    r.execute(claim.clone(), now).await.unwrap();
    drop(r);
    let mut new = Server::at(&dir.open("alpha", "server"), Fault::None, 73, now);
    let new_claim = new
        .registry
        .claim("workspace", "client", 1, 1, now)
        .unwrap()
        .pop()
        .unwrap();
    assert_ne!(new_claim.lease, claim.lease);
    let bridge = Executor(Transport(Mutex::new(new)));
    let mut restored = dir.open("alpha", "server");
    assert!(bridge.execute_pending(&mut restored, now).await.is_err());
    assert!(restored.execute(new_claim, now).await.is_err());
    let mut server = bridge.0.0.lock().unwrap();
    assert_eq!(server.claims, 0);
    assert_eq!(
        server.registry.instructions("workspace", now)[0].state,
        InstructionState::InFlight
    );
}
