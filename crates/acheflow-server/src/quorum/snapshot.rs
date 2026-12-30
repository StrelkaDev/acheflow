use super::{GroupIdentity, LogStore, META, blocking, decode, durable_write, invalid};
use futures_util::{Stream, TryStreamExt};
use openraft::RaftTypeConfig;
use openraft::entry::RaftEntry;
use openraft::storage::{EntryResponder, RaftSnapshotBuilder, RaftStateMachine};
use openraft::type_config::alias::{LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf};
use redb::ReadableDatabase;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{io, io::Cursor, sync::Arc};
use tokio::sync::{Mutex, OwnedSemaphorePermit};

const CHECKPOINT: &str = "applied_state_v1";
pub(crate) const MAX_CHECKPOINT_BYTES: usize = 16 * 1024 * 1024;

/// The replicated application state. Apply must be deterministic and perform
/// no external effects. Only the resulting state and its response are published.
pub trait ReplicatedState<C: RaftTypeConfig>:
    Clone + Serialize + DeserializeOwned + Send + Sync + 'static
{
    fn apply(&mut self, entry: &C::Entry) -> C::R;
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint<M, S> {
    network_id: String,
    workspace_id: Option<String>,
    meta: M,
    state: S,
}

type Applied<C, S> = Checkpoint<SnapshotMetaOf<C>, S>;

/// Stores applied state and its Raft position in one durable transaction.
/// Each persisted checkpoint can also be exported as a Raft snapshot.
pub struct StateMachine<C: RaftTypeConfig, S> {
    store: LogStore<C>,
    current: Arc<Mutex<Arc<Applied<C, S>>>>,
    slot: Arc<OwnedSemaphorePermit>,
}

impl<C: RaftTypeConfig, S> StateMachine<C, S> {
    pub(crate) fn identity(&self) -> &GroupIdentity {
        &self.store.identity
    }
}

impl<C: RaftTypeConfig> LogStore<C>
where
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    /// Attach the only state machine for this Raft node. The seed state is used
    /// for a pristine group.
    pub async fn state_machine<S: ReplicatedState<C>>(
        &self,
        seed: S,
    ) -> io::Result<StateMachine<C, S>> {
        let slot = self
            .state_machine_slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Raft state machine is already attached",
                )
            })?;
        let database = self.database.clone();
        let identity = self.identity.clone();
        let applied = blocking(move || {
            let read = database.begin_read().map_err(io::Error::other)?;
            let meta = read.open_table(META).map_err(io::Error::other)?;
            let checkpoint = meta.get(CHECKPOINT).map_err(io::Error::other)?;
            if let Some(checkpoint) = checkpoint {
                return parse::<C, S>(checkpoint.value(), &identity);
            }
            Ok(Checkpoint {
                network_id: identity.network_id.clone(),
                workspace_id: identity.workspace_id.clone(),
                meta: SnapshotMetaOf::<C> {
                    last_log_id: None,
                    last_membership: Default::default(),
                },
                state: seed,
            })
        })
        .await?;
        Ok(StateMachine {
            store: self.shared_handle(),
            current: Arc::new(Mutex::new(Arc::new(applied))),
            slot: Arc::new(slot),
        })
    }
}

impl<C: RaftTypeConfig, S: ReplicatedState<C>> StateMachine<C, S>
where
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    /// The local applied view. An authoritative read additionally needs a Raft read barrier.
    pub async fn applied(&self) -> S {
        self.current.lock().await.state.clone()
    }

    pub(crate) fn validate_snapshot(
        identity: &GroupIdentity,
        meta: &SnapshotMetaOf<C>,
        bytes: &[u8],
    ) -> io::Result<()> {
        parse_snapshot::<C, S>(bytes, identity, meta).map(|_| ())
    }

    async fn persist(
        &mut self,
        current: tokio::sync::OwnedMutexGuard<Arc<Applied<C, S>>>,
        next: Applied<C, S>,
    ) -> io::Result<()> {
        let database = self.store.database.clone();
        let write_order = self.store.writes.clone().lock_owned().await;
        // A cancelled Raft worker must not release its slot while its IO can
        // still update the database behind a replacement state machine.
        let slot = self.slot.clone();
        blocking(move || {
            let _guard = write_order;
            let _slot = slot;
            let bytes = encode(&next)?;
            let transaction = durable_write(&database)?;
            transaction
                .open_table(META)
                .map_err(io::Error::other)?
                .insert(CHECKPOINT, bytes.as_slice())
                .map_err(io::Error::other)?;
            transaction.commit().map_err(io::Error::other)?;
            let mut current = current;
            *current = Arc::new(next);
            Ok(())
        })
        .await
    }
}

