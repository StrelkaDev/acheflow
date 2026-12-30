use super::*;
use crate::access::denied;
use acheflow_extension_api::{client_execution::Capability, integration::valid_id};
use acheflow_media_api::project_events::{
    EventBatch, EventInput, EventKind, EventPage, EventQuery, EventRecord, ProjectEvent,
    RunTransition, TEAM_CHAT_TEXT_LIMIT,
};
use acheflow_media_api::server_membership::ServerRoster;
use acheflow_media_api::{server_workspace::ProjectId, workspace::Workspace};
use std::{collections::VecDeque, fs};

const BATCH_LIMIT: usize = acheflow_media_api::peer_messages::MAX_MESSAGES;
pub(in crate::access) const PAGE_LIMIT: usize = 24;
const RECORD_LIMIT: usize = 1000;
const KEY_LIMIT: usize = 4000;
const RECORD_BYTES: usize = 4 * 1024 * 1024;
const STAGED_BYTES: usize = 2 * 1024 * 1024;
const FILE_BYTES: usize = 8 * 1024 * 1024 + STAGED_BYTES;
const STAGED_LIMIT: usize = 256;

fn storage_error() -> Error {
    Error(503, "Project event journal is unavailable.")
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
enum Key {
    Donation(String, String, String),
    DonationCorrection(String, String, String, u64),
    Interaction(String, String),
    InteractionRequested(String, String),
    ClientExecution(String, String),
    LiveFormat(String, String, RunTransition),
    RelayRoute(String, String, RunTransition),
    Poll(String, String),
    TeamChat(String, String, String),
}

impl Key {
    fn for_input(server: &str, input: &EventInput) -> Self {
        match &input.event {
            ProjectEvent::Donation { donation } => Self::Donation(
                input.source.clone(),
                donation.channel_id.clone(),
                donation.id.clone(),
            ),
            ProjectEvent::DonationCorrection {
                donation,
                source_revision,
            } => Self::DonationCorrection(
                input.source.clone(),
                donation.channel_id.clone(),
                donation.id.clone(),
                *source_revision,
            ),
            ProjectEvent::Interaction {
                event_id, outcome, ..
            } => {
                let key = if matches!(
                    outcome,
                    acheflow_media_api::project_events::InteractionOutcome::Unknown
                ) {
                    format!("{event_id}:unknown")
                } else {
                    event_id.clone()
                };
                Self::Interaction(input.source.clone(), key)
            }
            ProjectEvent::InteractionRequested { event_id, .. } => {
                Self::InteractionRequested(input.source.clone(), event_id.clone())
            }
            ProjectEvent::ClientExecution { event_id, .. } => {
                Self::ClientExecution(server.into(), event_id.clone())
            }
            ProjectEvent::LiveFormat {
                run_id, transition, ..
            } => Self::LiveFormat(server.into(), run_id.clone(), *transition),
            ProjectEvent::RelayRoute {
                run_id, transition, ..
            } => Self::RelayRoute(server.into(), run_id.clone(), *transition),
            ProjectEvent::Poll { update } => {
                Self::Poll(input.source.clone(), update.event_id.clone())
            }
            ProjectEvent::TeamChat { message } => {
                Self::TeamChat(server.into(), message.user_id.clone(), message.id.clone())
            }
        }
    }
}

const OUTBOX_LIMIT_PER_KIND: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct QueuedObservation {
    network: String,
    pub ticket: String,
    pub input: EventInput,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::access) struct PendingDelivery {
    pub network: String,
    pub input: EventInput,
    pub recipients: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_id: Option<String>,
}

pub(in crate::access) enum DeliveryReceipt<'a> {
    TeamChat {
        user_id: &'a str,
        message_id: &'a str,
    },
    Observation(&'a ProjectId, &'a str),
}

