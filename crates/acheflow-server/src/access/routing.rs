use super::*;
use acheflow_extension_api::{
    client_execution::Capability as C, discovery::Kind, integration::valid_id,
};
use acheflow_media_api::{access::Session, remote_chat::SendRequest, routes::*};
use anchor_transport::chat::{self, Request, Response};
use serde::{Deserialize, Serialize};

pub(super) const PATH: &str = "/api/server-membership/subscriptions/extensions";

fn active(a: &Access, s: &Stream) -> bool {
    a.host.owns(&s.workspace_id)
        && s.project_id.is_some()
        && a.host.active_project_id(&s.workspace_id) == s.project_id
}
fn readable(p: &Principal, q: &Subscription) -> bool {
    let s = &q.stream;
    let op = &s.origin.operation;
    q.cursor.as_ref().is_none_or(|c| c.stream == *s)
        && op.kind == Kind::Event
        && op.schema_version == 1
        && matches!(
            (op.id.as_str(), op.capability),
            ("chat.message", Some(C::ChatRead)) | ("audience.sample", Some(C::AudienceRead))
        )
        && discovery::visible(p, op)
}
fn valid_payload(s: &Stream, e: &Event) -> bool {
    let Some(provider) = s.origin.instance_id.strip_prefix("provider.") else {
        return false;
    };
    match s.origin.operation.capability {
        Some(C::ChatRead) => serde_json::from_value::<
            acheflow_extension_api::interaction::ChatMessage,
        >(e.payload.clone())
        .is_ok_and(|msg| {
            msg.platform == provider && !msg.channel_id.is_empty() && !msg.message_id.is_empty()
        }),
        Some(C::AudienceRead) => serde_json::from_value::<
            acheflow_extension_api::audience::AudienceSample,
        >(e.payload.clone())
        .is_ok_and(|sample| {
            sample.platform == provider
                && !sample.channel_id.is_empty()
                && sample.observed_at_ms >= e.published_at_ms
                && sample.observed_at_ms - e.published_at_ms <= 10000
        }),
        _ => false,
    }
}
async fn live(a: &Access, p: &Principal, s: &Stream, e: &Endpoint) -> bool {
    discovery::local(a, &s.workspace_id, p)
        .await
        .resolve(
            &e.host_id,
            &e.instance_id,
            &e.generation,
            &e.operation,
            now(),
        )
        .is_some()
        && active(a, s)
}
pub(super) async fn serve(a: &Access, p: &Principal, q: &Subscription) -> Option<Page> {
    let s = &q.stream;
    if !readable(p, q) || !active(a, s) || !live(a, p, s, &s.origin).await {
        return None;
    }
    a.host.providers.event_page(q, now())
}
fn executable(p: &Principal, s: &Stream, target: &Endpoint) -> bool {
    // Only telemetry can drive chat. A chat echo cannot become another command.
    s.origin.operation.capability == Some(C::AudienceRead)
        && p.all(&[P::InteractiveManage, P::InteractiveView, P::ServerChatSend])
        && target.operation.kind == Kind::Action
        && target.operation.id == "chat.send"
        && target.operation.schema_version == 1
        && target.operation.capability == Some(C::ChatSend)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::access) struct Authorization {
    pub actor: Session,
    pub stream: Stream,
    pub target: Endpoint,
    pub correlation_id: String,
    pub position: u64,
    pub expires_at_ms: u64,
    pub term: u64,
}
impl Authorization {
    pub(super) fn current(&self, a: &Access) -> bool {
        now() < self.expires_at_ms
            && active(a, &self.stream)
            && a.registry
                .current(&self.actor, now())
                .is_ok_and(|session| executable(&Principal(session), &self.stream, &self.target))
    }
    // A worker can check that the original publication still exists. It never
    // receives the source payload or the right to advance the subscriber cursor.
    pub(super) async fn published(&self, a: &Access) -> bool {
        if self.expires_at_ms <= now()
            || self.actor.device.expires_at_ms <= now()
            || self.position == 0
        {
            return false;
        }
        let q = Subscription {
            stream: self.stream.clone(),
            cursor: Some(Cursor {
                stream: self.stream.clone(),
                after: self.position - 1,
            }),
        };
        serve(a, &Principal(self.actor.clone()), &q)
            .await
            .is_some_and(|page| {
                !page.gap
                    && page.events.first().is_some_and(|e| {
                        e.id == self.correlation_id && e.expires_at_ms >= self.expires_at_ms
                    })
            })
    }
    pub(super) async fn accepts(&self, a: &Access, send: &SendRequest) -> bool {
        let p = Principal(self.actor.clone());
        self.actor.device.expires_at_ms > now()
            && self.expires_at_ms > now()
            && self.target.generation == send.sender.connection_id
            && send.sender.route.as_ref().is_some_and(|r| {
                r.coordinator_id == self.actor.server_id && r.server_id == self.target.host_id
            })
            && executable(&p, &self.stream, &self.target)
            && matches!(
                chat::call(
                    a,
                    &self.stream.workspace_id,
                    &self.stream.origin.host_id,
                    Request::Published {
                        authorization: Box::new(self.clone())
                    }
                )
                .await,
                Ok(Response::Verified { current: true })
            )
            && live(a, &p, &self.stream, &self.target).await
    }
}

