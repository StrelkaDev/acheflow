use super::*;
use crate::access::{
    registry::{
        Error,
        server_membership::directory_recovery::{RecoveryPublication, RecoveryReceipt},
    },
    server_membership::DIRECTORY_RECOVERY_RECEIPT_PATH,
};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

struct Pending {
    checkpoint: DirectoryCheckpoint,
    readiness: RecoveryReadiness,
    index: u64,
    receipts: BTreeMap<String, RecoveryReceipt>,
    publication: Option<(RecoveryPublication, Instant)>,
}

#[derive(Default)]
pub(in crate::access) struct RecoveryInbox {
    pending: Mutex<Option<Pending>>,
    pub(in crate::access) voter_authorizations: voter_authorization::Inbox,
}

impl RecoveryInbox {
    pub fn clear(&self) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = None;
        }
    }

    pub fn submit(&self, receipt: RecoveryReceipt) -> Result<(), Error> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| Error(503, "Recovery is unavailable."))?;
        let pending = pending
            .as_mut()
            .filter(|pending| pending.index == receipt.index)
            .ok_or(Error(
                409,
                "Recovery receipt does not match the current record.",
            ))?;
        if !receipt.verifies(&pending.checkpoint, &pending.readiness) {
            return Err(Error(403, "Recovery receipt signature is invalid."));
        }
        pending.receipts.insert(receipt.voter.clone(), receipt);
        Ok(())
    }

    pub fn publication(&self) -> Option<RecoveryPublication> {
        let pending = self.pending.lock().ok()?;
        let (publication, stamped) = pending.as_ref()?.publication.as_ref()?;
        (stamped.elapsed() < Duration::from_secs(5)).then(|| publication.clone())
    }

    fn observe(
        &self,
        publication: Option<RecoveryPublication>,
        checkpoint: DirectoryCheckpoint,
        recovery: RecoveryReadiness,
        index: u64,
    ) -> io::Result<()> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Recovery inbox is unavailable"))?;
        let publication = publication.map(|publication| (publication, Instant::now()));
        if let Some(pending) = pending.as_mut()
            && pending.index == index
            && pending.readiness == recovery
            && pending.checkpoint == checkpoint
        {
            pending.publication = publication;
        } else {
            *pending = Some(Pending {
                checkpoint,
                readiness: recovery,
                index,
                receipts: BTreeMap::new(),
                publication,
            });
        }
        Ok(())
    }

    fn certificate(&self, majority: usize) -> Option<RecoveryCertificate> {
        let guard = self.pending.lock().ok()?;
        let pending = guard.as_ref()?;
        (pending.receipts.len() >= majority).then(|| RecoveryCertificate {
            index: pending.index,
            receipts: pending.receipts.values().cloned().collect(),
        })
    }
}

pub(super) async fn sync(access: &Access, raft: &DirectoryRaft) -> io::Result<()> {
    let inbox = &access.directory_recovery;
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let metrics = raft.metrics().borrow_watched().clone();
        let (state, (applied, membership)) = raft
            .with_state_machine(|machine| {
                Box::pin(async move {
                    Ok::<_, io::Error>((machine.applied().await, machine.applied_state().await?))
                })
            })
            .await
            .map_err(io::Error::other)??;
        let (
            DirectoryState::Prepared {
                checkpoint,
                recovery,
                recovery_index: Some(index),
                certificate,
                managed_roles,
                ..
            },
            Some(applied),
        ) = (state, applied)
        else {
            inbox.clear();
            continue;
        };
        let checkpoint = *checkpoint;
        let Some(voters) = recovery.voters(&checkpoint) else {
            inbox.clear();
            continue;
        };
        let delegated_leader = certificate.is_some()
            && checkpoint.roster.directory_writes_sealed
            && metrics.state == ServerState::Leader
            && metrics.id == recovery.candidate
            && managed_roles.as_ref().is_some_and(|view| {
                let current = view.network_voters(&checkpoint.roster).unwrap_or(voters);
                let current: BTreeSet<_> = current.server_ids.iter().cloned().collect();
                let config = membership.get_joint_config().as_slice();
                current.contains(&recovery.candidate)
                    && (config == [current.clone()]
                        || view.network_voter_change.as_ref().is_some_and(|target| {
                            config == [current, target.server_ids.iter().cloned().collect()]
                        }))
            });
        if metrics.current_leader.as_ref() != Some(&recovery.candidate)
            || metrics.current_term != recovery.term
            || (!delegated_leader
                && (membership != *metrics.committed_membership_config
                    || metrics.membership_config != metrics.committed_membership_config
                    || membership.get_joint_config().as_slice()
                        != [voters.server_ids.iter().cloned().collect::<BTreeSet<_>>()]
                    || !voters.server_ids.contains(&metrics.id)))
        {
            inbox.clear();
            continue;
        }

        if metrics.id == recovery.candidate && metrics.state == ServerState::Leader {
            let majority = voters.majority();
            let receipt = if certificate.is_none() {
                access
                    .registry
                    .sign_recovery_receipt(&checkpoint, &recovery, index)
                    .ok()
            } else {
                None
            };
            let committed = certificate.is_some();
            let publication = certificate.and_then(|certificate| {
                managed::publication(
                    access,
                    checkpoint.clone(),
                    recovery.clone(),
                    certificate,
                    managed_roles,
                )
                .ok()
            });
            if let Some(publication) = &publication
                && publication.managed_roles.is_some()
                && let Some(upstream) = access.registry.upstream()
                && let Some(endpoint) = checkpoint.roster.anchors.get(&recovery.candidate)
            {
                let _ = access.registry.accept_recovered_directory(
                    &upstream.token,
                    &recovery.candidate,
                    endpoint,
                    publication.clone(),
                );
            }
            inbox.observe(publication, checkpoint, recovery, index)?;
            if let Some(receipt) = receipt {
                let _ = inbox.submit(receipt);
            }
            if !committed && let Some(certificate) = inbox.certificate(majority) {
                let encoded = serde_json::to_string(&certificate).map_err(io::Error::other)?;
                let payload = format!("{CERTIFICATE_PREFIX}{encoded}");
                let mut results = raft
                    .client_write_many([payload], WriteOption::expect_last_log_id(applied))
                    .await
                    .map_err(io::Error::other)?;
                let _ = results.next().await;
            }
        } else {
            inbox.clear();
            if certificate.is_none()
                && let Some(endpoint) = checkpoint.roster.anchors.get(&recovery.candidate)
                && let Ok(receipt) =
                    access
                        .registry
                        .sign_recovery_receipt(&checkpoint, &recovery, index)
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
