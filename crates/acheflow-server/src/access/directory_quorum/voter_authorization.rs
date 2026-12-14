use super::*;
use crate::access::{registry::Error, server_membership::DIRECTORY_RECOVERY_RECEIPT_PATH};
use acheflow_media_api::server_membership::{DirectoryAttestation, DirectoryVoters};
use std::sync::Mutex;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct VoterAuthorizationReceipt {
    voter: String,
    target_revision: u64,
    proof: DirectoryAttestation,
}

struct Pending {
    checkpoint: DirectoryCheckpoint,
    previous: DirectoryVoters,
    authorization: VoterAuthorization,
}

#[derive(Default)]
pub(in crate::access) struct Inbox(Mutex<Option<Pending>>);

impl Inbox {
    fn observe(
        &self,
        checkpoint: &DirectoryCheckpoint,
        previous: &DirectoryVoters,
        target: &DirectoryVoters,
    ) -> io::Result<()> {
        let mut pending = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Voter authorization inbox is unavailable"))?;
        if pending.as_ref().is_none_or(|pending| {
            &pending.checkpoint != checkpoint
                || &pending.previous != previous
                || &pending.authorization.target != target
        }) {
            *pending = Some(Pending {
                checkpoint: checkpoint.clone(),
                previous: previous.clone(),
                authorization: VoterAuthorization {
                    target: target.clone(),
                    proofs: Default::default(),
                },
            });
        }
        Ok(())
    }

    pub(super) fn clear(&self) {
        if let Ok(mut pending) = self.0.lock() {
            *pending = None;
        }
    }

    pub(in crate::access) fn submit(
        &self,
        receipt: VoterAuthorizationReceipt,
    ) -> Result<(), Error> {
        let mut pending = self
            .0
            .lock()
            .map_err(|_| Error(503, "Voter authorization is unavailable."))?;
        let pending = pending
            .as_mut()
            .filter(|pending| pending.authorization.target.revision == receipt.target_revision)
            .ok_or(Error(
                409,
                "No matching directory voter authorization is pending.",
            ))?;
        if !VoterAuthorization::verify_voter(
            &pending.checkpoint,
            &pending.previous,
            &pending.authorization.target,
            &receipt.voter,
            &receipt.proof,
        ) {
            return Err(Error(
                403,
                "Directory voter authorization signature is invalid.",
            ));
        }
        pending
            .authorization
            .proofs
            .insert(receipt.voter, receipt.proof);
        Ok(())
    }

    fn authorization(&self) -> Option<VoterAuthorization> {
        let pending = self.0.lock().ok()?;
        let pending = pending.as_ref()?;
        (pending.authorization.proofs.len() >= pending.previous.majority())
            .then(|| pending.authorization.clone())
    }
}

pub(super) async fn sync(access: &Access, raft: &DirectoryRaft) -> io::Result<()> {
    let inbox = &access.directory_recovery.voter_authorizations;
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let metrics = raft.metrics().borrow_watched().clone();
        let (state, (applied, _)) = raft
            .with_state_machine(|machine| {
                Box::pin(async move {
                    Ok::<_, io::Error>((machine.applied().await, machine.applied_state().await?))
                })
            })
            .await
            .map_err(io::Error::other)??;
        let Some((checkpoint, previous, target, leader, applied)) = (|| {
            let checkpoint = state.checkpoint()?;
            if !checkpoint.roster.directory_writes_sealed {
                return None;
            }
            let (previous, target) = state
                .managed_roles()?
                .next_voter_authorization(checkpoint)?;
            Some((
                checkpoint,
                previous,
                target,
                metrics.current_leader.as_ref()?,
                applied?,
            ))
        })() else {
            inbox.clear();
            continue;
        };
        let receipt = previous
            .server_ids
            .contains(&metrics.id)
            .then(|| {
                access
                    .registry
                    .sign_voter_authorization(checkpoint, previous, target)
                    .ok()
            })
            .flatten()
            .map(|proof| VoterAuthorizationReceipt {
                voter: metrics.id.clone(),
                target_revision: target.revision,
                proof,
            });
        if metrics.state == ServerState::Leader {
            inbox.observe(checkpoint, previous, target)?;
            if let Some(receipt) = receipt {
                let _ = inbox.submit(receipt);
            }
            if let Some(authorization) = inbox.authorization() {
                let encoded = serde_json::to_string(&authorization).map_err(io::Error::other)?;
                let payload = format!("{VOTER_AUTHORIZATION_PREFIX}{encoded}");
                let mut results = raft
                    .client_write_many([payload], WriteOption::expect_last_log_id(applied))
                    .await
                    .map_err(io::Error::other)?;
                let _ = results.next().await;
            }
        } else {
            inbox.clear();
            if let Some(receipt) = receipt
                && let Some(endpoint) = checkpoint.roster.anchors.get(leader)
            {
                let _ = access
                    .membership_link
                    .client
                    .post(format!("{endpoint}{DIRECTORY_RECOVERY_RECEIPT_PATH}"))
                    .timeout(Duration::from_secs(2))
                    .header("x-acheflow-request", "1")
                    .json(&receipt)
                    .send()
                    .await;
            }
        }
    }
}
