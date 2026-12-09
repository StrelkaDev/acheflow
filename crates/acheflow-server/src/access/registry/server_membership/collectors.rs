use super::*;
use acheflow_extension_api::integration::{valid_id, valid_provider_id};
use acheflow_media_api::server_membership::{ChatCollectorLease, ChatCollectorRequest};
use std::time::Duration;
use tokio::time::Instant;

const HOLD: Duration = Duration::from_secs(12);
const MAX_ACTIVE: usize = 256;
const MAX_PER_SERVER: usize = 8;

pub(in crate::access::registry) struct Collectors {
    available_after: Instant,
    active: HashMap<(String, String), Assignment>,
}

struct Assignment {
    server: String,
    worker: String,
    generation: String,
    until: Instant,
}

impl Collectors {
    pub(in crate::access::registry) fn after_open(has_membership_history: bool) -> Self {
        // A worker on another machine may still be using an assignment from before restart.
        let now = Instant::now();
        Self {
            available_after: if has_membership_history {
                now + HOLD
            } else {
                now
            },
            active: HashMap::new(),
        }
    }

    fn claim(
        &mut self,
        server: String,
        request: ChatCollectorRequest,
        now: Instant,
    ) -> Result<ChatCollectorLease> {
        let busy = || {
            Error(
                409,
                "Chat collection is assigned to another executor or unavailable.",
            )
        };
        if now < self.available_after {
            return Err(busy());
        }
        self.active.retain(|_, assignment| assignment.until > now);
        let key = (request.provider, request.channel_id);
        if let Some(assignment) = self.active.get_mut(&key) {
            if assignment.server != server
                || assignment.worker != request.worker_id
                || request
                    .generation
                    .as_ref()
                    .is_some_and(|generation| generation != &assignment.generation)
            {
                return Err(busy());
            }
            assignment.until = now + HOLD;
            return Ok(lease(&assignment.generation));
        }
        if request.generation.is_some() {
            return Err(busy());
        }
        if self.active.len() >= MAX_ACTIVE
            || self
                .active
                .values()
                .filter(|assignment| assignment.server == server)
                .count()
                >= MAX_PER_SERVER
        {
            return Err(busy());
        }
        let generation = random(16)?;
        let result = lease(&generation);
        self.active.insert(
            key,
            Assignment {
                server,
                worker: request.worker_id,
                generation,
                until: now + HOLD,
            },
        );
        Ok(result)
    }
    pub(super) fn owns(&self, server: &str, request: &ChatCollectorRequest, now: Instant) -> bool {
        self.active
            .get(&(request.provider.clone(), request.channel_id.clone()))
            .is_some_and(|assignment| {
                assignment.until > now
                    && assignment.server == server
                    && assignment.worker == request.worker_id
                    && request.generation.as_deref() == Some(assignment.generation.as_str())
            })
    }
}

fn lease(generation: &str) -> ChatCollectorLease {
    // The executor stops early, leaving time for cancellation before a replacement starts.
    ChatCollectorLease {
        generation: generation.into(),
        valid_for_ms: 10_000,
    }
}

impl Registry {
    pub(in crate::access) fn claim_chat_collector(
        &self,
        peer_token: Option<&str>,
        request: ChatCollectorRequest,
    ) -> Result<ChatCollectorLease> {
        if !valid_provider_id(&request.provider)
            || !valid_id(&request.channel_id, 128)
            || !request
                .worker_id
                .strip_prefix("server-")
                .is_some_and(|id| hexadecimal(id, 32))
            || request
                .generation
                .as_ref()
                .is_some_and(|generation| !hexadecimal(generation, 32))
        {
            return Err(Error(400, "Invalid chat collector identity."));
        }
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let server = match peer_token {
            Some(token) => membership.authenticated_peer(token)?.id.clone(),
            None => inner.disk.server_id.clone(),
        };
        inner.collectors.claim(server, request, Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(worker: &str, generation: Option<String>) -> ChatCollectorRequest {
        ChatCollectorRequest {
            provider: "fixture".into(),
            channel_id: "channel".into(),
            worker_id: worker.into(),
            generation,
        }
    }

    #[test]
    fn renewals_keep_one_owner_and_expired_generations_cannot_take_over() {
        let mut table = Collectors::after_open(false);
        let start = table.available_after;
        let first = table
            .claim("live".into(), request("worker-a", None), start)
            .unwrap();
        assert!(
            table
                .claim("relay".into(), request("worker-a", None), start)
                .is_err()
        );
        assert!(
            table
                .claim("live".into(), request("worker-b", None), start)
                .is_err()
        );
        assert!(
            table
                .claim(
                    "live".into(),
                    request("worker-a", Some("expired".into())),
                    start
                )
                .is_err()
        );

        let renewal = start + Duration::from_secs(2);
        let renewed = table
            .claim(
                "live".into(),
                request("worker-a", Some(first.generation.clone())),
                renewal,
            )
            .unwrap();
        assert_eq!(renewed.generation, first.generation);
        let expired = renewal + HOLD;
        assert!(
            table
                .claim(
                    "live".into(),
                    request("worker-a", Some(first.generation.clone())),
                    expired
                )
                .is_err()
        );
        let takeover = table
            .claim("relay".into(), request("worker-b", None), expired)
            .unwrap();
        assert_ne!(takeover.generation, first.generation);
        assert!(
            table
                .claim(
                    "live".into(),
                    request("worker-a", Some(first.generation)),
                    expired
                )
                .is_err()
        );
    }

    #[test]
    fn a_reopened_coordinator_waits_out_previous_assignments() {
        let before = Instant::now();
        let mut table = Collectors::after_open(true);
        assert!(table.available_after >= before + HOLD);
        assert!(
            table
                .claim("relay".into(), request("worker-b", None), before)
                .is_err()
        );
        assert!(
            table
                .claim(
                    "relay".into(),
                    request("worker-b", None),
                    table.available_after
                )
                .is_ok()
        );
    }
}
