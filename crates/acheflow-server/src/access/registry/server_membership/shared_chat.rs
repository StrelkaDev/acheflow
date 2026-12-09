use super::*;
use acheflow_control::interaction::validate_message;
use acheflow_extension_api::integration::valid_id;
use acheflow_media_api::server_membership::{
    ChatHistoryCursor, ChatHistoryEvent, ChatHistoryPage, ChatHistoryQuery, ChatHistoryRecord,
    SHARED_CHAT_BATCH, SharedChatEvent, SharedChatPage, SharedChatPublish, SharedChatQuery,
    SharedChatRecord,
};
use std::collections::{HashSet, VecDeque};
use tokio::time::Instant;

mod journal;

const HISTORY: usize = 2000;
const HISTORY_BYTES: usize = 8 * 1024 * 1024;
const HISTORY_PAGE_SIZE: usize = 24;
const SEEN: usize = HISTORY * 4;

pub(in crate::access::registry) struct ChatFeed {
    state: FeedState,
    journal: journal::Journal,
}

#[derive(Default)]
struct FeedState {
    workspace: String,
    epoch: String,
    cursor: u64,
    records: VecDeque<(SharedChatRecord, usize)>,
    bytes: usize,
    seen: HashSet<EventKey>,
    order: VecDeque<EventKey>,
}

#[derive(Clone, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
struct EventKey(String, String, EventIdentity);

#[derive(Clone, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
enum EventIdentity {
    Message(String),
    Delete(String),
    Clear(String),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct JournalRow {
    key: EventKey,
    record: SharedChatRecord,
}

impl FeedState {
    fn retain_record(&mut self, record: SharedChatRecord) {
        let bytes = serde_json::to_vec(&record)
            .expect("chat record is serializable")
            .len();
        self.bytes += bytes;
        self.records.push_back((record, bytes));
        while self.records.len() > HISTORY || self.bytes > HISTORY_BYTES {
            let (_, removed) = self.records.pop_front().unwrap();
            self.bytes -= removed;
        }
    }

    fn apply(&mut self, rows: Vec<JournalRow>) {
        for row in rows {
            self.seen.insert(row.key.clone());
            self.order.push_back(row.key);
            if self.order.len() > SEEN
                && let Some(old) = self.order.pop_front()
            {
                self.seen.remove(&old);
            }
            self.cursor = row.record.cursor;
            self.retain_record(row.record);
        }
    }
}

impl ChatFeed {
    pub(in crate::access::registry) fn open(path: PathBuf) -> Result<Self> {
        let (journal, state) = journal::Journal::open(path)?;
        Ok(Self { state, journal })
    }

    fn append(&mut self, batch: SharedChatPublish) -> Result<()> {
        let mut next = if self.state.workspace == batch.workspace_id {
            None
        } else {
            Some(FeedState {
                workspace: batch.workspace_id,
                epoch: random(16)?,
                ..FeedState::default()
            })
        };
        let state = next.as_mut().unwrap_or(&mut self.state);
        let provider = batch.assignment.provider;
        let channel = batch.assignment.channel_id;
        let mut pending = HashSet::new();
        let mut rows = Vec::new();
        for item in batch.items {
            let identity = match &item.event {
                SharedChatEvent::Message { message } => {
                    let deleted = EventKey(
                        provider.clone(),
                        channel.clone(),
                        EventIdentity::Delete(message.message_id.clone()),
                    );
                    if state.seen.contains(&deleted) || pending.contains(&deleted) {
                        continue;
                    }
                    EventIdentity::Message(message.message_id.clone())
                }
                SharedChatEvent::Delete { message_id } => EventIdentity::Delete(message_id.clone()),
                SharedChatEvent::Clear {} => EventIdentity::Clear(item.id),
            };
            let key = EventKey(provider.clone(), channel.clone(), identity);
            if state.seen.contains(&key) || !pending.insert(key.clone()) {
                continue;
            }
            let cursor = state
                .cursor
                .checked_add(rows.len() as u64 + 1)
                .ok_or_else(journal::chat_unavailable)?;
            rows.push(JournalRow {
                key,
                record: SharedChatRecord {
                    cursor,
                    provider: provider.clone(),
                    channel_id: channel.clone(),
                    occurred_at_ms: item.occurred_at_ms,
                    event: item.event,
                },
            });
        }
        if !rows.is_empty() {
            self.journal.commit(state, &rows)?;
            state.apply(rows);
            if let Some(next) = next {
                self.state = next;
            }
        }
        Ok(())
    }

