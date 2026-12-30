//! Rehearse a clean install and crash recovery using isolated production processes.
use acheflow_media_api::workspace::Workspace;
use reqwest::Client;
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::process::{Child, Command};

struct Studio {
    root: tempfile::TempDir,
    url: String,
    client: Client,
    owner: String,
    process: Option<Child>,
}

impl Studio {
    async fn new() -> Self {
        let mut studio = Self {
            root: tempfile::tempdir().unwrap(),
            url: format!("http://{}", free_address()),
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(8))
                .build()
                .unwrap(),
            owner: String::new(),
            process: None,
        };
        studio.start().await;
        studio
    }
    async fn start(&mut self) {
        let root = self.root.path();
        let log = std::fs::File::create(root.join("startup.log")).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_acheflow-server"))
            .args([
                "--config",
                "server.json",
                "--listen",
                self.url.strip_prefix("http://").unwrap(),
                "--rtmp-listen",
                &free_address(),
            ])
            .current_dir(root)
            .env_remove("ACHEFLOW_MCP_TOKEN")
            .env_remove("ACHEFLOW_UI_ORIGINS")
            .env("ACHEFLOW_EXTENSIONS_DIR", root.join("extensions"))
            .stdin(Stdio::piped())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                assert!(child.try_wait().unwrap().is_none());
                if self
                    .client
                    .get(format!("{}/healthz", self.url))
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success())
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        self.process = Some(child);
        let disk: Value =
            serde_json::from_slice(&std::fs::read(root.join("server.access.json")).unwrap())
                .unwrap();
        if self.owner.is_empty() {
            self.owner = disk["owner_key"].as_str().unwrap().into();
        }
        assert!(disk["owner_key"] == self.owner);
    }
    async fn crash(&mut self) {
        self.process.take().unwrap().kill().await.unwrap();
    }
    async fn api(&self, path: &str, payload: Option<Value>) -> Value {
        let url = format!("{}{path}", self.url);
        let request = match payload {
            Some(body) => self.client.post(url).json(&body),
            None => self.client.get(url),
        };
        request
            .bearer_auth(&self.owner)
            .header("x-acheflow-request", "1")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    async fn join(&self, coordinator: &Self, role: &str) {
        let invitation = coordinator
            .api(
                "/api/server-membership/invitations",
                Some(json!({"role":role})),
            )
            .await;
        let reply=self.api(CONNECTION,Some(json!({"coordinator_url":coordinator.url,"code":invitation["code"],"name":role}))).await;
        assert_eq!(reply["state"], "connected");
    }
    async fn wait(&self, state: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let current = self.api(CONNECTION, None).await;
                if current["state"] == state {
                    return current;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        })
        .await
        .unwrap()
    }
}
fn free_address() -> String {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}
const CONNECTION: &str = "/api/server-membership/connection";

#[tokio::test]
async fn standalone_then_network_recovers_without_reenrollment() {
    let mut production = Studio::new().await;
    assert_eq!(
        production.api(CONNECTION, None).await["state"],
        "standalone"
    );
    let project = Workspace::default();
    let saved = production
        .api(
            "/api/workspace/import",
            Some(json!({"expected_project":null,"expected_revision":0,"workspace":project})),
        )
        .await;
    production.crash().await;
    production.start().await;
    let restored = production.api("/api/workspace", None).await;
    assert_eq!(saved["summary"], restored["summary"]);
    assert_eq!(restored["summary"]["project_id"], json!(project.project_id));
    let mut integration = Studio::new().await;
    production.join(&integration, "live").await;
    let mut relay = Studio::new().await;
    relay.join(&integration, "relay").await;
    let roster = integration.api("/api/server-membership/roster", None).await;
    assert_eq!(roster["members"].as_array().unwrap().len(), 2);
    integration.crash().await;
    production.wait("unreachable").await;
    relay.wait("unreachable").await;
    assert_eq!(
        production.api("/api/workspace", None).await["summary"],
        saved["summary"]
    );
    integration.start().await;
    for member in [&production, &relay] {
        let view = member.wait("connected").await;
        assert_eq!(view["roster"]["members"], roster["members"]);
    }
    for member in [&mut relay, &mut production, &mut integration] {
        member.crash().await;
    }
}
