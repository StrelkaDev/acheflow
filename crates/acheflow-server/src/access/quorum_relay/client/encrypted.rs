use super::*;
use crate::access::quorum_relay::REPLICATION_PATH;
use crate::quorum::replication::{
    Header, MAX_FRAME_WIRE_BYTES, ReplicationDelivery, ReplicationPeer, ReplicationPoll,
    ReplicationRequest, SealedFrame,
};

const MAX_FRAME_BATCH: usize = 8;

pub struct ReceivedFrame {
    pub header: Header,
    pub data: Vec<u8>,
    pub receipts: Vec<Receipt>,
}

impl Client {
    /// A retry should resend the same sealed frame and ID.
    pub async fn submit_replication(
        &self,
        voter: &impl Voter,
        frame: &SealedFrame,
    ) -> io::Result<String> {
        let request = ReplicationRequest::Submit(frame.clone());
        self.upload(
            voter,
            &frame.header.group,
            &frame.header.sender_id,
            REPLICATION_PATH,
            &request,
            |scope| scope.verify_frame(frame, now()).map_err(to_io),
        )
        .await
    }

    /// Retrieve a bounded batch of verified frames and decrypt them locally.
    /// Pass the receipts back only after consuming the frame.
    pub async fn poll_replication(
        &self,
        voter: &(impl Voter + ReplicationPeer),
        group: &WorkspaceGroup,
        receipts: &[Receipt],
    ) -> io::Result<Vec<ReceivedFrame>> {
        let (local, scope) = view(voter, group)?;
        let replies = stream::iter(scope.roster.anchors.iter())
            .map(|(id, url)| async move {
                self.poll_replication_anchor(voter, group, id, url, receipts)
                    .await
                    .map(|(poll, delivery)| (poll, url, delivery))
            })
            .buffer_unordered(4);
        futures_util::pin_mut!(replies);
        let deadline = tokio::time::Instant::now() + REPLICATION_DEADLINE;
        let mut contacted = false;
        let mut frames = BTreeMap::<(String, String), (SealedFrame, Vec<Receipt>)>::new();
        while let Ok(Some(outcome)) = tokio::time::timeout_at(deadline, replies.next()).await {
            let Some((poll, url, delivery)) = outcome else {
                continue;
            };
            let (current_local, current) = view(voter, group)?;
            if current_local != local {
                return Err(scope_changed());
            }
            if !current.has_route(&poll.anchor_id, url)
                || current
                    .verify_replication_delivery(&poll, &delivery, now())
                    .is_err()
            {
                continue;
            }
            contacted = true;
            for frame in delivery.body.frames {
                let receipt = Receipt {
                    path: REPLICATION_PATH,
                    group: group.clone(),
                    anchor_id: poll.anchor_id.clone(),
                    anchor_url: url.to_owned(),
                    anchor_key: delivery.proof.public_key,
                    recipient_id: local.clone(),
                    packet_id: frame.header.id.clone(),
                };
                let key = (frame.header.sender_id.clone(), frame.header.id.clone());
                if let Some((prior, receipts)) = frames.get_mut(&key) {
                    if prior.proof == frame.proof {
                        receipts.push(receipt);
                    }
                } else if frames.len() < MAX_FRAME_BATCH {
                    frames.insert(key, (frame, vec![receipt]));
                }
            }
        }
        let (current_local, current) = view(voter, group)?;
        if current_local != local {
            return Err(scope_changed());
        }
        if !contacted {
            return Err(no_anchor());
        }
        Ok(frames
            .into_values()
            .filter_map(|(frame, mut receipts)| {
                receipts.retain(|receipt| receipt.matches_route(&current));
                if receipts.is_empty() {
                    return None;
                }
                let data = voter.open_frame(group, &frame).ok()?;
                Some(ReceivedFrame {
                    header: frame.header,
                    data,
                    receipts,
                })
            })
            .collect())
    }

    async fn poll_replication_anchor(
        &self,
        voter: &impl Voter,
        group: &WorkspaceGroup,
        id: &str,
        url: &str,
        receipts: &[Receipt],
    ) -> Option<(Poll, Signed<ReplicationDelivery>)> {
        let (poll, key) = prepare_poll(
            voter,
            group,
            id,
            url,
            receipts,
            REPLICATION_PATH,
            SealedFrame::POLL_LIMIT,
        )?;
        let poll = ReplicationPoll(poll);
        let proof = voter.sign_quorum(&key, &poll.signing_bytes().ok()?).ok()?;
        let request = ReplicationRequest::Poll(Signed { body: poll, proof });
        let response = self.post(url, REPLICATION_PATH, &request).await?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let delivery = server_membership::read_limited_reply(
            response,
            SealedFrame::POLL_LIMIT * MAX_FRAME_WIRE_BYTES,
        )
        .await
        .ok()?;
        let ReplicationRequest::Poll(poll) = request else {
            return None;
        };
        Some((poll.body.0, delivery))
    }
}

impl Scope {
    fn verify_replication_delivery(
        &self,
        poll: &Poll,
        delivery: &Signed<ReplicationDelivery>,
        time: u64,
    ) -> Result<(), Error> {
        let body = &delivery.body;
        if body.group != poll.group
            || body.anchor_id != poll.anchor_id
            || body.recipient_id != poll.recipient_id
            || body.nonce != poll.nonce
            || body.frames.len() > SealedFrame::POLL_LIMIT
            || !is_current(poll.expires_at_ms, time)
        {
            return Err(invalid());
        }
        verify_relay_signature(
            self.anchor_key(&body.anchor_id)?,
            &delivery.proof,
            &body.signing_bytes().map_err(|_| invalid())?,
        )?;
        for frame in &body.frames {
            if frame.header.group != body.group || frame.header.recipient_id != body.recipient_id {
                return Err(invalid());
            }
            self.verify_frame(frame, time)?;
        }
        Ok(())
    }
}
