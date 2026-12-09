use acheflow_server::quorum::{GroupIdentity, LogStore};
use openraft::entry::RaftEntry;
use openraft::errors::{RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::RPCOption;
use openraft::raft::{
    AppendEntriesRequest, AppendResult, SnapshotResponse, VoteRequest, VoteResponse,
};
use openraft::storage::{RaftLogStorage, RaftLogStorageExt, RaftStateMachine};
use openraft::testing::log::{StoreBuilder, Suite};
use openraft::testing::{blank_ent, log_id};
use openraft::type_config::alias::{SnapshotOf, VoteOf};
use openraft::{
    Config, ErrorSubject, ErrorVerb, Raft, RaftLogReader, RaftNetworkFactory, RaftNetworkV2,
    ReadPolicy, StorageError,
};
use openraft_memstore::{
    ClientRequest, ClientResponse, IntoMemClientRequest, MemStateMachine, TypeConfig, new_mem_store,
};
use std::collections::BTreeMap;
use std::io::{self, Cursor, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, BufReader};

fn identity(workspace_id: Option<&str>, server_id: &str) -> GroupIdentity {
    GroupIdentity {
        network_id: "network-fixture".into(),
        workspace_id: workspace_id.map(str::to_owned),
        server_id: server_id.into(),
    }
}

struct StoreFixture;

impl StoreBuilder<TypeConfig, LogStore<TypeConfig>, Arc<MemStateMachine>, TempDir>
    for StoreFixture
{
    async fn build(
        &self,
    ) -> Result<(TempDir, LogStore<TypeConfig>, Arc<MemStateMachine>), StorageError<TypeConfig>>
    {
        let map_err =
            |error| StorageError::from_io_error(ErrorSubject::Store, ErrorVerb::Write, error);
        let directory = tempfile::tempdir().map_err(map_err)?;
        let store = LogStore::create(
            &directory.path().join("group.redb"),
            &identity(None, "server-fixture"),
        )
        .map_err(map_err)?;
        Ok((directory, store, new_mem_store().1))
    }
}

#[tokio::test]
async fn passes_openraft_storage_contract() {
    Suite::test_all(StoreFixture).await.unwrap();
}

#[tokio::test]
async fn recover_durable_votes_and_log_after_process_exit() {
    const CHILD_PATH: &str = "ACHEFLOW_QUORUM_CRASH_FIXTURE_PATH";
    const READY: &str = "quorum-storage-committed";
    let scope = identity(Some("live"), "server-fixture");
    let vote = VoteOf::<TypeConfig>::new(7, 2);
    let first = log_id::<TypeConfig>(7, 2, 0);
    let second = log_id::<TypeConfig>(7, 2, 1);
    if let Some(path) = std::env::var_os(CHILD_PATH) {
        let mut store = LogStore::<TypeConfig>::create(Path::new(&path), &scope).unwrap();
        store.save_vote(&vote).await.unwrap();
        store
            .blocking_append([
                blank_ent::<TypeConfig>(7, 2, 0),
                blank_ent::<TypeConfig>(7, 2, 1),
            ])
            .await
            .unwrap();
        store.save_committed(Some(second)).await.unwrap();
        store.purge(first).await.unwrap();
        println!("{READY}");
        io::stdout().flush().unwrap();
        std::future::pending::<()>().await;
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("group.redb");
    assert!(LogStore::<TypeConfig>::open(&path, &scope).is_err());
    assert!(!path.exists());
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "recover_durable_votes_and_log_after_process_exit",
            "--nocapture",
        ])
        .env(CHILD_PATH, &path)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line == READY {
                return;
            }
        }
        panic!("Child exited without flushing its Raft log");
    })
    .await
    .unwrap();
    child.kill().await.unwrap();

    assert!(LogStore::<TypeConfig>::create(&path, &scope).is_err());
    for wrong in [
        identity(None, "server-fixture"),
        identity(Some("live"), "different-server"),
    ] {
        assert_eq!(
            LogStore::<TypeConfig>::open(&path, &wrong)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    let mut store = LogStore::<TypeConfig>::open(&path, &scope).unwrap();
    assert_eq!(store.read_vote().await.unwrap(), Some(vote));
    assert_eq!(store.read_committed().await.unwrap(), Some(second));
    let log_state = store.get_log_state().await.unwrap();
    assert_eq!(log_state.last_purged_log_id, Some(first));
    assert_eq!(log_state.last_log_id, Some(second));
    assert!(
        store
            .blocking_append([
                blank_ent::<TypeConfig>(7, 2, 2),
                blank_ent::<TypeConfig>(7, 2, 4)
            ])
            .await
            .is_err()
    );
    let rows = store.try_get_log_entries(..).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].log_id(), second);
}