impl DeliveryReceipt<'_> {
    fn matches(&self, entry: &PendingDelivery) -> bool {
        match *self {
            Self::TeamChat {
                user_id,
                message_id,
            } => {
                matches!(&entry.input.event, ProjectEvent::TeamChat { message }
                    if message.user_id == user_id && message.id == message_id)
            }
            Self::Observation(_, id) => entry.observation_id.as_deref() == Some(id),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    project_id: Option<ProjectId>,
    version: u8,
    workspace: String,
    cursor: u64,
    records: VecDeque<EventRecord>,
    keys: VecDeque<Key>,
    #[serde(default, rename = "team_outbox", skip_serializing_if = "Vec::is_empty")]
    outbox: Vec<PendingDelivery>,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    staged: VecDeque<QueuedObservation>,
    #[serde(skip)]
    bytes: usize,
}

pub(super) struct Store {
    directory: PathBuf,
    book: Option<Book>,
}

impl Store {
    pub(super) fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            book: None,
        }
    }

    fn path(&self, workspace: &str, project: Option<&ProjectId>) -> Result<PathBuf> {
        if workspace.is_empty()
            || workspace.len() > 128
            || !workspace
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(Error(400, "Invalid project identity."));
        }
        let scope = project.map_or("team", ProjectId::as_str);
        Ok(self.directory.join(format!("{workspace}.{scope}.json")))
    }

    fn book(&mut self, workspace: &str, project: Option<&ProjectId>) -> Result<&Book> {
        if !self
            .book
            .as_ref()
            .is_some_and(|book| book.workspace == workspace && book.project_id.as_ref() == project)
        {
            let path = self.path(workspace, project)?;
            let book = match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() && metadata.len() <= FILE_BYTES as u64 => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if metadata.permissions().mode() & 0o077 != 0 {
                            return Err(storage_error());
                        }
                    }
                    let mut book: Book =
                        serde_json::from_slice(&fs::read(path).map_err(|_| storage_error())?)
                            .map_err(|_| storage_error())?;
                    if book.version != 3
                        || book.project_id.as_ref() != project
                        || book
                            .records
                            .iter()
                            .any(|r| r.input.project_id.as_ref() != project)
                        || book
                            .outbox
                            .iter()
                            .any(|r| r.input.project_id.as_ref() != project)
                        || book
                            .staged
                            .iter()
                            .any(|r| r.input.project_id.as_ref() != project)
                        || book.workspace != workspace
                        || book.records.len() > RECORD_LIMIT
                        || book.keys.len() > KEY_LIMIT
                        || book.outbox.len() > 2 * OUTBOX_LIMIT_PER_KIND
                        || book.staged.len() > STAGED_LIMIT
                        || book.records.back().map_or(0, |row| row.cursor) != book.cursor
                        || !book
                            .records
                            .iter()
                            .zip(book.records.iter().skip(1))
                            .all(|(a, b)| a.cursor.checked_add(1) == Some(b.cursor))
                    {
                        return Err(storage_error());
                    }
                    for record in &book.records {
                        book.bytes += record_size(record)?;
                    }
                    if book.bytes > RECORD_BYTES {
                        return Err(storage_error());
                    }
                    book
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Book {
                    version: 3,
                    project_id: project.cloned(),
                    workspace: workspace.into(),
                    cursor: 0,
                    records: VecDeque::new(),
                    keys: VecDeque::new(),
                    outbox: Vec::new(),
                    staged: VecDeque::new(),
                    bytes: 0,
                },
                _ => return Err(storage_error()),
            };
            self.book = Some(book);
        }
        Ok(self.book.as_ref().unwrap())
    }

    fn append(&mut self, server: &str, batch: EventBatch) -> Result<()> {
        self.append_with_deliveries(
            server,
            &batch.workspace_id,
            batch.events.into_iter().map(|input| (input, None)),
        )
    }

    fn append_with_deliveries(
        &mut self,
        server: &str,
        workspace: &str,
        events: impl IntoIterator<Item = (EventInput, Option<PendingDelivery>)>,
    ) -> Result<()> {
        let mut events = events.into_iter().peekable();
        let Some((first, _)) = events.peek() else {
            return Ok(());
        };
        let current = self.book(workspace, first.project_id.as_ref())?;
        let mut next = current.clone();
        for (mut input, delivery) in events {
            if input.project_id != next.project_id {
                return Err(Error(409, "An event batch cannot span projects."));
            }
            validate_input(&input)?;
            let key = Key::for_input(server, &input);
            if next.keys.contains(&key) {
                continue;
            }
            normalize_input(&mut input);
            next.cursor = next.cursor.checked_add(1).ok_or_else(storage_error)?;
            let record = EventRecord {
                cursor: next.cursor,
                server_id: server.into(),
                received_at_ms: Some(crate::control::now_ms()),
                input,
            };
            next.bytes += record_size(&record)?;
            next.records.push_back(record);
            next.keys.push_back(key);
            if next.keys.len() > KEY_LIMIT {
                next.keys.pop_front();
            }
            while next.records.len() > RECORD_LIMIT || next.bytes > RECORD_BYTES {
                if let Some(record) = next.records.pop_front() {
                    next.bytes -= record_size(&record)?;
                }
            }
            if let Some(delivery) = delivery.filter(|entry| !entry.recipients.is_empty()) {
                let team = delivery.observation_id.is_none();
                if next
                    .outbox
                    .iter()
                    .filter(|entry| entry.observation_id.is_none() == team)
                    .count()
                    >= OUTBOX_LIMIT_PER_KIND
                {
                    return Err(Error(503, "Anchor journal delivery queue is full."));
                }
                next.outbox.push(delivery);
            }
        }
        if next.cursor == current.cursor {
            return Ok(());
        }
        self.save(next)
    }

    fn save(&mut self, next: Book) -> Result<()> {
        let bytes = serde_json::to_vec(&next).map_err(|_| storage_error())?;
        if bytes.len() > FILE_BYTES {
            return Err(storage_error());
        }
        let mut directory = fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory
            .create(&self.directory)
            .map_err(|_| storage_error())?;
        persist_bytes(
            &self.path(&next.workspace, next.project_id.as_ref())?,
            &bytes,
        )
        .map_err(|_| storage_error())?;
        self.book = Some(next);
        Ok(())
    }

    fn stage(&mut self, workspace: &str, network: &str, input: EventInput) -> Result<()> {
        validate_input(&input)?;
        let current = self.book(workspace, input.project_id.as_ref())?;
        let key = Key::for_input("", &input);
        if current.staged.iter().any(|entry| {
            entry.network == network
                && entry.input.project_id == input.project_id
                && Key::for_input("", &entry.input) == key
        }) {
            return Ok(());
        }
        let mut next = current.clone();
        next.staged.retain(|entry| entry.network == network);
        next.staged.push_back(QueuedObservation {
            network: network.into(),
            ticket: acheflow_media_api::workspace::new_token(),
            input,
        });
        if next.staged.len() > STAGED_LIMIT
            || serde_json::to_vec(&next.staged)
                .map_err(|_| storage_error())?
                .len()
                > STAGED_BYTES
        {
            return Err(Error(503, "Project observation queue is full."));
        }
        self.save(next)
    }

    fn finish_staged(
        &mut self,
        workspace: &str,
        project: &ProjectId,
        tickets: &[String],
    ) -> Result<()> {
        let current = self.book(workspace, Some(project))?;
        let mut next = current.clone();
        next.staged.retain(|entry| !tickets.contains(&entry.ticket));
        if next.staged.len() != current.staged.len() {
            self.save(next)?;
        }
        Ok(())
    }

    fn acknowledge_delivery(
        &mut self,
        workspace: &str,
        network: &str,
        recipient: &str,
        receipt: DeliveryReceipt<'_>,
    ) -> Result<()> {
        let project = match receipt {
            DeliveryReceipt::TeamChat { .. } => None,
            DeliveryReceipt::Observation(project, _) => Some(project),
        };
        let current = self.book(workspace, project)?;
        let Some(index) = current.outbox.iter().position(|entry| {
            entry.network == network
                && receipt.matches(entry)
                && entry.recipients.contains(recipient)
        }) else {
            return Ok(());
        };
        let mut next = current.clone();
        let entry = &mut next.outbox[index];
        entry.recipients.remove(recipient);
        if entry.recipients.is_empty() {
            next.outbox.remove(index);
        }
        self.save(next)
    }

    fn pending_deliveries(
        &mut self,
        workspace: &str,
        roster: &ServerRoster,
        project: Option<&ProjectId>,
    ) -> Result<Vec<PendingDelivery>> {
        let current = self.book(workspace, project)?;
        let network = roster.network_id();
        let contains = |id: &str| {
            id == roster.coordinator_id || roster.members.iter().any(|member| member.id == id)
        };
        if current.outbox.iter().any(|entry| {
            entry.network == network && entry.recipients.iter().any(|id| !contains(id))
        }) {
            let mut next = current.clone();
            next.outbox.retain_mut(|entry| {
                if entry.network != network {
                    return true;
                }
                entry.recipients.retain(|id| contains(id));
                !entry.recipients.is_empty()
            });
            self.save(next)?;
        }
        Ok(self
            .book(workspace, project)?
            .outbox
            .iter()
            .filter(|entry| entry.network == network)
            .cloned()
            .collect())
    }

    fn page(&mut self, query: EventQuery) -> Result<EventPage> {
        self.select_page(query, false)
    }

    fn select_page(&mut self, query: EventQuery, include_team_chat: bool) -> Result<EventPage> {
        if query.after.is_some() && query.before.is_some() {
            return Err(Error(400, "Choose one project event cursor."));
        }
        if (query.kind == Some(EventKind::TeamChat)) != query.project_id.is_none() {
            return Err(Error(
                400,
                "Project events require an explicit project identity.",
            ));
        }
        let book = self.book(&query.workspace_id, query.project_id.as_ref())?;
        let gap = query.after.is_some_and(|cursor| {
            cursor > book.cursor
                || book
                    .records
                    .front()
                    .is_some_and(|record| cursor < record.cursor.saturating_sub(1))
        });
        let selected = |record: &&EventRecord| {
            let kind = record.input.event.kind();
            if kind != EventKind::TeamChat && record.input.project_id != query.project_id {
                return false;
            }
            query.kind.map_or(
                include_team_chat || kind != EventKind::TeamChat,
                |selected| kind == selected,
            )
        };
        let (records, cursor) = match query.after {
            Some(after) => {
                let after = if gap { 0 } else { after };
                let records: Vec<_> = book
                    .records
                    .iter()
                    .filter(selected)
                    .filter(|record| record.cursor > after)
                    .take(PAGE_LIMIT)
                    .cloned()
                    .collect();
                let cursor = if records.len() == PAGE_LIMIT {
                    records.last().unwrap().cursor
                } else {
                    book.cursor
                };
                (records, cursor)
            }
            None => {
                let mut records: Vec<_> = book
                    .records
                    .iter()
                    .rev()
                    .filter(selected)
                    .filter(|record| query.before.is_none_or(|before| record.cursor < before))
                    .take(PAGE_LIMIT)
                    .cloned()
                    .collect();
                records.reverse();
                (records, book.cursor)
            }
        };
        let has_older = records.first().is_some_and(|first| {
            book.records
                .iter()
                .take_while(|record| record.cursor < first.cursor)
                .any(|record| selected(&record))
        });
        Ok(EventPage {
            records,
            cursor,
            gap,
            has_older,
            coordinator_team_history: false,
            coordinator_event_history: false,
        })
    }
}

