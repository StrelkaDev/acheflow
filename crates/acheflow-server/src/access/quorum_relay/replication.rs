use super::*;
use crate::quorum::replication::{
    MAX_FRAME_WIRE_BYTES, ReplicationDelivery, ReplicationRequest, SealedFrame,
};

pub(in crate::access) const REPLICATION_PATH: &str = "/api/server-membership/quorum-replication";

impl Queued for SealedFrame {
    const MAX_ROWS: usize = 96;
    const MAX_PER_SENDER: usize = 16;
    const POLL_LIMIT: usize = 2;

    fn route(&self) -> Route<'_> {
        let h = &self.header;
        Route {
            id: &h.id,
            group: &h.group,
            sender: &h.sender_id,
            recipient: &h.recipient_id,
            expires: h.expires_at_ms,
        }
    }

    fn proof(&self) -> &DirectoryAttestation {
        &self.proof
    }
}

impl Scope {
    pub(super) fn verify_frame(&self, frame: &SealedFrame, time: u64) -> Result<(), Error> {
        let header = &frame.header;
        if !header.valid_at(frame.ciphertext.len(), time) {
            return Err(invalid());
        }
        for id in [&header.sender_id, &header.recipient_id] {
            if self.voter_key(id).is_none() || !self.roster.quorum_agreement_keys.contains_key(id) {
                return Err(forbidden());
            }
        }
        let key = self.voter_key(&header.sender_id).ok_or_else(forbidden)?;
        verify_relay_signature(
            key,
            &frame.proof,
            &frame.signing_bytes().map_err(|_| invalid())?,
        )
    }
}

pub(super) fn routes() -> Router<Arc<Access>> {
    Router::new().route(
        REPLICATION_PATH,
        post(relay).layer(DefaultBodyLimit::max(MAX_FRAME_WIRE_BYTES)),
    )
}

async fn relay(
    State(access): State<Arc<Access>>,
    Json(request): Json<ReplicationRequest>,
) -> Result<Response, Error> {
    let local = access.server_id();
    let time = now();
    match request {
        ReplicationRequest::Submit(frame) => {
            let scope = Scope::load(&access, &frame.header.group)?;
            scope.anchor_key(&local)?;
            scope.verify_frame(&frame, time)?;
            access.replication_relay.submit(frame, time)?;
            Ok(StatusCode::ACCEPTED.into_response())
        }
        ReplicationRequest::Poll(poll) => {
            let proof_bytes = poll.body.signing_bytes().map_err(|_| invalid())?;
            let body = poll.body.0;
            let scope = Scope::load(&access, &body.group)?;
            let key = scope.anchor_key(&local)?;
            validate_poll(&body, &local, time, SealedFrame::POLL_LIMIT)?;
            scope.verify_poll_signature(&body, &poll.proof, &proof_bytes)?;
            let frames = access.replication_relay.poll(&body, &scope, time)?;
            let delivery = ReplicationDelivery {
                group: body.group,
                anchor_id: local,
                recipient_id: body.recipient_id,
                nonce: body.nonce,
                frames,
            };
            let proof = access
                .registry
                .sign_quorum_message(key, &delivery.signing_bytes().map_err(|_| unavailable())?)?;
            Ok(Json(Signed {
                body: delivery,
                proof,
            })
            .into_response())
        }
    }
}
