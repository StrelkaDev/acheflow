//! Typed executor bridge for authenticated HTTP/MCP or a trusted in-process host.
use crate::runtime::ProviderRuntime;
use acheflow_extension_api::client_execution::*;
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::Value;

pub const UNCONFIRMED_DELIVERY: &str =
    "Delivery could not be confirmed. The provider action was not repeated.";

pub struct ExecutorConnection {
    service: Option<RunningService<RoleClient, ()>>,
    studio: Option<(
        reqwest::Client,
        String,
        acheflow_media_api::server_workspace::ProjectTarget,
        String,
    )>,
}
impl ExecutorConnection {
    pub async fn connect(endpoint: &str, transport_token: &str) -> Result<Self, String> {
        let url = url::Url::parse(endpoint).map_err(|_| "invalid executor endpoint")?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        let secure_transport = url.scheme() == "https" || (url.scheme() == "http" && loopback);
        if !secure_transport {
            return Err("executor endpoint requires HTTPS or loopback HTTP".into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("executor endpoint must not contain credentials".into());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("executor endpoint must not contain query or fragment".into());
        }
        let http = crate::transport::client()?;
        let config = StreamableHttpClientTransportConfig::with_uri(endpoint.to_owned())
            .auth_header(transport_token.to_owned());
        let service =
            ().serve(StreamableHttpClientTransport::with_client(http, config))
                .await
                .map_err(|_| "executor MCP connection failed")?;
        Ok(Self {
            service: Some(service),
            studio: None,
        })
    }
    /// Uses the same trusted operator HTTP API as the Studio's control commands.
    pub fn studio(
        endpoint: String,
        workspace: acheflow_media_api::server_workspace::ProjectTarget,
        client_id: String,
    ) -> Result<Self, String> {
        let url = url::Url::parse(&endpoint).map_err(|_| "invalid Studio endpoint")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("invalid Studio endpoint".into());
        }
        Ok(Self {
            service: None,
            studio: Some((crate::access::client()?, endpoint, workspace, client_id)),
        })
    }
    pub async fn request(&self, request: ExecutorRequest) -> Result<Value, String> {
        if let Some((http, endpoint, workspace, client_id)) = &self.studio {
            let mut response = crate::access::authorize(http.post(endpoint), endpoint)?
                .header("x-acheflow-request", "1")
                .timeout(std::time::Duration::from_secs(10))
                .json(&acheflow_media_api::control::StudioExecutorRequest {
                    workspace_id: workspace.workspace_id.clone(),
                    project_id: workspace.project_id.clone(),
                    client_id: client_id.clone(),
                    operation: request,
                })
                .send()
                .await
                .map_err(|_| "Could not reach the interaction service for local execution")?;
            let status = response.status();
            // The same 1 MiB bound as the operator HTTP API request boundary.
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "Invalid Studio executor response")?
            {
                if bytes.len().saturating_add(chunk.len()) > 1024 * 1024 {
                    return Err("Studio executor response exceeds limit".into());
                }
                bytes.extend_from_slice(&chunk);
            }
            let value: Value =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid Studio executor response")?;
            return if status.is_success() {
                Ok(value)
            } else {
                Err(value["error"]["message"]
                    .as_str()
                    .unwrap_or("Studio executor request rejected")
                    .into())
            };
        }
        let args = serde_json::to_value(request)
            .map_err(|_| "invalid executor operation")?
            .as_object()
            .cloned()
            .ok_or("invalid executor operation")?;
        let result = self
            .service
            .as_ref()
            .ok_or("executor is disconnected")?
            .call_tool(CallToolRequestParams::new("acheflow_executor").with_arguments(args))
            .await
            .map_err(|_| "executor MCP request failed")?;
        if result.is_error == Some(true) {
            return Err("executor operation rejected by server".into());
        }
        result
            .structured_content
            .ok_or_else(|| "executor response has no structured result".into())
    }
    pub async fn heartbeat(&self, runtime: &ProviderRuntime) -> Result<ExecutorStatus, String> {
        Executor(self).heartbeat(runtime).await
    }
    pub async fn publish(&self, runtime: &ProviderRuntime, output: &[Value]) -> Result<(), String> {
        Executor(self).publish(runtime, output).await
    }
    pub async fn execute_pending(
        &self,
        runtime: &mut ProviderRuntime,
        now: u64,
    ) -> Result<usize, String> {
        Executor(self).execute_pending(runtime, now).await
    }
    pub async fn disconnect(self, generation: u64) -> Result<(), String> {
        let result = self
            .request(ExecutorRequest::Unregister { generation })
            .await;
        if let Some(service) = self.service {
            let _ = service.cancel().await;
        }
        result.map(|_| ())
    }
}