fn record_size(record: &EventRecord) -> Result<usize> {
    serde_json::to_vec(record)
        .map(|bytes| bytes.len())
        .map_err(|_| storage_error())
}

pub(in crate::access) fn normalize_input(input: &mut EventInput) {
    match &mut input.event {
        ProjectEvent::Donation { donation } => {
            donation.extension_id.clone_from(&input.source);
            input.occurred_at_ms = donation.occurred_at_ms;
        }
        ProjectEvent::DonationCorrection { donation, .. } => {
            donation.extension_id.clone_from(&input.source);
        }
        _ => {}
    }
}

pub(in crate::access) fn validate_input(input: &EventInput) -> Result<()> {
    let invalid = || Error(400, "Invalid project event.");
    if (input.event.kind() == EventKind::TeamChat) != input.project_id.is_none()
        || !valid_id(&input.source, 64)
    {
        return Err(invalid());
    }
    match &input.event {
        ProjectEvent::Donation { donation } => {
            acheflow_control::integrations::validate_donation(donation).map_err(|_| invalid())?;
        }
        ProjectEvent::DonationCorrection {
            donation,
            source_revision,
        } => {
            if *source_revision == 0 {
                return Err(invalid());
            }
            acheflow_control::integrations::validate_donation(donation).map_err(|_| invalid())?;
        }
        ProjectEvent::InteractionRequested {
            event_id,
            interaction_id,
        }
        | ProjectEvent::Interaction {
            event_id,
            interaction_id,
            ..
        } => {
            if !valid_id(event_id, 256) || !valid_id(interaction_id, 256) {
                return Err(invalid());
            }
        }
        ProjectEvent::ClientExecution {
            event_id, action, ..
        } => {
            if !valid_id(event_id, 256)
                || !matches!(
                    action,
                    Capability::ChatSend
                        | Capability::ChatDelete
                        | Capability::UserTimeout
                        | Capability::InteractionTrigger
                )
            {
                return Err(invalid());
            }
        }
        ProjectEvent::LiveFormat { run_id, .. } => {
            if input.source != "live" || !valid_id(run_id, 64) {
                return Err(invalid());
            }
        }
        ProjectEvent::RelayRoute { run_id, port, .. } => {
            if input.source != "relay" || !valid_id(run_id, 64) || *port == 0 {
                return Err(invalid());
            }
        }
        ProjectEvent::Poll { update } => {
            if !valid_id(&update.event_id, 256)
                || update.poll_id == 0
                || !valid_id(&update.channel_id, 128)
                || update.external_id.as_ref().is_some_and(|id| id.len() > 256)
                || !matches!(
                    update.state.as_str(),
                    "active" | "closing" | "completed" | "failed"
                )
                || update.votes.len() != update.options.len()
            {
                return Err(invalid());
            }
            acheflow_control::interaction::validate_poll_text(&update.question, &update.options)
                .map_err(|_| invalid())?;
        }
        ProjectEvent::TeamChat { message } => {
            if input.source != "team"
                || !valid_id(&message.id, 128)
                || !valid_id(&message.user_id, 64)
                || !super::users::valid_name(&message.author)
                || message.text.trim().is_empty()
                || message.text.len() > TEAM_CHAT_TEXT_LIMIT
                || message
                    .text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err(Error(400, "Invalid team chat message."));
            }
        }
    }
    Ok(())
}

