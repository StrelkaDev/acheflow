//! Native provider reactor. Dropping a pending turn cancels its HTTP/WebSocket I/O.
use crate::transport::{self, Secrets};
use acheflow_control::extensions::{Guest, GuestManifest};
use acheflow_extension_api::{client_execution::*, integration::ExecutionSide};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest},
};

mod device;
mod journal;
pub use device::PulseCounter;

pub fn journal_error(error: &str) -> bool {
    matches!(error, journal::INVALID | journal::IO)
}

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
#[cfg(test)]
#[path = "runtime_stream_tests.rs"]
mod stream_tests;

pub struct Identity {
    pub workspace_id: String,
    pub client_id: String,
    pub generation: u64,
    pub connection: Connection,
}
/// Owns credentials, local storage and sockets for exactly one workspace/account.
/// No Debug/Serialize implementation: copying this state into server payloads is forbidden.
type AccountSink = Box<dyn Fn(&Identity, &Secrets, &Value) -> Result<(), String> + Send + Sync>;
pub struct ProviderRuntime {
    links: acheflow_extension_api::dependency::Locks,
    libraries: BTreeMap<String, crate::catalog::Installed>,
    manifest: GuestManifest,
    host: acheflow_extension_api::parts::ExecutionHost,
    guest: Guest,
    identity: Identity,
    config: BTreeMap<String, String>,
    secrets: Secrets,
    storage: Value,
    socket: Option<Socket>,
    stream: Option<crate::stream::Stream>,
    pub(crate) journal: journal::Journal,
    account_sink: Option<AccountSink>,
    account_fault: bool,
    pulse: std::sync::Weak<PulseCounter>,
    action_phase: u8,
    action_writes: usize,
}
impl ProviderRuntime {
    pub fn new(
        manifest: GuestManifest,
        module: &[u8],
        identity: Identity,
        config: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Self::new_for_host(
            manifest,
            module,
            identity,
            config,
            acheflow_extension_api::parts::ExecutionHost::Client,
        )
    }
    pub fn new_for_host(
        manifest: GuestManifest,
        module: &[u8],
        identity: Identity,
        config: BTreeMap<String, String>,
        host: acheflow_extension_api::parts::ExecutionHost,
    ) -> Result<Self, String> {
        manifest.require_host(host)?;
        if manifest.capabilities.iter().any(|c| c == "device_action")
            && (host != acheflow_extension_api::parts::ExecutionHost::Client
                || manifest.selected_host() != Some(host)
                || !manifest.services.is_empty()
                || manifest
                    .capabilities
                    .iter()
                    .any(|c| !matches!(c.as_str(), "channel" | "device_action"))
                || !manifest.descriptors.iter().any(|d| {
                    d.kind == acheflow_extension_api::discovery::Kind::Action
                        && d.id == "interaction.trigger"
                        && d.schema_version == 1
                }))
        {
            return Err("Invalid local cue declaration".into());
        }
        manifest.validate()?;
        let config = manifest.settings_config(&config);
        if manifest.execution_side != ExecutionSide::Client
            || manifest.id != identity.connection.provider
            || identity.generation == 0
        {
            return Err("invalid client execution identity".into());
        }
        let guest = Guest::load_part(module, &manifest)?;
        Ok(Self {
            links: Default::default(),
            libraries: Default::default(),
            manifest,
            host,
            guest,
            identity,
            config,
            secrets: Default::default(),
            storage: Value::Null,
            socket: None,
            stream: None,
            journal: Default::default(),
            account_sink: None,
            account_fault: false,
            pulse: Default::default(),
            action_phase: 0,
            action_writes: 0,
        })
    }
    pub(crate) fn set_account_sink(&mut self, sink: AccountSink) {
        self.account_sink = Some(sink);
    }
    pub fn account_storage_available(&self) -> bool {
        !self.account_fault
    }
    fn checkpoint_account(&mut self) -> Result<(), String> {
        if self.account_fault {
            return Err("account_storage_unavailable".into());
        }
        if self
            .account_sink
            .as_ref()
            .is_some_and(|sink| sink(&self.identity, &self.secrets, &self.storage).is_err())
        {
            self.account_fault = true;
            return Err("account_storage_unavailable".into());
        }
        Ok(())
    }
    pub(crate) fn account_state(&self) -> crate::local::LocalState {
        crate::local::LocalState {
            secrets: self.secrets.clone(),
            storage: self.storage.clone(),
        }
    }
    pub(crate) fn restore_server(
        &mut self,
        secrets: Secrets,
        storage: Value,
    ) -> Result<(), String> {
        if secrets.len() > 32
            || secrets.iter().any(|(key, value)| {
                !self.manifest.secret_fields.contains_key(key) || value.len() > 8192
            })
            || serde_json::to_vec(&storage)
                .map_err(|_| "Invalid account state.")?
                .len()
                > 65536
        {
            return Err("Invalid server account state.".into());
        }
        self.restore_local(secrets, storage);
        Ok(())
    }
    /// Used by local OAuth exchange/credential vault adapters only, never an MCP tool.
    pub fn capture_credentials(&mut self, payload: &mut Value) -> Result<(), String> {
        transport::capture(
            payload,
            &serde_json::to_value(&self.manifest.secret_fields)
                .map_err(|_| "invalid credential mapping")?,
            &mut self.secrets,
        )?;
        self.checkpoint_account()
    }
    pub fn execution_host(&self) -> acheflow_extension_api::parts::ExecutionHost {
        self.host
    }
    /// Configure before the first claim. Scope by the authenticated server, never a token.
    pub fn enable_execution_journal(
        &mut self,
        root: std::path::PathBuf,
        server: &str,
    ) -> Result<(), String> {
        self.journal.configure(root, server)
    }
    pub(crate) fn load_journal(&mut self, now: u64) -> Result<(), String> {
        self.journal.load(&self.identity, now, false)
    }
    pub fn identity(&self) -> &Identity {
        &self.identity
    }
    /// A discovered channel replaces the old registration with a new generation.
    pub fn select_connection(&mut self, connection: Connection) -> Result<(), String> {
        if connection.provider != self.manifest.id {
            return Err("provider identity mismatch".into());
        }
        self.journal.reset_session();
        self.pulse = Default::default();
        self.identity.connection = connection;
        self.identity.generation = self
            .identity
            .generation
            .checked_add(1)
            .ok_or("generation exhausted")?;
        Ok(())
    }
    pub(crate) fn restore_local(&mut self, secrets: Secrets, storage: Value) {
        self.secrets = secrets;
        self.storage = storage;
    }
    pub async fn prepare_action(&mut self, now: u64) -> Result<bool, String> {
        self.action_phase = 1;
        let output = self
            .turn(
                json!({"type":"prepare_action","channel_id":self.identity.connection.channel_id,"stream_id":self.identity.connection.stream_id}),
                now,
            )
            .await?;
        Ok(output.iter().any(|e| {
            e["type"] == "channel"
                && e["channel"]["id"] == self.identity.connection.channel_id
                && e["channel"]["capabilities"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|c| c == "chat.send"))
        }))
    }
    /// Resolve only explicitly enabled, consented installations from this device.
    /// Library instances get no account state, network transport or device permits.
    pub fn link_libraries(
        &mut self,
        catalog: &crate::catalog::ClientCatalog,
        settings: &BTreeMap<String, acheflow_media_api::workspace::ExtensionSettings>,
    ) -> Result<acheflow_extension_api::dependency::Plan, String> {
        use acheflow_extension_api::dependency::Catalog;
        self.links.clear();
        self.libraries.clear();
        let mut graph = Catalog {
            host: self.host,
            installed: catalog
                .installed
                .iter()
                .map(|(k, v)| (k.clone(), &v.manifest))
                .collect(),
            active: settings
                .iter()
                .filter(|(_, s)| s.enabled)
                .map(|(k, _)| k.clone())
                .collect(),
            locks: settings
                .iter()
                .map(|(k, s)| (k.clone(), s.dependencies.clone()))
                .collect(),
        };
        graph.active.insert(self.manifest.id.clone());
        graph
            .installed
            .insert(self.manifest.id.clone(), &self.manifest);
        let plan = graph.resolve(&self.manifest.id)?;
        let mut libraries = BTreeMap::new();
        for key in &plan.order {
            if key == &self.manifest.id {
                continue;
            }
            let installed = &catalog.installed[key];
            Guest::load_part(&installed.module, &installed.manifest)?;
            libraries.insert(key.clone(), installed.clone());
        }
        self.libraries = libraries;
        self.links = plan
            .edges
            .get(&self.manifest.id)
            .cloned()
            .unwrap_or_default();
        Ok(plan)
    }
    pub async fn turn(&mut self, input: Value, now: u64) -> Result<Vec<Value>, String> {
        self.checkpoint_account()?;
        if self
            .manifest
            .dependencies
            .requires
            .iter()
            .any(|(key, r)| !r.optional && !self.links.contains_key(key))
        {
            return Err("required library not linked".into());
        }
        let turn_started = std::time::Instant::now();
        let mut pending = VecDeque::from([input]);
        let mut output = vec![];
        let mut turns = 0;
        while let Some(mut input) = pending.pop_front() {
            turns += 1;
            if turns > 512 {
                return Err("client event queue exceeded".into());
            }
            if input["type"] == "entry" {
                let call =
                    serde_json::from_value(input["call"].clone()).map_err(|_| "invalid entry")?;
                let entry = self.manifest.resolve_entry(&call, &self.config)?;
                input = json!({"type":"entry","entry":entry,"call":call});
            }
            input["execution_host"] = json!(self.host);
            input["api_version"] = json!(acheflow_extension_api::API_VERSION);
            input["workspace_id"] = json!(self.identity.workspace_id);
            input["extension_id"] = json!(self.manifest.id);
            input["instance_id"] = json!(self.identity.generation.to_string());
            input["now_ms"] = json!(now.saturating_add(
                turn_started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
            ));
            input["config"] = json!(self.config);
            input["storage"] = self.storage.clone();
            input["secrets"] = json!(self.secrets.keys().collect::<Vec<_>>());
            if !self.links.is_empty() {
                input["dependencies"] = json!(self.links);
            }
            for effect in self.guest.call(input)? {
                match effect["type"].as_str() {
                    Some("service_call") => {
                        let key = effect["feature"]
                            .as_str()
                            .ok_or("missing service feature")?;
                        let binding = self.links.get(key).ok_or("undeclared service")?;
                        let library = self
                            .libraries
                            .get(&binding.provider)
                            .ok_or("library unavailable")?;
                        let result = acheflow_control::extensions::service(
                            &library.module,
                            &library.manifest,
                            &self.manifest.id,
                            binding,
                            &effect["value"],
                        )?;
                        pending.push_back(
                            json!({"type":"service_result","feature":key,"value":result}),
                        );
                    }
                    Some("websocket" | "http_stream") if self.action_phase != 0 => {
                        return Err("Subscriptions are forbidden for personal actions.".into());
                    }
                    Some("http") => {
                        if self.action_phase != 0
                            && !matches!(effect["method"].as_str().unwrap_or("GET"), "GET" | "HEAD")
                        {
                            if self.action_phase == 1 || self.action_writes != 0 {
                                return Err("Personal action write is not permitted.".into());
                            }
                            self.action_writes += 1;
                        }
                        let result = transport::http(&effect, &self.manifest, &mut self.secrets).await.unwrap_or_else(|_|json!({"type":"http_result","id":effect["id"],"status":0,"payload":null,"error":"platform request interrupted"}));
                        self.checkpoint_account()?;
                        pending.push_back(result);
                    }
                    Some("websocket") => {
                        if effect["close"] == true {
                            self.socket = None;
                            continue;
                        }
                        let result = self.websocket(&effect).await;
                        pending.push_back(
                            result.unwrap_or_else(|_| json!({"type":"websocket_closed"})),
                        );
                    }
                    Some("http_stream") => {
                        if let Some(event) = self.stream_effect(&effect).await? {
                            pending.push_back(event);
                        }
                    }
                    Some("entry") => {
                        let update = self.manifest.entry_update(&effect, &self.config)?;
                        output.push(json!({"type":"entry","update":update}));
                    }
                    Some("storage") => {
                        if serde_json::to_vec(&effect["value"])
                            .map_err(|_| "invalid storage")?
                            .len()
                            > 65536
                        {
                            return Err("local storage exceeds 64 KiB".into());
                        }
                        self.storage = effect["value"].clone();
                        self.checkpoint_account()?;
                    }
                    // Authorization panels/status remain local. Bridge forwarding is typed.
                    Some("scene") => {
                        return Err("client provider cannot modify server scenes".into());
                    }
                    _ => output.push(effect),
                }
                if output.len() > 512 {
                    return Err("client output queue exceeded".into());
                }
            }
        }
        Ok(output)
    }
    async fn stream_effect(&mut self, effect: &Value) -> Result<Option<Value>, String> {
        if effect["close"] == true {
            self.stream = None;
            return Ok(None);
        }
        if effect["read"] == true {
            self.stream
                .as_mut()
                .ok_or("stream unavailable")?
                .resume(&effect["id"])?;
            return Ok(None);
        }
        self.stream = None;
        let (stream, event) = crate::stream::Stream::open(effect, &self.manifest, &self.secrets)
            .await
            .unwrap_or_else(|error| (None, crate::stream::open_failure(&effect["id"], &error)));
        self.stream = stream;
        Ok(Some(event))
    }
    async fn websocket(&mut self, effect: &Value) -> Result<Value, String> {
        let operation = async {
            if let Some(payload) = effect.get("send") {
                let payload = transport::resolve(payload, &self.secrets)?;
                self.socket
                    .as_mut()
                    .ok_or("socket unavailable")?
                    .send(Message::Text(
                        serde_json::to_string(&payload)
                            .map_err(|_| "invalid socket JSON")?
                            .into(),
                    ))
                    .await
                    .map_err(|_| "socket send failed")?;
                return Ok(json!({"type":"websocket_sent","id":effect["id"]}));
            }
            let url = transport::allowed_url(
                effect["url"].as_str().ok_or("missing socket URL")?,
                &self.manifest,
                true,
            )?;
            let mut request = url
                .as_str()
                .into_client_request()
                .map_err(|_| "invalid socket request")?;
            let headers = transport::resolve(&effect["headers"], &self.secrets)?;
            if let Some(headers) = headers.as_object() {
                if headers.len() > 32 {
                    return Err("too many socket headers".into());
                }
                for (name, value) in headers {
                    transport::validate_header(name)?;
                    let name = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(
                        name.as_bytes(),
                    )
                    .map_err(|_| "invalid socket header")?;
                    let value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(
                        value.as_str().ok_or("invalid socket header")?,
                    )
                    .map_err(|_| "invalid socket header")?;
                    request.headers_mut().insert(name, value);
                }
            }
            let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                .max_message_size(Some(1024 * 1024))
                .max_frame_size(Some(1024 * 1024));
            let (socket, _) =
                tokio_tungstenite::connect_async_with_config(request, Some(config), false)
                    .await
                    .map_err(|_| "socket connection failed")?;
            self.socket = Some(socket);
            Ok(json!({"type":"websocket_open"}))
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), operation)
            .await
            .map_err(|_| "socket timed out".to_owned())?
    }
    /// Waits only for transport input. Safe to select against an idle wakeup.
    /// Process the returned event with `turn` outside that select: guest effects
    /// may perform HTTP and must not be cancelled by the idle timer.
    pub async fn receive_event(&mut self) -> Result<Option<Value>, String> {
        tokio::select! {
            input = Self::receive_socket(&mut self.socket) => input,
            input = crate::stream::receive(&mut self.stream) => Ok(Some(input)),
        }
    }
    pub async fn receive(&mut self, now: u64) -> Result<Vec<Value>, String> {
        let waiting_since = std::time::Instant::now();
        match self.receive_event().await? {
            Some(input) => {
                self.turn(
                    input,
                    now.saturating_add(
                        waiting_since
                            .elapsed()
                            .as_millis()
                            .min(u128::from(u64::MAX)) as u64,
                    ),
                )
                .await
            }
            None => Ok(vec![]),
        }
    }
    async fn receive_socket(active: &mut Option<Socket>) -> Result<Option<Value>, String> {
        let Some(socket) = active.as_mut() else {
            return std::future::pending().await;
        };
        let input = match socket.next().await {
            Some(Ok(Message::Text(text))) => {
                json!({"type":"websocket","payload":serde_json::from_str::<Value>(&text).map_err(|_|"invalid socket JSON")?})
            }
            Some(Ok(Message::Ping(value))) => {
                socket
                    .send(Message::Pong(value))
                    .await
                    .map_err(|_| "socket pong failed")?;
                return Ok(None);
            }
            Some(Ok(_)) => return Ok(None),
            _ => {
                *active = None;
                json!({"type":"websocket_closed"})
            }
        };
        Ok(Some(input))
    }
    fn validate_instruction(&self, claim: &ClaimedInstruction, now: u64) -> Result<(), String> {
        let i = &claim.instruction;
        let local = &self.identity;
        if (&i.workspace_id, &i.client_id, i.generation)
            != (&local.workspace_id, &local.client_id, local.generation)
        {
            return Err("instruction belongs to another client session".into());
        }
        let c = &local.connection;
        if i.connection_id != c.id || i.connection.id != c.id {
            return Err("instruction belongs to another connection".into());
        }
        if (
            &i.connection.provider,
            &i.connection.account_id,
            &i.connection.channel_id,
        ) != (&c.provider, &c.account_id, &c.channel_id)
        {
            return Err("instruction account/channel identity mismatch".into());
        }
        if i.state != InstructionState::InFlight || claim.lease == 0 {
            return Err("instruction has no execution lease".into());
        }
        if i.created_at_ms > now.saturating_add(10_000)
            || i.created_at_ms.saturating_add(INTENT_RETENTION_MS) <= now
        {
            return Err("instruction intent time is invalid".into());
        }
        if i.expires_at_ms <= now
            || i.expires_at_ms > now.saturating_add(MAX_INSTRUCTION_LIFETIME_MS)
        {
            return Err("instruction expiry is invalid".into());
        }
        let capability = &i.action.capability();
        if !self.manifest.allows_action(i.action.name()) {
            return Err("action is not declared by the selected extension part".into());
        }
        if !c.capabilities.contains(capability) || !i.connection.capabilities.contains(capability) {
            return Err("instruction capability is not allowed locally".into());
        }
        Ok(())
    }
    /// Reserve before any I/O. Uncertain writes are never retried automatically.
    pub async fn execute(
        &mut self,
        claim: ClaimedInstruction,
        now: u64,
    ) -> Result<(ExecutionReceipt, Vec<Value>), String> {
        let started = std::time::Instant::now();
        let i = &claim.instruction;
        self.load_journal(now)?;
        if let Some(receipt) = self.journal.replay(&claim)? {
            return Ok((receipt, vec![]));
        }
        let authorized = self.validate_instruction(&claim, now).is_ok();
        let mut receipt = ExecutionReceipt {
            instruction_id: i.id.clone(),
            lease: claim.lease,
            outcome: ExecutionOutcome::Rejected,
            external_id: None,
        };
        let name = i.action.name();
        if !authorized
            || !self
                .manifest
                .subscriptions
                .iter()
                .any(|subscription| subscription == name)
        {
            return Ok((receipt, vec![]));
        }
        let channel = &self.identity.connection.channel_id;
        let input = match &i.action {
            ClientAction::SendChat { text } if !text.trim().is_empty() && text.len() <= 8192 => {
                json!({"type":"command","name":name,"channel_id":channel,"request_id":i.id,"text":text})
            }
            ClientAction::TriggerInteraction { id } => {
                let Some((provider, interaction)) = id.split_once(':') else {
                    return Ok((receipt, vec![]));
                };
                if provider != self.identity.connection.provider
                    || !acheflow_extension_api::integration::valid_id(interaction, 128)
                {
                    return Ok((receipt, vec![]));
                }
                json!({"type":"command","name":name,"channel_id":channel,"request_id":i.id,"interaction_id":interaction})
            }
            _ => return Ok((receipt, vec![])),
        };
        receipt.outcome = ExecutionOutcome::Unknown;
        self.journal.load(&self.identity, now, true)?;
        if let Some(receipt) = self.journal.replay(&claim)? {
            return Ok((receipt, vec![]));
        }
        self.journal.reserve(&claim, &receipt)?;
        if self.action_phase != 0 {
            self.action_phase = 2;
        }
        let remaining = std::time::Duration::from_millis(
            i.expires_at_ms
                .saturating_sub(now)
                .min(MAX_INSTRUCTION_LIFETIME_MS),
        );
        let output = match tokio::time::timeout(remaining, self.turn(input, now)).await {
            Ok(Ok(output)) => output,
            _ => return Ok((receipt, vec![])),
        };
        if self
            .manifest
            .capabilities
            .iter()
            .any(|c| c == "device_action")
        {
            receipt.outcome = self.apply_pulse(&claim, &output, started.elapsed(), remaining);
            self.journal.finish(&receipt)?;
            return Ok((receipt, vec![]));
        }
        if let Some(effect) = output.iter().find(|e| {
            e["type"] == "delivery"
                && e["request_id"] == i.id
                && e["channel_id"] == self.identity.connection.channel_id
        }) {
            receipt.outcome = match effect["sent"].as_bool() {
                Some(true) => ExecutionOutcome::Sent,
                Some(false) => ExecutionOutcome::Failed,
                None => ExecutionOutcome::Unknown,
            };
            receipt.external_id = effect["external_id"]
                .as_str()
                .filter(|id| acheflow_extension_api::integration::valid_id(id, 256))
                .map(str::to_owned);
        }
        self.journal.finish(&receipt)?;
        Ok((receipt, output))
    }
}
