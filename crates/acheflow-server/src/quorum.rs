//! Durable Raft log and state storage. The server runtime will attach it to the network
//! directory and workspace groups once their consensus transport is available.
use openraft::entry::RaftEntry;
use openraft::storage::{IOFlushed, LogState, RaftLogStorage};
use openraft::type_config::alias::{LogIdOf, VoteOf};
use openraft::{RaftLogReader, RaftTypeConfig};
use redb::{
    Database, Durability, ReadableDatabase, ReadableTable, TableDefinition, WriteTransaction,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt::Debug;
use std::fs::OpenOptions;
use std::io;
use std::marker::PhantomData;
use std::ops::RangeBounds;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore};

mod snapshot;
mod directory;
pub mod relay;
pub mod replication;
pub use snapshot::{ReplicatedState, StateMachine};
pub(crate) use snapshot::MAX_CHECKPOINT_BYTES;

const META: TableDefinition<&str, &[u8]> = TableDefinition::new("raft_metadata_v1");
const ENTRIES: TableDefinition<u64, &[u8]> = TableDefinition::new("raft_entries_v1");
const IDENTITY: &str = "identity";
const VOTE: &str = "vote";
const COMMITTED: &str = "committed";
const PURGED: &str = "purged";
const CACHE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupIdentity {
    pub network_id: String,
    pub workspace_id: Option<String>,
    pub server_id: String,
}

/// One database per group and voting server. Opening a store for a different
/// group or server identity fails even if the caller points to the same file.
pub struct LogStore<C> {
    database: Arc<Database>,
    writes: Arc<Mutex<()>>,
    state_machine_slot: Arc<Semaphore>,
    identity: Arc<GroupIdentity>,
    config: PhantomData<C>,
}

impl<C> LogStore<C> {
    /// Provision a fresh store explicitly. Existing files are never replaced.
    pub fn create(path: &Path, identity: &GroupIdentity) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        let database = Database::builder()
            .set_cache_size(CACHE_BYTES)
            .create_with_backend(redb::backends::FileBackend::new(file).map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
        let transaction = durable_write(&database)?;
        transaction.open_table(ENTRIES).map_err(io::Error::other)?;
        set_meta(&transaction, IDENTITY, Some(identity))?;
        transaction.commit().map_err(io::Error::other)?;
        #[cfg(unix)]
        std::fs::File::open(
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?
        .sync_all()?;
        Ok(Self {
            database: Arc::new(database),
            writes: Arc::default(),
            state_machine_slot: Arc::new(Semaphore::new(1)),
            identity: Arc::new(identity.clone()),
            config: PhantomData,
        })
    }

    /// Recover a previously provisioned store. A missing file is an error.
    pub fn open(path: &Path, identity: &GroupIdentity) -> io::Result<Self> {
        let database = Database::builder()
            .set_cache_size(CACHE_BYTES)
            .open(path)
            .map_err(io::Error::other)?;
        let transaction = database.begin_read().map_err(io::Error::other)?;
        let meta = transaction.open_table(META).map_err(io::Error::other)?;
        if read_meta::<GroupIdentity>(&meta, IDENTITY)?.as_ref() != Some(identity) {
            return Err(invalid(
                "Raft database belongs to a different group or server",
            ));
        }
        transaction.open_table(ENTRIES).map_err(io::Error::other)?;
        Ok(Self {
            database: Arc::new(database),
            writes: Arc::default(),
            state_machine_slot: Arc::new(Semaphore::new(1)),
            identity: Arc::new(identity.clone()),
            config: PhantomData,
        })
    }

    fn shared_handle(&self) -> Self {
        Self {
            database: self.database.clone(),
            writes: self.writes.clone(),
            state_machine_slot: self.state_machine_slot.clone(),
            identity: self.identity.clone(),
            config: PhantomData,
        }
    }

    async fn read<T: DeserializeOwned + Send + 'static>(
        &self,
        key: &'static str,
    ) -> io::Result<Option<T>> {
        let database = self.database.clone();
        blocking(move || {
            let transaction = database.begin_read().map_err(io::Error::other)?;
            let meta = transaction.open_table(META).map_err(io::Error::other)?;
            read_meta(&meta, key)
        })
        .await
    }

    async fn write_meta<T: Serialize + Send + 'static>(
        &mut self,
        key: &'static str,
        value: Option<T>,
    ) -> io::Result<()> {
        self.transaction(move |transaction| set_meta(transaction, key, value.as_ref()))
            .await
    }

    async fn transaction(
        &mut self,
        update: impl FnOnce(&WriteTransaction) -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        let database = self.database.clone();
        // Keep the write ordered even if the caller drops its future.
        let write_order = self.writes.clone().lock_owned().await;
        blocking(move || {
            let _guard = write_order;
            let transaction = durable_write(&database)?;
            update(&transaction)?;
            transaction.commit().map_err(io::Error::other)
        })
        .await
    }
}