impl Registry {
    pub(in crate::access) fn stage_project_event(
        &self,
        workspace: &str,
        input: EventInput,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let roster = inner
            .disk
            .server_membership
            .anchor_roster(&inner.disk.server_id)
            .ok_or_else(unavailable)?;
        inner
            .project_events
            .stage(workspace, roster.network_id(), input)
    }

    pub(in crate::access) fn staged_project_events(
        &self,
        workspace: &str,
        project_id: &ProjectId,
        network: &str,
    ) -> Result<Vec<QueuedObservation>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let book = inner.project_events.book(workspace, Some(project_id))?;
        Ok(book
            .staged
            .iter()
            .filter(|entry| {
                entry.network == network && entry.input.project_id.as_ref() == Some(project_id)
            })
            .take(BATCH_LIMIT)
            .cloned()
            .collect())
    }

    pub(in crate::access) fn finish_staged_project_events(
        &self,
        workspace: &str,
        project: &ProjectId,
        tickets: &[String],
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner
            .project_events
            .finish_staged(workspace, project, tickets)
    }

    pub(in crate::access) fn queue_anchored_events(
        &self,
        workspace: &str,
        deliveries: Vec<PendingDelivery>,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let local = inner.disk.server_id.clone();
        let roster = inner
            .disk
            .server_membership
            .anchor_roster(&local)
            .ok_or_else(unavailable)?;
        if roster.anchors.is_empty()
            || deliveries
                .iter()
                .any(|delivery| delivery.network != roster.network_id())
        {
            return Err(Error(
                409,
                "Anchor network changed while recording project events.",
            ));
        }
        inner.project_events.append_with_deliveries(
            &local,
            workspace,
            deliveries
                .into_iter()
                .map(|delivery| (delivery.input.clone(), Some(delivery))),
        )
    }

    pub(in crate::access) fn record_anchored_event(
        &self,
        workspace: &str,
        network: &str,
        sender: &str,
        input: EventInput,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let roster = inner
            .disk
            .server_membership
            .anchor_roster(&inner.disk.server_id)
            .ok_or_else(unavailable)?;
        if roster.anchors.is_empty()
            || roster.network_id() != network
            || (sender != roster.coordinator_id
                && !roster.members.iter().any(|peer| peer.id == sender))
        {
            return Err(denied());
        }
        inner.project_events.append(
            sender,
            EventBatch {
                workspace_id: workspace.into(),
                events: vec![input],
            },
        )
    }

    pub(in crate::access) fn local_project_events(&self, query: EventQuery) -> Result<EventPage> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner.project_events.page(query)
    }

    pub(in crate::access) fn pending_deliveries(
        &self,
        workspace: &str,
        network: &str,
        project: Option<&ProjectId>,
    ) -> Result<Vec<PendingDelivery>> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let roster = inner
            .disk
            .server_membership
            .anchor_roster(&inner.disk.server_id)
            .filter(|roster| roster.network_id() == network)
            .ok_or_else(unavailable)?;
        let mut pending = inner
            .project_events
            .pending_deliveries(workspace, &roster, None)?;
        if let Some(id) = project {
            pending.extend(inner.project_events.pending_deliveries(
                workspace,
                &roster,
                Some(id),
            )?);
        }
        Ok(pending)
    }

    pub(in crate::access) fn acknowledge_delivery(
        &self,
        workspace: &str,
        network: &str,
        recipient: &str,
        receipt: DeliveryReceipt<'_>,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        inner
            .project_events
            .acknowledge_delivery(workspace, network, recipient, receipt)
    }

    pub(in crate::access) fn append_project_events(
        &self,
        token: Option<&str>,
        workspace: Option<&Workspace>,
        batch: EventBatch,
    ) -> Result<()> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        let server = match token {
            Some(token) => {
                inner.disk.server_membership.allow_coordination()?;
                inner.workspace_peer(token, &batch.workspace_id)?.id.clone()
            }
            None if batch
                .events
                .iter()
                .any(|input| input.event.kind() == EventKind::TeamChat) =>
            {
                inner.disk.server_membership.allow_coordination()?;
                inner.disk.server_id.clone()
            }
            None => inner.disk.server_id.clone(),
        };
        if !workspace.is_some_and(|active| {
            active.id == batch.workspace_id
                && batch.events.iter().all(|input| {
                    input.event.kind() == EventKind::TeamChat
                        || input.project_id.as_ref() == Some(&active.project_id)
                })
        }) {
            return Err(Error(409, "Project is not active on the coordinator."));
        }
        if batch.events.is_empty() || batch.events.len() > BATCH_LIMIT {
            return Err(Error(400, "Invalid project event batch."));
        }
        inner.project_events.append(&server, batch)
    }

    pub(in crate::access) fn project_events(
        &self,
        token: Option<&str>,
        workspace: Option<&Workspace>,
        query: EventQuery,
    ) -> Result<EventPage> {
        self.select_project_events(token, workspace, query, false)
    }

    pub(in crate::access) fn peer_project_events(
        &self,
        token: &str,
        workspace: Option<&Workspace>,
        query: EventQuery,
        include_team_chat: bool,
    ) -> Result<EventPage> {
        self.select_project_events(Some(token), workspace, query, include_team_chat)
    }

    fn select_project_events(
        &self,
        token: Option<&str>,
        workspace: Option<&Workspace>,
        query: EventQuery,
        include_team_chat: bool,
    ) -> Result<EventPage> {
        let mut inner = self.inner.lock().map_err(|_| unavailable())?;
        if let Some(token) = token {
            inner.disk.server_membership.allow_coordination()?;
            inner.workspace_peer(token, &query.workspace_id)?;
        }
        if !workspace.is_some_and(|active| query.matches(active)) {
            return Err(Error(409, "Project is not active on the coordinator."));
        }
        if include_team_chat {
            inner.project_events.select_page(query, true)
        } else {
            inner.project_events.page(query)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_media_api::project_events::{EventKind, InteractionOutcome};

    fn query(workspace_id: &str) -> EventQuery {
        EventQuery {
            project_id: Some("a".repeat(64).try_into().unwrap()),
            workspace_id: workspace_id.into(),
            kind: Some(EventKind::Interaction),
            after: None,
            before: None,
        }
    }

    #[test]
    fn pages_and_deduplication_stay_scoped_to_the_project() {
        let directory = crate::access::tests::Directory::new();
        let path = directory.path().with_extension("events");
        let mut store = Store::new(path.clone());
        let event = |id: u64| EventInput {
            project_id: query("alpha").project_id,
            source: "fixture".into(),
            occurred_at_ms: id,
            event: ProjectEvent::Interaction {
                event_id: format!("event-{id}"),
                interaction_id: "fixture:trigger".into(),
                outcome: InteractionOutcome::Completed,
            },
        };
        for start in [0, 10, 20] {
            store
                .append(
                    "source",
                    EventBatch {
                        workspace_id: "alpha".into(),
                        events: (start..start + 10).map(event).collect(),
                    },
                )
                .unwrap();
        }
        let latest = store.page(query("alpha")).unwrap();
        assert!(latest.has_older);
        assert_eq!(latest.records.first().unwrap().cursor, 7);
        let earlier = store
            .page(EventQuery {
                before: Some(7),
                ..query("alpha")
            })
            .unwrap();
        assert_eq!(earlier.records.len(), 6);
        assert!(!earlier.has_older);
        let following = store
            .page(EventQuery {
                after: Some(12),
                ..query("alpha")
            })
            .unwrap();
        assert_eq!(following.records.first().unwrap().cursor, 13);
        assert_eq!(following.cursor, 30);

        assert!(store.page(query("beta")).unwrap().records.is_empty());
        store
            .append(
                "source",
                EventBatch {
                    workspace_id: "beta".into(),
                    events: vec![event(0)],
                },
            )
            .unwrap();
        drop(store);

        let mut store = Store::new(path);
        store
            .append(
                "replacement-source",
                EventBatch {
                    workspace_id: "alpha".into(),
                    events: vec![event(0)],
                },
            )
            .unwrap();
        assert_eq!(store.page(query("alpha")).unwrap().cursor, 30);
        assert_eq!(store.page(query("beta")).unwrap().cursor, 1);

        // Equal source/event IDs must survive in another project of the same workspace.
        let second = ProjectId::new();
        let mut other = event(0);
        other.project_id = Some(second.clone());
        store.stage("alpha", "network", event(0)).unwrap();
        store.stage("alpha", "network", other.clone()).unwrap();
        assert_eq!(
            store
                .book("alpha", query("alpha").project_id.as_ref())
                .unwrap()
                .staged
                .len(),
            1
        );
        assert_eq!(store.book("alpha", Some(&second)).unwrap().staged.len(), 1);
        store
            .append(
                "source",
                EventBatch {
                    workspace_id: "alpha".into(),
                    events: vec![other.clone(), other.clone()],
                },
            )
            .unwrap();
        let latest = store.page(query("alpha")).unwrap();
        assert!(
            latest
                .records
                .iter()
                .all(|row| row.input.project_id == query("alpha").project_id)
        );
        let other_page = store
            .page(EventQuery {
                project_id: Some(second),
                ..query("alpha")
            })
            .unwrap();
        assert_eq!(other_page.cursor, 1);
        assert_eq!(latest.cursor, 30);
        assert_eq!(other_page.records.len(), 1);
        assert_eq!(other_page.records[0].input, other);
        assert!(
            store
                .page(EventQuery {
                    project_id: None,
                    ..query("alpha")
                })
                .is_err()
        );
    }
}