/// A trusted host can use the same typed bridge in-process without loopback HTTP.
pub trait ExecutorTransport: Sync {
    /// Recovery can only report a receipt. It cannot register a retired actor,
    /// renew its lease, claim work or publish events on its behalf.
    fn recover_report(
        &self,
        _actor: &str,
        _generation: u64,
        _receipt: ExecutionReceipt,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        std::future::ready(Err("forbidden: previous execution session ended".into()))
    }
    fn request(
        &self,
        request: ExecutorRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;
}
impl ExecutorTransport for ExecutorConnection {
    async fn recover_report(
        &self,
        actor: &str,
        generation: u64,
        receipt: ExecutionReceipt,
    ) -> Result<Value, String> {
        let Some((http, endpoint, workspace, _)) = &self.studio else {
            return Err("forbidden: previous execution session ended".into());
        };
        // The server binds this ID to the currently authenticated device and
        // checks its original generation, live registration, policy and lease.
        let previous = Self {
            service: None,
            studio: Some((
                http.clone(),
                endpoint.clone(),
                workspace.clone(),
                actor.into(),
            )),
        };
        previous
            .request(ExecutorRequest::Report {
                generation,
                receipt,
            })
            .await
    }
    fn request(
        &self,
        request: ExecutorRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        ExecutorConnection::request(self, request)
    }
}
impl<T: ExecutorTransport> ExecutorTransport for &T {
    fn recover_report(
        &self,
        actor: &str,
        generation: u64,
        receipt: ExecutionReceipt,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        T::recover_report(self, actor, generation, receipt)
    }
    fn request(
        &self,
        request: ExecutorRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        T::request(self, request)
    }
}
pub struct Executor<T>(pub T);
impl<T: ExecutorTransport> Executor<T> {
    async fn request(&self, request: ExecutorRequest) -> Result<Value, String> {
        self.0.request(request).await
    }
    pub async fn heartbeat(&self, runtime: &ProviderRuntime) -> Result<ExecutorStatus, String> {
        let identity = runtime.identity();
        let value = self
            .request(ExecutorRequest::Register {
                registration: ClientRegistration {
                    version: CLIENT_EXECUTION_VERSION,
                    generation: identity.generation,
                    connections: vec![identity.connection.clone()],
                },
            })
            .await?;
        serde_json::from_value(value).map_err(|_| "invalid executor registration response".into())
    }
    /// Only these normalized, source-checked events are forwarded. OAuth panels,
    /// HTTP responses, status/errors, local storage and credentials stay local.
    pub async fn publish(&self, runtime: &ProviderRuntime, output: &[Value]) -> Result<(), String> {
        for effect in output {
            let event = match effect["type"].as_str() {
                Some("chat" | "audience" | "reward") => {
                    serde_json::from_value::<ClientEvent>(effect.clone())
                        .map_err(|_| "invalid normalized client event")?
                }
                Some("delete") if effect["all"] == true => ClientEvent::ClearChat {},
                Some("delete") => ClientEvent::Delete {
                    message_id: effect["message_id"]
                        .as_str()
                        .ok_or("invalid deletion event")?
                        .into(),
                },
                _ => continue,
            };
            let connection = &runtime.identity().connection;
            let source_ok = match &event {
                ClientEvent::Reward {
                    platform,
                    channel_id,
                    ..
                } => platform == &connection.provider && channel_id == &connection.channel_id,
                ClientEvent::Chat { message } => {
                    message.platform == connection.provider
                        && message.channel_id == connection.channel_id
                }
                ClientEvent::Audience { sample } => {
                    sample.platform == connection.provider
                        && sample.channel_id == connection.channel_id
                }
                ClientEvent::Delete { .. } | ClientEvent::ClearChat { .. } => {
                    effect["platform"] == connection.provider
                        && effect["channel_id"] == connection.channel_id
                }
            };
            if !source_ok {
                return Err("client event source does not match local connection".into());
            }
            self.request(ExecutorRequest::Publish {
                generation: runtime.identity().generation,
                connection_id: connection.id.clone(),
                event,
            })
            .await?;
        }
        Ok(())
    }
    /// Drain before claiming. A transient failure leaves the receipt for the
    /// next tick, so registration heartbeats and cancellation remain responsive.
    async fn reconcile(&self, runtime: &mut ProviderRuntime, now: u64) -> Result<(), String> {
        let Some(entry) = runtime.journal.pending().cloned() else {
            return Ok(());
        };
        let current = runtime.identity();
        let same_session =
            entry.actor == current.client_id && entry.generation == current.generation;
        let result = if now >= entry.expires {
            Err("conflict: execution lease expired".into())
        } else if same_session {
            self.request(ExecutorRequest::Report {
                generation: entry.generation,
                receipt: entry.receipt,
            })
            .await
        } else {
            self.0
                .recover_report(&entry.actor, entry.generation, entry.receipt)
                .await
        };
        if let Err(error) = result {
            runtime.journal.attempts += 1;
            let terminal = [
                "forbidden:",
                "conflict:",
                "invalid_argument:",
                "not_found:",
                "unavailable: client registration is not active",
                "unavailable: activate the saved workspace",
                "executor operation rejected by server",
            ]
            .iter()
            .any(|prefix| error.starts_with(prefix));
            if !terminal && runtime.journal.attempts < 4 {
                return Ok(());
            }
            runtime.journal.settle()?;
            runtime.journal.output.clear();
            return Err(UNCONFIRMED_DELIVERY.into());
        }
        runtime.journal.settle()?;
        let output = std::mem::take(&mut runtime.journal.output);
        if same_session {
            self.publish(runtime, &output).await?;
        }
        Ok(())
    }

