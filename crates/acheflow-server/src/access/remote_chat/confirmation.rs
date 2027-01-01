//! Non-voting networks only have an outbound poll from each member.
//! Hold a durably taken job until its issuer answers a fresh challenge.
//! Losing this volatile state can yield Unknown, never a second dispatch.
use super::*;
use acheflow_media_api::remote_chat::{Challenge, Confirmation};

#[derive(Default)]
pub(super) struct Checks(BTreeMap<String, Pending>);
struct Pending {
    source: String,
    work: AssignedSend,
    until: Instant,
}

pub(super) fn answer(access: &Access, node: &mut Node) -> Vec<Confirmation> {
    std::mem::take(&mut node.challenges)
        .into_iter()
        .take(BATCH)
        .filter_map(|q| {
            let e = node.history.iter().find(|e| {
                e.send.request_id() == q.request_id
                    && e.outcome.is_none()
                    && e.expires_at_ms > now()
                    && broker::send_fingerprint(&e.send) == q.fingerprint
            })?;
            let (actor, epoch) = e.subject.as_ref()?;
            (actor.project_id == node.project_id
                && access.registry.attest(actor, now()) == Some(*epoch)
                && permits(actor, &e.send))
            .then(|| Confirmation {
                nonce: q.nonce,
                actor: actor.clone(),
            })
        })
        .collect()
}
impl Checks {
    pub(super) fn exchange(
        &mut self,
        a: &Access,
        issuer: impl Fn(&AssignedSend) -> Option<String>,
        peer: &str,
        replies: Vec<Confirmation>,
        page: &mut ExchangePage,
    ) {
        let current = Instant::now();
        self.0.retain(|_, p| {
            p.until > current
                && p.work.expires_at_ms > now()
                && p.work.workspace_id == page.workspace_id
                && p.work.project_id == page.project_id
                && issuer(&p.work).as_ref() == Some(&p.source)
        });
        for reply in replies {
            if let Some(p) = self.0.get_mut(&reply.nonce)
                && p.source == peer
                && reply.actor.server_id == peer
                && reply.actor.project_id == page.project_id
                && p.work.subject.is_none()
                && permits(&reply.actor, &p.work.send)
            {
                p.work.subject = Some(Box::new(reply.actor));
                p.until = current + Duration::from_secs(2);
            }
        }
        for mut work in std::mem::take(&mut page.take) {
            let Some(source) = issuer(&work) else {
                continue;
            };
            if source == a.server_id() {
                work.subject = subject(a, &page.workspace_id, peer, &work.send).map(Box::new);
                page.take.push(work);
            } else if self.0.len() < MAX_OUTBOX {
                self.0.insert(
                    acheflow_media_api::workspace::new_token(),
                    Pending {
                        source,
                        work,
                        until: current + Duration::from_secs(6),
                    },
                );
            }
        }
        let mut ready = Vec::new();
        for (nonce, p) in &self.0 {
            if p.source == peer && p.work.subject.is_none() && page.challenges.len() < BATCH {
                page.challenges.push(Challenge {
                    nonce: nonce.clone(),
                    request_id: p.work.send.request_id().into(),
                    fingerprint: broker::send_fingerprint(&p.work.send),
                });
            }
            if p.work.subject.is_some()
                && p.work.send.route().is_some_and(|r| r.server_id == peer)
                && ready.len() + page.take.len() < BATCH
            {
                ready.push(nonce.clone());
            }
        }
        for nonce in ready {
            if let Some(p) = self.0.remove(&nonce) {
                page.take.push(p.work);
            }
        }
    }
}
