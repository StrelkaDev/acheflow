//! Only a digest of the claim is persisted. Never store commands, guest effects,
//! display URLs, credentials or message text. Keep completed entries as fences.
use super::Identity;
use acheflow_extension_api::client_execution::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, path::PathBuf};

const LIMIT: usize = 512;
pub(super) const INVALID: &str = "Invalid execution journal. Provider actions suspended.";
pub(super) const IO: &str = "Execution journal unavailable. Provider actions suspended.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub actor: String,
    pub generation: u64,
    pub receipt: ExecutionReceipt,
    pub expires: u64,
    retain_until: u64,
    fingerprint: String,
    pending: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    scope: String,
    checksum: String,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub(crate) struct Journal {
    root: Option<(PathBuf, String)>,
    path: Option<PathBuf>,
    entries: Vec<Entry>,
    // A competing executor must not report Unknown while the writer is alive.
    writer: Option<File>,
    pub attempts: u8,
    pub output: Vec<serde_json::Value>,
}

fn digest(value: &impl Serialize) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(&serde_json::to_vec(value).map_err(|_| INVALID)?)
    ))
}

impl Journal {
    pub fn configure(&mut self, root: PathBuf, server: &str) -> Result<(), String> {
        if self.root.is_some() || !self.entries.is_empty() || server.is_empty() {
            return Err("Execution journal must be configured before execution.".into());
        }
        self.root = Some((root, server.to_owned()));
        Ok(())
    }

    pub fn reset_session(&mut self) {
        self.writer = None;
        self.output.clear();
        self.attempts = 0;
        if self.root.is_some() {
            self.path = None;
            self.entries.clear();
        }
    }

    // One file per server/workspace/account/channel. No directory scan on tick.
    pub fn load(&mut self, identity: &Identity, now: u64, reserve: bool) -> Result<(), String> {
        let Some((root, server)) = &self.root else {
            self.entries.retain(|e| e.retain_until > now);
            return Ok(());
        };
        if self.writer.is_some() || (!reserve && self.path.is_some()) {
            return Ok(());
        }
        let c = &identity.connection;
        let scope = digest(&(
            server,
            &identity.workspace_id,
            &c.provider,
            &c.account_id,
            &c.channel_id,
        ))?;
        let path = root.join(format!("{scope}.json"));
        if !reserve && !path.try_exists().map_err(|_| IO)? {
            self.path = Some(path);
            return Ok(());
        }
        std::fs::create_dir_all(root).map_err(|_| IO)?;
        let lock =
            crate::package::private_file(&path.with_extension("lock"), false).map_err(|_| IO)?;
        lock.try_lock()
            .map_err(|_| "Another executor is completing this channel's delivery.")?;
        let entries = if path.try_exists().map_err(|_| IO)? {
            let bytes = crate::package::read_regular(&path, 1024 * 1024).map_err(|_| INVALID)?;
            let record: Record = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
            let mut ids = std::collections::BTreeSet::new();
            if record.version != 1
                || record.scope != scope
                || record.checksum != digest(&record.entries)?
                || record.entries.len() > LIMIT
                || record.entries.iter().filter(|e| e.pending).count() > 1
                || record.entries.iter().any(|e| {
                    let r = &e.receipt;
                    !ids.insert(&r.instruction_id)
                        || r.instruction_id.is_empty()
                        || r.instruction_id.len() > 160
                        || r.lease == 0
                        || e.generation == 0
                        || e.actor.is_empty()
                        || e.actor.len() > 128
                        || e.expires > e.retain_until
                        || e.fingerprint.len() != 64
                        || !e.fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
                        || r.external_id.as_ref().is_some_and(|id| id.len() > 256)
                })
            {
                return Err(INVALID.into());
            }
            record.entries
        } else {
            Vec::new()
        };
        self.entries = entries;
        self.path = Some(path);
        self.writer = Some(lock);
        let before = self.entries.len();
        self.entries.retain(|e| e.pending || e.retain_until > now);
        if self.entries.len() != before {
            self.persist()?;
        }
        if !reserve && self.pending().is_none() {
            self.writer = None;
        }
        Ok(())
    }