impl<C> RaftLogReader<C> for LogStore<C>
where
    C: RaftTypeConfig,
    C::Entry: Serialize + DeserializeOwned,
    VoteOf<C>: Serialize + DeserializeOwned,
{
    async fn try_get_log_entries<R: RangeBounds<u64> + Clone + Debug + Send>(
        &mut self,
        range: R,
    ) -> io::Result<Vec<C::Entry>> {
        let database = self.database.clone();
        let range = (range.start_bound().cloned(), range.end_bound().cloned());
        blocking(move || {
            let transaction = database.begin_read().map_err(io::Error::other)?;
            let entries = transaction.open_table(ENTRIES).map_err(io::Error::other)?;
            entries
                .range(range)
                .map_err(io::Error::other)?
                .map(|entry| {
                    let (_, value) = entry.map_err(io::Error::other)?;
                    decode(value.value())
                })
                .collect()
        })
        .await
    }

    async fn read_vote(&mut self) -> io::Result<Option<VoteOf<C>>> {
        self.read(VOTE).await
    }
}

impl<C> RaftLogStorage<C> for LogStore<C>
where
    C: RaftTypeConfig,
    C::Entry: Serialize + DeserializeOwned,
    LogIdOf<C>: Serialize + DeserializeOwned,
    VoteOf<C>: Serialize + DeserializeOwned,
{
    type LogReader = Self;

    async fn get_log_state(&mut self) -> io::Result<LogState<C>> {
        let database = self.database.clone();
        blocking(move || {
            let transaction = database.begin_read().map_err(io::Error::other)?;
            let meta = transaction.open_table(META).map_err(io::Error::other)?;
            let entries = transaction.open_table(ENTRIES).map_err(io::Error::other)?;
            let last_purged_log_id = read_meta::<LogIdOf<C>>(&meta, PURGED)?;
            let last_log_id = match entries.last().map_err(io::Error::other)? {
                Some((_, entry)) => Some(decode::<C::Entry>(entry.value())?.log_id()),
                None => last_purged_log_id.clone(),
            };
            Ok(LogState {
                last_purged_log_id,
                last_log_id,
            })
        })
        .await
    }

    async fn get_log_reader(&mut self) -> Self {
        self.shared_handle()
    }

    async fn save_vote(&mut self, vote: &VoteOf<C>) -> io::Result<()> {
        self.write_meta(VOTE, Some(vote.clone())).await
    }

    async fn save_committed(&mut self, committed: Option<LogIdOf<C>>) -> io::Result<()> {
        self.write_meta(COMMITTED, committed).await
    }

    async fn read_committed(&mut self) -> io::Result<Option<LogIdOf<C>>> {
        self.read(COMMITTED).await
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<C>) -> io::Result<()>
    where
        I: IntoIterator<Item = C::Entry> + Send,
        I::IntoIter: Send,
    {
        let entries: Vec<_> = entries.into_iter().collect();
        self.transaction(move |transaction| {
            let mut log = transaction.open_table(ENTRIES).map_err(io::Error::other)?;
            let meta = transaction.open_table(META).map_err(io::Error::other)?;
            let mut previous = match log.last().map_err(io::Error::other)? {
                Some((key, _)) => Some(key.value()),
                None => read_meta::<LogIdOf<C>>(&meta, PURGED)?.map(|id| id.index()),
            };
            for entry in entries {
                let index = entry.index();
                if previous.is_some_and(|last| last.checked_add(1) != Some(index)) {
                    return Err(invalid("Raft append is not consecutive"));
                }
                let bytes = serde_json::to_vec(&entry).map_err(io::Error::other)?;
                log.insert(index, bytes.as_slice())
                    .map_err(io::Error::other)?;
                previous = Some(index);
            }
            Ok(())
        })
        .await?;
        callback.io_completed(Ok(()));
        Ok(())
    }

    async fn truncate_after(&mut self, last: Option<LogIdOf<C>>) -> io::Result<()> {
        self.transaction(move |transaction| {
            let mut log = transaction.open_table(ENTRIES).map_err(io::Error::other)?;
            if let Some(last) = last {
                use std::ops::Bound::{Excluded, Unbounded};
                log.retain_in((Excluded(last.index()), Unbounded), |_, _| false)
                    .map_err(io::Error::other)?;
            } else {
                log.retain(|_, _| false).map_err(io::Error::other)?;
            }
            Ok(())
        })
        .await
    }

    async fn purge(&mut self, last: LogIdOf<C>) -> io::Result<()> {
        self.transaction(move |transaction| {
            {
                let mut log = transaction.open_table(ENTRIES).map_err(io::Error::other)?;
                log.retain_in(..=last.index(), |_, _| false)
                    .map_err(io::Error::other)?;
            }
            set_meta(transaction, PURGED, Some(&last))
        })
        .await
    }
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(io::Error::other)?
}

fn durable_write(database: &Database) -> io::Result<WriteTransaction> {
    let mut transaction = database.begin_write().map_err(io::Error::other)?;
    transaction
        .set_durability(Durability::Immediate)
        .map_err(io::Error::other)?;
    Ok(transaction)
}

fn read_meta<T: DeserializeOwned>(
    meta: &impl ReadableTable<&'static str, &'static [u8]>,
    key: &str,
) -> io::Result<Option<T>> {
    meta.get(key)
        .map_err(io::Error::other)?
        .map(|value| decode(value.value()))
        .transpose()
}

fn set_meta<T: Serialize>(
    transaction: &WriteTransaction,
    key: &str,
    value: Option<&T>,
) -> io::Result<()> {
    let mut meta = transaction.open_table(META).map_err(io::Error::other)?;
    if let Some(value) = value {
        let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
        meta.insert(key, bytes.as_slice())
            .map_err(io::Error::other)?;
    } else {
        meta.remove(key).map_err(io::Error::other)?;
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