#[derive(Clone, Copy)]
struct NoPeers;

impl RaftNetworkFactory<TypeConfig> for NoPeers {
    type Network = Self;
    async fn new_client(&mut self, _: u64, _: &()) -> Self {
        *self
    }
}

impl RaftNetworkV2<TypeConfig> for NoPeers {
    type SnapshotData = Cursor<Vec<u8>>;

    async fn append_entries(
        &mut self,
        _: AppendEntriesRequest<TypeConfig>,
        _: RPCOption,
    ) -> Result<AppendResult<TypeConfig>, RPCError<TypeConfig>> {
        Err(Unreachable::from_string("Single voter fixture").into())
    }

    async fn vote(
        &mut self,
        _: VoteRequest<TypeConfig>,
        _: RPCOption,
    ) -> Result<VoteResponse<TypeConfig>, RPCError<TypeConfig>> {
        Err(Unreachable::from_string("Single voter fixture").into())
    }

    async fn full_snapshot(
        &mut self,
        _: VoteOf<TypeConfig>,
        _: SnapshotOf<TypeConfig, Self::SnapshotData>,
        _: impl Future<Output = ReplicationClosed> + Send + 'static,
        _: RPCOption,
    ) -> Result<SnapshotResponse<TypeConfig>, StreamingError<TypeConfig>> {
        Err(Unreachable::from_string("Single voter fixture").into())
    }
}

#[tokio::test]
async fn raft_reapplies_the_durable_committed_log_on_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("group.redb");
    let scope = identity(Some("live"), "server-fixture");
    let config = Arc::new(Config::default());
    let log = LogStore::create(&path, &scope).unwrap();
    let node = Raft::<TypeConfig, _>::new(1, config.clone(), NoPeers, log, new_mem_store().1)
        .await
        .unwrap();
    let limit = Some(Duration::from_secs(5));
    node.initialize(BTreeMap::from([(1, ())])).await.unwrap();
    node.wait(limit)
        .current_leader(1, "initial election")
        .await
        .unwrap();
    node.client_write(ClientRequest::make_request("project-setting", 1))
        .await
        .unwrap();
    node.shutdown().await.unwrap();
    drop(node);

    let state = new_mem_store().1;
    let reopened = LogStore::open(&path, &scope).unwrap();
    let node = Raft::<TypeConfig, _>::new(1, config, NoPeers, reopened, state.clone())
        .await
        .unwrap();
    node.wait_for_recovery(limit).await.unwrap();
    node.wait(limit)
        .current_leader(1, "election after restart")
        .await
        .unwrap();
    node.ensure_linearizable(ReadPolicy::ReadIndex)
        .await
        .unwrap();
    let restored = state.get_state_machine().await;
    assert_eq!(restored.client_status["project-setting"], "request-1");
    node.shutdown().await.unwrap();
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Settings(BTreeMap<String, String>);

impl acheflow_server::quorum::ReplicatedState<TypeConfig> for Settings {
    fn apply(
        &mut self,
        entry: &openraft::type_config::alias::EntryOf<TypeConfig>,
    ) -> ClientResponse {
        let previous = match &entry.payload {
            openraft::EntryPayload::Normal(request) => self
                .0
                .insert(request.client.clone(), request.status.clone()),
            _ => None,
        };
        ClientResponse(previous)
    }
}