    /// Call while registered; caller owns heartbeat, local UI and cancellation.
    pub async fn execute_pending(
        &self,
        runtime: &mut ProviderRuntime,
        now: u64,
    ) -> Result<usize, String> {
        let clock = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|t| now.max(t.as_millis() as u64))
                .map_err(|_| "invalid client clock")
        };
        runtime.load_journal(clock()?)?;
        if runtime.journal.pending().is_some() {
            self.reconcile(runtime, clock()?).await?;
            return Ok(0);
        }
        let value = self
            .request(ExecutorRequest::Claim {
                generation: runtime.identity().generation,
                limit: 1,
            })
            .await?;
        let mut claims: Vec<ClaimedInstruction> =
            serde_json::from_value(value).map_err(|_| "invalid claimed instructions")?;
        if claims.len() > 1 {
            return Err("executor claim limit exceeded".into());
        }
        let Some(claim) = claims.pop() else {
            return Ok(0);
        };
        let (receipt, output) = runtime.execute(claim, clock()?).await?;
        if runtime.journal.pending().is_some() {
            runtime.journal.output = output;
            self.reconcile(runtime, clock()?).await?;
        } else {
            // Locally rejected commands and already settled replays have no I/O to recover.
            self.request(ExecutorRequest::Report {
                generation: runtime.identity().generation,
                receipt,
            })
            .await?;
        }
        Ok(1)
    }
}