    fn persist(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let record = Record {
            version: 1,
            scope: path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or(INVALID)?
                .into(),
            checksum: digest(&self.entries)?,
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec(&record).map_err(|_| INVALID)?;
        if bytes.len() > 1024 * 1024 {
            return Err(INVALID.into());
        }
        crate::package::atomic_write(path, &bytes).map_err(|_| IO)?;
        #[cfg(unix)]
        File::open(path.parent().ok_or(IO)?)
            .and_then(|f| f.sync_all())
            .map_err(|_| IO)?;
        Ok(())
    }

    pub fn pending(&self) -> Option<&Entry> {
        self.entries.iter().find(|e| e.pending)
    }

    pub fn replay(&self, claim: &ClaimedInstruction) -> Result<Option<ExecutionReceipt>, String> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.receipt.instruction_id == claim.instruction.id)
        else {
            return Ok(None);
        };
        if entry.fingerprint != digest(claim)? {
            return Err("conflicting local instruction replay".into());
        }
        Ok(Some(entry.receipt.clone()))
    }

    pub fn reserve(
        &mut self,
        claim: &ClaimedInstruction,
        receipt: &ExecutionReceipt,
    ) -> Result<(), String> {
        let i = &claim.instruction;
        if self.entries.len() >= LIMIT {
            return Err("local instruction ledger full".into());
        }
        if i.id.is_empty()
            || i.id.len() > 160
            || i.client_id.len() > 128
            || i.expires_at_ms > i.created_at_ms.saturating_add(INTENT_RETENTION_MS)
        {
            return Err("invalid journal intent".into());
        }
        if self.root.is_some() && self.pending().is_some() {
            return Err("A previous delivery needs reconciliation.".into());
        }
        self.entries.push(Entry {
            actor: i.client_id.clone(),
            generation: i.generation,
            receipt: receipt.clone(),
            expires: i.expires_at_ms,
            retain_until: i.created_at_ms.saturating_add(INTENT_RETENTION_MS),
            fingerprint: digest(claim)?,
            pending: true,
        });
        self.persist()
    }

    pub fn finish(&mut self, receipt: &ExecutionReceipt) -> Result<(), String> {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.receipt.instruction_id == receipt.instruction_id)
            .ok_or(INVALID)?;
        entry.receipt = receipt.clone();
        self.persist()
    }

    pub fn settle(&mut self) -> Result<(), String> {
        let entry = self.entries.iter_mut().find(|e| e.pending).ok_or(INVALID)?;
        entry.pending = false;
        self.attempts = 0;
        self.persist()?;
        if self.pending().is_none() {
            self.writer = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_reservation_recovers_unknown_only_for_its_workspace_and_expires() {
        let root = std::env::temp_dir().join(acheflow_media_api::workspace::new_token());
        let mut identity = Identity {
            client_id: "actor".into(),
            workspace_id: "workspace".into(),
            generation: 1,
            connection: Connection {
                id: "local".into(),
                provider: "alpha".into(),
                channel_id: "channel".into(),
                account_id: "account".into(),
                capabilities: [Capability::ChatSend].into(),
                channel_label: None,
                player_url: None,
                stream_id: None,
            },
        };
        let claim = ClaimedInstruction {
            lease: 9,
            instruction: Instruction {
                connection: identity.connection.clone(),
                id: "1000:write".into(),
                request_id: None,
                workspace_id: identity.workspace_id.clone(),
                client_id: identity.client_id.clone(),
                generation: 1,
                connection_id: "local".into(),
                action: ClientAction::SendChat {
                    text: "test".into(),
                },
                created_at_ms: 1000,
                expires_at_ms: 3000,
                state: InstructionState::InFlight,
                external_id: None,
            },
        };
        let open = || {
            let mut j = Journal::default();
            j.configure(root.clone(), "server").unwrap();
            j
        };
        let mut j = open();
        j.load(&identity, 1000, true).unwrap();
        j.reserve(
            &claim,
            &ExecutionReceipt {
                lease: 9,
                instruction_id: claim.instruction.id.clone(),
                outcome: ExecutionOutcome::Unknown,
                external_id: None,
            },
        )
        .unwrap();
        assert!(open().load(&identity, 1001, false).is_err());
        drop(j);
        identity.workspace_id = "other".into();
        let mut other = open();
        other.load(&identity, 1002, false).unwrap();
        assert!(other.pending().is_none());
        identity.workspace_id = "workspace".into();
        let mut restored = open();
        restored.load(&identity, 1003, false).unwrap();
        assert_eq!(
            restored.pending().unwrap().receipt.outcome,
            ExecutionOutcome::Unknown
        );
        assert_eq!(
            restored.replay(&claim).unwrap().unwrap().outcome,
            ExecutionOutcome::Unknown
        );
        restored.settle().unwrap();
        drop(restored);
        let mut expired = open();
        expired
            .load(&identity, 1000 + INTENT_RETENTION_MS, false)
            .unwrap();
        assert!(expired.entries.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