impl<C: RaftTypeConfig, S: ReplicatedState<C>> RaftStateMachine<C> for StateMachine<C, S>
where
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    type SnapshotData = Cursor<Vec<u8>>;
    type SnapshotBuilder = SnapshotBuilder<C, S>;

    async fn applied_state(&mut self) -> io::Result<(Option<LogIdOf<C>>, StoredMembershipOf<C>)> {
        let guard = self.current.lock().await;
        Ok((
            guard.meta.last_log_id.clone(),
            guard.meta.last_membership.clone(),
        ))
    }

    async fn apply<Entries>(&mut self, mut entries: Entries) -> io::Result<()>
    where
        Entries: Stream<Item = io::Result<EntryResponder<C>>> + Unpin + Send,
    {
        while let Some((entry, responder)) = entries.try_next().await? {
            let current = self.current.clone().lock_owned().await;
            let log_id = entry.log_id();
            if current
                .meta
                .last_log_id
                .as_ref()
                .is_some_and(|last| last.index().checked_add(1) != Some(log_id.index()))
            {
                return Err(invalid("Raft apply is not consecutive"));
            }
            let mut state = current.state.clone();
            let response = state.apply(&entry);
            let last_membership = match entry.get_membership() {
                Some(membership) => {
                    StoredMembershipOf::<C>::new(Some(log_id.clone()), membership.clone())
                }
                None => current.meta.last_membership.clone(),
            };
            let next = Checkpoint {
                network_id: current.network_id.clone(),
                workspace_id: current.workspace_id.clone(),
                meta: SnapshotMetaOf::<C> {
                    last_log_id: Some(log_id),
                    last_membership,
                },
                state,
            };
            self.persist(current, next).await?;
            if let Some(responder) = responder {
                responder.send(response);
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        SnapshotBuilder(self.current.lock().await.clone())
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMetaOf<C>,
        snapshot: Self::SnapshotData,
    ) -> io::Result<()> {
        let bytes = snapshot.into_inner();
        let identity = self.store.identity.clone();
        let meta = meta.clone();
        let next = blocking(move || parse_snapshot::<C, S>(&bytes, &identity, &meta)).await?;
        let current = self.current.clone().lock_owned().await;
        let next_index = next.meta.last_log_id.as_ref().map(|id| id.index());
        let current_index = current.meta.last_log_id.as_ref().map(|id| id.index());
        if next_index < current_index || (next_index == current_index && next.meta != current.meta)
        {
            return Err(invalid("Raft snapshot conflicts with applied state"));
        }
        if next_index == current_index {
            return Ok(());
        }
        self.persist(current, next).await
    }

    async fn get_current_snapshot(
        &mut self,
    ) -> io::Result<Option<SnapshotOf<C, Self::SnapshotData>>> {
        let mut builder = self.get_snapshot_builder().await;
        if builder.0.meta.last_log_id.is_none() {
            return Ok(None);
        }
        builder.build_snapshot().await.map(Some)
    }
}

pub struct SnapshotBuilder<C: RaftTypeConfig, S>(Arc<Applied<C, S>>);

impl<C: RaftTypeConfig, S: ReplicatedState<C>> RaftSnapshotBuilder<C> for SnapshotBuilder<C, S>
where
    SnapshotMetaOf<C>: Serialize + DeserializeOwned,
{
    type SnapshotData = Cursor<Vec<u8>>;

    async fn build_snapshot(&mut self) -> io::Result<SnapshotOf<C, Self::SnapshotData>> {
        let applied = self.0.clone();
        blocking(move || {
            Ok(SnapshotOf::<C, Self::SnapshotData> {
                meta: applied.meta.clone(),
                snapshot: Cursor::new(encode(&*applied)?),
            })
        })
        .await
    }
}

fn encode<M: Serialize, S: Serialize>(checkpoint: &Checkpoint<M, S>) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(checkpoint).map_err(io::Error::other)?;
    if bytes.len() > MAX_CHECKPOINT_BYTES {
        return Err(invalid("Raft snapshot exceeds storage limit"));
    }
    Ok(bytes)
}

fn parse_snapshot<C: RaftTypeConfig, S: DeserializeOwned>(
    bytes: &[u8],
    identity: &GroupIdentity,
    meta: &SnapshotMetaOf<C>,
) -> io::Result<Applied<C, S>>
where
    SnapshotMetaOf<C>: DeserializeOwned,
{
    let checkpoint = parse::<C, S>(bytes, identity)?;
    if &checkpoint.meta != meta {
        return Err(invalid(
            "Raft snapshot metadata does not match its contents",
        ));
    }
    Ok(checkpoint)
}

fn parse<C: RaftTypeConfig, S: DeserializeOwned>(
    bytes: &[u8],
    identity: &GroupIdentity,
) -> io::Result<Applied<C, S>>
where
    SnapshotMetaOf<C>: DeserializeOwned,
{
    if bytes.len() > MAX_CHECKPOINT_BYTES {
        return Err(invalid("Raft snapshot exceeds storage limit"));
    }
    let checkpoint: Applied<C, S> = decode(bytes)?;
    if checkpoint.network_id != identity.network_id
        || checkpoint.workspace_id != identity.workspace_id
    {
        return Err(invalid("Raft snapshot belongs to a different group"));
    }
    if let Some(membership_id) = checkpoint.meta.last_membership.log_id()
        && checkpoint.meta.last_log_id.as_ref().is_none_or(|last| {
            membership_id.index() > last.index()
                || (membership_id.index() == last.index() && membership_id != last)
        })
    {
        return Err(invalid(
            "Raft snapshot membership is ahead of its applied position",
        ));
    }
    Ok(checkpoint)
}