    fn page(&self, query: SharedChatQuery) -> SharedChatPage {
        if self.state.workspace != query.workspace_id {
            return SharedChatPage {
                epoch: String::new(),
                records: Vec::new(),
                gap: query.after > 0,
            };
        }
        let same_epoch = query.epoch.as_deref() == Some(&self.state.epoch);
        let after = if same_epoch && query.after <= self.state.cursor {
            query.after
        } else {
            0
        };
        SharedChatPage {
            epoch: self.state.epoch.clone(),
            gap: query.after > 0
                && (!same_epoch
                    || query.after > self.state.cursor
                    || self
                        .state
                        .records
                        .front()
                        .is_some_and(|(record, _)| query.after < record.cursor.saturating_sub(1))),
            records: self
                .state
                .records
                .iter()
                .filter(|(record, _)| record.cursor > after)
                .take(SHARED_CHAT_BATCH)
                .map(|(record, _)| record.clone())
                .collect(),
        }
    }

    fn history(&self, query: ChatHistoryQuery) -> ChatHistoryPage {
        let mut page = ChatHistoryPage {
            records: Vec::new(),
            older: None,
            gap: false,
        };
        if self.state.workspace != query.workspace_id {
            page.gap = query.before.is_some();
            return page;
        }
        let first = self.state.records.front().map(|(record, _)| record.cursor);
        let stale = query.before.is_some_and(|before| {
            query.epoch.as_deref() != Some(self.state.epoch.as_str())
                || before > self.state.cursor
                || first.is_none_or(|first| before <= first)
        });
        page.gap = stale;
        let before = query.before.filter(|_| !stale);
        let mut cleared = HashSet::new();
        let mut deleted = HashSet::new();
        // Inspect newer moderation events even when returning an older page.
        for (record, _) in self.state.records.iter().rev() {
            let channel = (record.provider.as_str(), record.channel_id.as_str());
            let visible = before.is_none_or(|before| record.cursor < before);
            if visible && page.records.len() == HISTORY_PAGE_SIZE {
                page.older = page.records.last().map(|oldest| ChatHistoryCursor {
                    epoch: self.state.epoch.clone(),
                    before: oldest.cursor,
                });
                break;
            }
            let event = match &record.event {
                SharedChatEvent::Clear {} => {
                    cleared.insert(channel);
                    ChatHistoryEvent::Clear {}
                }
                SharedChatEvent::Delete { message_id } => {
                    deleted.insert((channel, message_id.as_str()));
                    if !visible {
                        continue;
                    }
                    ChatHistoryEvent::Delete {
                        message_id: message_id.clone(),
                    }
                }
                SharedChatEvent::Message { message } => {
                    if !visible {
                        continue;
                    }
                    if cleared.contains(&channel)
                        || deleted.contains(&(channel, message.message_id.as_str()))
                    {
                        ChatHistoryEvent::Redacted {}
                    } else {
                        ChatHistoryEvent::Message {
                            display_name: message.display_name.clone(),
                            text: message.text.clone(),
                        }
                    }
                }
            };
            if visible {
                page.records.push(ChatHistoryRecord {
                    cursor: record.cursor,
                    provider: record.provider.clone(),
                    channel_id: record.channel_id.clone(),
                    occurred_at_ms: match &record.event {
                        SharedChatEvent::Message { message } => Some(message.occurred_at_ms),
                        _ => record.occurred_at_ms,
                    },
                    event,
                });
            }
        }
        page
    }
}

impl Registry {
    pub(in crate::access) fn publish_shared_chat(
        &self,
        token: Option<&str>,
        workspace: Option<&str>,
        batch: SharedChatPublish,
    ) -> Result<()> {
        let invalid = || Error(400, "Invalid shared chat event.");
        if batch.items.is_empty() || batch.items.len() > SHARED_CHAT_BATCH {
            return Err(invalid());
        }
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        let server = match token {
            Some(token) => &inner.workspace_peer(token, &batch.workspace_id)?.id,
            None => &inner.disk.server_id,
        };
        if workspace != Some(&batch.workspace_id) {
            return Err(Error(
                409,
                "Chat workspace is not active on the coordinator.",
            ));
        }
        if !inner
            .collectors
            .owns(server, &batch.assignment, Instant::now())
        {
            return Err(Error(409, "Chat collector assignment ended."));
        }
        for item in &batch.items {
            if !valid_id(&item.id, 128) {
                return Err(invalid());
            }
            match &item.event {
                SharedChatEvent::Message { message } => {
                    if message.platform != batch.assignment.provider
                        || message.channel_id != batch.assignment.channel_id
                    {
                        return Err(invalid());
                    }
                    validate_message(message).map_err(|_| invalid())?;
                }
                SharedChatEvent::Delete { message_id } if !valid_id(message_id, 256) => {
                    return Err(invalid());
                }
                _ => {}
            }
        }
        inner
            .shared_chat
            .as_mut()
            .ok_or_else(journal::chat_unavailable)?
            .append(batch)
    }