fn delivery(s: &Stream, e: &Event, r: &Rule) -> String {
    let bytes =
        serde_json::to_vec(&(&s.workspace_id, &s.project_id, &e.id, &r.id, &r.action_id)).unwrap();
    openssl::sha::sha256(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) async fn handle(
    State(a): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(input): Json<Poll>,
) -> Result<Json<serde_json::Value>, Error> {
    let q = &input.subscription;
    let s = &q.stream;
    let w = &s.workspace_id;
    let authorize = || {
        grant
            .current()
            .filter(|p| {
                active(&a, s)
                    && readable(p, q)
                    && input
                        .rule
                        .as_ref()
                        .is_none_or(|r| executable(p, s, &r.target))
            })
            .ok_or_else(denied)
    };
    let principal = authorize()?;
    let group = a.registry.workspace_group(w).ok_or_else(denied)?;
    let project = s.project_id.as_ref().ok_or_else(denied)?;
    let source = &s.origin.host_id;
    let Response::Events { mut page } = chat::call(
        &a,
        w,
        source,
        Request::Subscribe {
            actor: Box::new(principal.0),
            query: Box::new(q.clone()),
        },
    )
    .await?
    else {
        return Err(denied());
    };
    let mut position = q.cursor.as_ref().map_or(0, |c| c.after);
    if page.gap {
        position = page
            .events
            .first()
            .map_or(page.cursor.after, |e| e.position.saturating_sub(1));
    }
    let time = now();
    if page.cursor.stream != *s
        || page.events.len() > 4
        || page.events.iter().any(|e| {
            position = position.saturating_add(1);
            e.position != position
                || e.id != e.correlation_id
                || e.id.len() != 64
                || !e.id.bytes().all(|b| b.is_ascii_hexdigit())
                || !valid_payload(s, e)
                || e.published_at_ms > time + 10000
                || e.expires_at_ms <= time
                || e.published_at_ms.checked_add(30000) != Some(e.expires_at_ms)
        })
        || position != page.cursor.after
        || a.registry.workspace_group(w) != Some(group.clone())
    {
        return Err(denied());
    }
    let mut commands = Vec::new();
    if let Some(rule) = input.rule.as_ref() {
        if page.events.len() > 1 {
            page.events.truncate(1);
            page.cursor.after = page.events[0].position;
            page.more = true;
        }
        if !valid_id(&rule.id, 96)
            || !valid_id(&rule.action_id, 96)
            || rule.text.trim().is_empty()
            || rule.text.len() > 8192
        {
            return Err(Error(422, "Invalid route action."));
        }
        let dispatch = workspace_quorum::chat_dispatch(&a, w).await?;
        if dispatch.project_id != *project || dispatch.scope.0 != group.network_id {
            return Err(denied());
        }
        let p = authorize()?;
        if !page.gap {
            for event in &page.events {
                let auth = Authorization {
                    actor: p.0.clone(),
                    stream: s.clone(),
                    target: rule.target.clone(),
                    correlation_id: event.id.clone(),
                    position: event.position,
                    expires_at_ms: event.expires_at_ms.min(p.0.device.expires_at_ms),
                    term: dispatch.scope.1,
                };
                let delivery_id = delivery(s, event, rule);
                let id = format!("{}:route-{delivery_id}", event.published_at_ms);
                let status = match dispatch.ledger.receipt(&delivery_id, now()) {
                    Some(status) => status,
                    None => remote_chat::route(&a, auth, id.clone(), rule.text.clone())?,
                };
                commands.push(serde_json::json!({
                    "id":id,
                    "delivery_id":delivery_id,
                    "correlation_id":event.id,
                    "expires_at_ms":event.expires_at_ms.min(p.0.device.expires_at_ms),
                    "target":rule.target,
                    "outcome":status
                }));
            }
        }
    }
    authorize()?;
    Ok(Json(serde_json::json!({"page":page,"commands":commands})))
}

pub(super) const RECEIPT: &str = "/api/server-membership/subscriptions/extensions/receipt";

pub(super) async fn receipt(
    State(a): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(q): Json<ReceiptQuery>,
) -> Result<Json<serde_json::Value>, Error> {
    let check = || {
        grant
            .current()
            .is_some_and(|p| p.all(&[P::InteractiveManage, P::InteractiveView, P::ServerChatSend]))
            && a.host.active_project_id(&q.workspace_id).as_ref() == Some(&q.project_id)
    };
    if !check()
        || q.delivery_id.len() != 64
        || !q.delivery_id.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(denied());
    }
    let d = workspace_quorum::chat_dispatch(&a, &q.workspace_id).await?;
    if !check() || d.project_id != q.project_id {
        return Err(denied());
    }
    let outcome = d.ledger.receipt(&q.delivery_id, now()).unwrap_or(Some(
        acheflow_media_api::remote_chat::SendOutcome::Unknown {},
    ));
    Ok(Json(
        serde_json::json!({"delivery_id":q.delivery_id,"outcome":outcome}),
    ))
}