#[tokio::test]
async fn restores_workspace_state_from_snapshot_and_committed_tail_after_purge() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("group.redb");
    let scope = identity(Some("live"), "server-fixture");
    let config = Arc::new(Config::default());
    let log = LogStore::create(&path, &scope).unwrap();
    let state = log.state_machine(Settings::default()).await.unwrap();
    assert!(log.state_machine(Settings::default()).await.is_err());
    let node = Raft::<TypeConfig, _>::new(1, config.clone(), NoPeers, log, state)
        .await
        .unwrap();
    let limit = Some(Duration::from_secs(8));
    node.initialize(BTreeMap::from([(1, ())])).await.unwrap();
    node.wait(limit)
        .current_leader(1, "initial election")
        .await
        .unwrap();
    let written = node
        .client_write(ClientRequest::make_request("lighting", 1))
        .await
        .unwrap()
        .log_id;
    node.trigger().snapshot().await.unwrap();
    node.wait(limit)
        .snapshot(written, "saved snapshot")
        .await
        .unwrap();
    let snapshot = node.get_snapshot().await.unwrap().unwrap();
    assert_eq!(snapshot.meta.last_log_id, Some(written));
    node.trigger().purge_log(written.index).await.unwrap();
    node.wait(limit)
        .purged(Some(written), "purged snapshot prefix")
        .await
        .unwrap();
    node.shutdown().await.unwrap();
    drop(node);

    let mut log = LogStore::<TypeConfig>::open(&path, &scope).unwrap();
    assert!(log.try_get_log_entries(..).await.unwrap().is_empty());
    let state = log.state_machine(Settings::default()).await.unwrap();
    assert_eq!(state.applied().await.0["lighting"], "request-1");
    // Leave a committed entry that had reached the log but had not reached apply.
    let tail_id = openraft::LogId::new(written.leader_id, written.index + 1);
    let entry = openraft::type_config::alias::EntryOf::<TypeConfig>::new_normal(
        tail_id,
        ClientRequest::make_request("audio", 2),
    );
    log.blocking_append([entry]).await.unwrap();
    log.save_committed(Some(tail_id)).await.unwrap();
    let node = Raft::<TypeConfig, _>::new(1, config, NoPeers, log, state)
        .await
        .unwrap();
    node.wait_for_recovery(limit).await.unwrap();
    node.wait(limit)
        .current_leader(1, "election after restart")
        .await
        .unwrap();
    node.ensure_linearizable(ReadPolicy::ReadIndex)
        .await
        .unwrap();
    node.shutdown().await.unwrap();
    drop(node);
    let log = LogStore::<TypeConfig>::open(&path, &scope).unwrap();
    let state = log.state_machine(Settings::default()).await.unwrap();
    assert_eq!(
        state.applied().await.0,
        BTreeMap::from([
            ("audio".into(), "request-2".into()),
            ("lighting".into(), "request-1".into()),
        ])
    );
}

#[tokio::test]
async fn snapshot_install_validates_scope_and_metadata_before_replacing_state() {
    let directory = tempfile::tempdir().unwrap();
    let origin = LogStore::<TypeConfig>::create(
        &directory.path().join("origin.redb"),
        &identity(Some("live"), "origin"),
    )
    .unwrap();
    let mut source = origin.state_machine(Settings::default()).await.unwrap();
    let entry = |index, name| {
        openraft::type_config::alias::EntryOf::<TypeConfig>::new_normal(
            log_id::<TypeConfig>(3, 1, index),
            ClientRequest::make_request(name, index),
        )
    };
    source
        .apply(futures_util::stream::iter([Ok((entry(0, "first"), None))]))
        .await
        .unwrap();
    let first = source.get_current_snapshot().await.unwrap().unwrap();
    source
        .apply(futures_util::stream::iter([Ok((entry(1, "second"), None))]))
        .await
        .unwrap();
    let second = source.get_current_snapshot().await.unwrap().unwrap();

    let follower_path = directory.path().join("follower.redb");
    let follower_id = identity(Some("live"), "follower");
    let follower = LogStore::<TypeConfig>::create(&follower_path, &follower_id).unwrap();
    let mut target = follower.state_machine(Settings::default()).await.unwrap();
    assert!(
        target
            .install_snapshot(&second.meta, first.snapshot.clone())
            .await
            .is_err()
    );
    assert!(target.applied().await.0.is_empty());
    target
        .install_snapshot(&second.meta, second.snapshot.clone())
        .await
        .unwrap();
    assert!(
        target
            .install_snapshot(&first.meta, first.snapshot)
            .await
            .is_err()
    );
    drop(target);
    drop(follower);
    let follower = LogStore::<TypeConfig>::open(&follower_path, &follower_id).unwrap();
    let restored = follower.state_machine(Settings::default()).await.unwrap();
    assert_eq!(restored.applied().await, source.applied().await);

    let foreign = LogStore::<TypeConfig>::create(
        &directory.path().join("foreign.redb"),
        &identity(Some("moderate"), "other"),
    )
    .unwrap();
    let mut foreign_state = foreign.state_machine(Settings::default()).await.unwrap();
    assert!(
        foreign_state
            .install_snapshot(&second.meta, second.snapshot)
            .await
            .is_err()
    );
    assert!(foreign_state.applied().await.0.is_empty());
}