    pub(in crate::access) fn shared_chat_page(
        &self,
        token: Option<&str>,
        workspace: Option<&str>,
        query: SharedChatQuery,
    ) -> Result<SharedChatPage> {
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        if let Some(token) = token {
            inner.workspace_peer(token, &query.workspace_id)?;
        }
        if workspace != Some(&query.workspace_id) {
            return Err(Error(
                409,
                "Chat workspace is not active on the coordinator.",
            ));
        }
        Ok(inner
            .shared_chat
            .as_ref()
            .ok_or_else(journal::chat_unavailable)?
            .page(query))
    }

    pub(in crate::access) fn shared_chat_history(
        &self,
        token: Option<&str>,
        workspace: Option<&str>,
        query: ChatHistoryQuery,
    ) -> Result<ChatHistoryPage> {
        if query.before.is_some() != query.epoch.is_some() {
            return Err(Error(400, "Invalid chat history cursor."));
        }
        let inner = self.inner.lock().map_err(|_| unavailable())?;
        let membership = &inner.disk.server_membership;
        membership.allow_coordination()?;
        if let Some(token) = token {
            inner.workspace_peer(token, &query.workspace_id)?;
        }
        if workspace != Some(query.workspace_id.as_str()) {
            return Err(Error(
                409,
                "Chat workspace is not active on the coordinator.",
            ));
        }
        Ok(inner
            .shared_chat
            .as_ref()
            .ok_or_else(journal::chat_unavailable)?
            .history(query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_extension_api::interaction::ChatMessage;
    use acheflow_media_api::server_membership::{ChatCollectorRequest, SharedChatItem};

    fn message(id: &str, text: String) -> SharedChatItem {
        SharedChatItem {
            id: format!("item-{id}"),
            occurred_at_ms: None,
            event: SharedChatEvent::Message {
                message: ChatMessage {
                    platform: "fixture".into(),
                    channel_id: "channel".into(),
                    message_id: id.into(),
                    user_id: "viewer".into(),
                    display_name: "Viewer".into(),
                    text,
                    roles: vec![],
                    occurred_at_ms: 0,
                },
            },
        }
    }

    fn batch(items: Vec<SharedChatItem>) -> SharedChatPublish {
        SharedChatPublish {
            workspace_id: "project".into(),
            assignment: ChatCollectorRequest {
                provider: "fixture".into(),
                channel_id: "channel".into(),
                worker_id: "worker".into(),
                generation: Some("generation".into()),
            },
            items,
        }
    }

    #[test]
    fn restart_preserves_history_deduplication_and_cursor_after_an_incomplete_write() {
        let directory = crate::access::tests::Directory::new();
        let path = directory.path().with_extension("chat.jsonl");
        let clear = SharedChatItem {
            id: "clear".into(),
            occurred_at_ms: None,
            event: SharedChatEvent::Clear {},
        };
        let mut feed = ChatFeed::open(path.clone()).unwrap();
        feed.append(batch(vec![
            message("first", "First".into()),
            clear.clone(),
            message("next", "Next".into()),
            SharedChatItem {
                id: "delete".into(),
                occurred_at_ms: None,
                event: SharedChatEvent::Delete {
                    message_id: "unseen".into(),
                },
            },
            message("unseen", "Deleted before receiving".into()),
        ]))
        .unwrap();
        assert_eq!(feed.state.cursor, 4);
        let epoch = feed.state.epoch.clone();
        drop(feed);

        let valid_size = std::fs::metadata(&path).unwrap().len();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"[{\"key\":")
            .unwrap();
        let mut feed = ChatFeed::open(path.clone()).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), valid_size);
        assert_eq!(feed.state.epoch, epoch);
        assert!(
            feed.page(SharedChatQuery {
                workspace_id: "empty-project".into(),
                epoch: None,
                after: 0,
            })
            .records
            .is_empty()
        );
        feed.append(batch(vec![
            message("first", "Replay".into()),
            clear,
            message("fresh", "Fresh".into()),
        ]))
        .unwrap();
        let page = feed.page(SharedChatQuery {
            workspace_id: "project".into(),
            epoch: Some(epoch),
            after: 4,
        });
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].cursor, 5);
        assert!(
            matches!(&page.records[0].event, SharedChatEvent::Message { message } if message.message_id == "fresh")
        );
    }

    #[test]
    fn older_chat_pages_apply_moderation_from_newer_pages() {
        let directory = crate::access::tests::Directory::new();
        let path = directory.path().with_extension("chat.jsonl");
        let mut feed = ChatFeed::open(path.clone()).unwrap();
        feed.append(batch(vec![message("cleared", "Hidden by clear".into())]))
            .unwrap();
        let mut other_message = message("cleared", "Unaffected".into());
        if let SharedChatEvent::Message { message } = &mut other_message.event {
            message.channel_id = "other".into();
        }
        let mut other_channel = batch(vec![other_message]);
        other_channel.assignment.channel_id = "other".into();
        feed.append(other_channel).unwrap();
        feed.append(batch(vec![
            SharedChatItem {
                id: "clear".into(),
                occurred_at_ms: None,
                event: SharedChatEvent::Clear {},
            },
            message("deleted", "Hidden by deletion".into()),
            message("visible", "Visible".into()),
        ]))
        .unwrap();
        for index in 0..HISTORY_PAGE_SIZE {
            feed.append(batch(vec![message(&format!("new-{index}"), "New".into())]))
                .unwrap();
        }
        feed.append(batch(vec![SharedChatItem {
            id: "delete".into(),
            occurred_at_ms: None,
            event: SharedChatEvent::Delete {
                message_id: "deleted".into(),
            },
        }]))
        .unwrap();
        let latest = feed.history(ChatHistoryQuery {
            workspace_id: "project".into(),
            epoch: None,
            before: None,
        });
        assert_eq!(latest.records.len(), HISTORY_PAGE_SIZE);
        assert!(matches!(
            latest.records[0].event,
            ChatHistoryEvent::Delete { .. }
        ));
        let cursor = latest.older.unwrap();
        drop(feed);
        let feed = ChatFeed::open(path).unwrap();
        let older = feed.history(ChatHistoryQuery {
            workspace_id: "project".into(),
            epoch: Some(cursor.epoch),
            before: Some(cursor.before),
        });
        assert!(!older.gap);
        assert!(older.older.is_none());
        let event = |position| {
            &older
                .records
                .iter()
                .find(|row| row.cursor == position)
                .unwrap()
                .event
        };
        assert!(matches!(event(1), ChatHistoryEvent::Redacted {}));
        assert!(matches!(event(2), ChatHistoryEvent::Message { text, .. } if text == "Unaffected"));
        assert!(matches!(event(3), ChatHistoryEvent::Clear {}));
        assert!(matches!(event(4), ChatHistoryEvent::Redacted {}));
        assert!(matches!(event(5), ChatHistoryEvent::Message { text, .. } if text == "Visible"));
    }

    #[test]
    fn compaction_keeps_recent_records_and_deduplication_keys() {
        use std::io::{BufRead, BufReader};
        let directory = crate::access::tests::Directory::new();
        let path = directory.path().with_extension("chat.jsonl");
        let mut feed = ChatFeed::open(path.clone()).unwrap();
        for start in (0..100).step_by(SHARED_CHAT_BATCH) {
            let items = (start..(start + SHARED_CHAT_BATCH).min(100))
                .map(|index| message(&index.to_string(), "\0".repeat(8192)))
                .collect();
            feed.append(batch(items)).unwrap();
        }
        let mut header = String::new();
        BufReader::new(File::open(&path).unwrap())
            .read_line(&mut header)
            .unwrap();
        let checkpoint: serde_json::Value = serde_json::from_str(&header).unwrap();
        assert!(checkpoint["cursor"].as_u64().unwrap() > 0);
        let epoch = feed.state.epoch.clone();
        drop(feed);

        let mut feed = ChatFeed::open(path).unwrap();
        assert_eq!(feed.state.epoch, epoch);
        assert_eq!(feed.state.cursor, 100);
        feed.append(batch(vec![message("0", "Replay".into())]))
            .unwrap();
        assert_eq!(feed.state.cursor, 100);
    }
}
