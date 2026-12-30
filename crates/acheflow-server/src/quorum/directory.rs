use super::{
    COMMITTED, ENTRIES, GroupIdentity, LogStore, META, PURGED, VOTE, invalid, read_meta, set_meta,
};
use crate::quorum::relay::{QuorumNode, VoteConfig};
use openraft::entry::RaftEntry;
use openraft::type_config::alias::{EntryOf, LeaderIdOf, LogIdOf};
use openraft::vote::RaftLeaderIdExt;
use redb::ReadableTable;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path};

const BOOTSTRAP: &str = "directory_bootstrap_v1";

#[derive(PartialEq, Serialize, Deserialize)]
struct Bootstrap {
    voters_revision: u64,
    members: BTreeMap<String, QuorumNode>,
}

impl LogStore<VoteConfig> {
    pub(crate) async fn open_directory(
        path: &Path,
        identity: &GroupIdentity,
        voters_revision: u64,
        members: BTreeMap<String, QuorumNode>,
    ) -> io::Result<Self> {
        if identity.workspace_id.is_some() {
            return Err(invalid("Invalid directory Raft identity"));
        }
        Self::open_bootstrapped(path, identity, voters_revision, members).await
    }

    pub(crate) async fn open_workspace(
        path: &Path,
        identity: &GroupIdentity,
        voters_revision: u64,
        members: BTreeMap<String, QuorumNode>,
    ) -> io::Result<Self> {
        // A later directory revision is not a Raft membership change. Never
        // initialize a second electorate for an already configured workspace.
        if identity.workspace_id.is_none() || voters_revision != 1 {
            return Err(invalid(
                "Workspace voter changes require an agreed Raft transition",
            ));
        }
        Self::open_bootstrapped(path, identity, voters_revision, members).await
    }

    async fn open_bootstrapped(
        path: &Path,
        identity: &GroupIdentity,
        voters_revision: u64,
        members: BTreeMap<String, QuorumNode>,
    ) -> io::Result<Self> {
        if members.is_empty() {
            return Err(invalid("Invalid Raft bootstrap membership"));
        }
        let path = path.to_owned();
        let identity = identity.clone();
        let mut store = super::blocking(move || {
            if path.try_exists()? {
                Self::open(&path, &identity)
            } else {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Self::create(&path, &identity)
            }
        })
        .await?;
        store
            .transaction(move |transaction| {
                let meta = transaction.open_table(META).map_err(io::Error::other)?;
                let bootstrap = Bootstrap {
                    voters_revision,
                    members,
                };
                if let Some(saved) = read_meta::<Bootstrap>(&meta, BOOTSTRAP)? {
                    return if saved == bootstrap {
                        Ok(())
                    } else {
                        Err(invalid("Directory Raft bootstrap membership changed"))
                    };
                }
                let mut log = transaction.open_table(ENTRIES).map_err(io::Error::other)?;
                if log.first().map_err(io::Error::other)?.is_some()
                    || meta.get(VOTE).map_err(io::Error::other)?.is_some()
                    || meta.get(COMMITTED).map_err(io::Error::other)?.is_some()
                    || meta.get(PURGED).map_err(io::Error::other)?.is_some()
                {
                    return Err(invalid(
                        "Directory Raft store has state without bootstrap metadata",
                    ));
                }
                drop(meta);
                let first = bootstrap
                    .members
                    .first_key_value()
                    .map(|(id, _)| id.clone())
                    .ok_or_else(|| invalid("Missing directory Raft voters"))?;
                let id = LogIdOf::<VoteConfig>::new(
                    LeaderIdOf::<VoteConfig>::new_committed(0, first),
                    0,
                );
                let entry = EntryOf::<VoteConfig>::new_membership(
                    id.clone(),
                    openraft::Membership::from(bootstrap.members.clone()),
                );
                let bytes = serde_json::to_vec(&entry).map_err(io::Error::other)?;
                log.insert(0, bytes.as_slice()).map_err(io::Error::other)?;
                set_meta(transaction, COMMITTED, Some(&id))?;
                set_meta(transaction, BOOTSTRAP, Some(&bootstrap))
            })
            .await?;
        Ok(store)
    }
}

#[cfg(test)]
#[tokio::test]
async fn directory_reopens_only_with_its_original_bootstrap() {
    use openraft::RaftLogReader;
    use openraft::storage::RaftLogStorage;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("directory.redb");
    let identity = GroupIdentity {
        network_id: "network".into(),
        workspace_id: None,
        server_id: "local".into(),
    };
    // A restart between creating the file and committing genesis can resume.
    drop(LogStore::<VoteConfig>::create(&path, &identity).unwrap());
    let mut members = BTreeMap::from([(
        identity.server_id.clone(),
        QuorumNode {
            signing_key: [1; 32],
            agreement_key: [2; 32],
        },
    )]);
    let mut store = LogStore::open_directory(&path, &identity, 1, members.clone())
        .await
        .unwrap();
    let committed = store.read_committed().await.unwrap().unwrap();
    assert_eq!(committed.index(), 0);
    drop(store);

    let mut reopened = LogStore::open_directory(&path, &identity, 1, members.clone())
        .await
        .unwrap();
    assert_eq!(
        reopened.read_committed().await.unwrap(),
        Some(committed.clone())
    );
    assert_eq!(
        reopened.try_get_log_entries(..).await.unwrap()[0].log_id(),
        committed
    );
    drop(reopened);

    assert!(
        LogStore::open_directory(&path, &identity, 2, members.clone())
            .await
            .is_err()
    );
    members.get_mut(&identity.server_id).unwrap().signing_key = [3; 32];
    assert!(
        LogStore::open_directory(&path, &identity, 1, members)
            .await
            .is_err()
    );
}
