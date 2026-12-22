//! Normalized historical data. Reading it never dispatches an action.
use crate::{relay::RelayInput, workspace::Orientation};
use acheflow_extension_api::{
    client_execution::{Capability, ExecutionOutcome},
    integration::Donation,
};
use serde::{Deserialize, Serialize};

/// A fresh network advertisement, never a grant to access the target server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModerationWorkspace {
    pub workspace_id: String,
    pub name: String,
    pub server_id: String,
    /// Only stable anchor addresses are advertised. Other members need manual entry.
    pub endpoint: String,
}

impl ModerationWorkspace {
    /// Discovery only. Reading or modifying the project still requires a
    /// separate device grant from the server running it.
    pub fn can_discover(
        permissions: &std::collections::BTreeSet<crate::access::Permission>,
    ) -> bool {
        use crate::access::Permission as P;
        permissions.contains(&P::AccessManage)
            || permissions.contains(&P::InteractiveManage)
            || (permissions.contains(&P::ChatRead)
                && (permissions.contains(&P::ChatDelete) || permissions.contains(&P::UserTimeout)))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Donation,
    Interaction,
    ClientExecution,
    LiveFormat,
    RelayRoute,
    Poll,
    TeamChat,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionOutcome {
    Completed,
    Failed,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunTransition {
    Started,
    Stopped,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectEvent {
    Donation {
        donation: Donation,
    },
    DonationCorrection {
        donation: Donation,
        source_revision: u64,
    },
    InteractionRequested {
        event_id: String,
        interaction_id: String,
    },
    Interaction {
        event_id: String,
        interaction_id: String,
        outcome: InteractionOutcome,
    },
    ClientExecution {
        event_id: String,
        action: Capability,
        outcome: ExecutionOutcome,
    },
    LiveFormat {
        run_id: String,
        orientation: Orientation,
        transition: RunTransition,
    },
    RelayRoute {
        run_id: String,
        input: RelayInput,
        port: u16,
        transition: RunTransition,
    },
    Poll {
        update: PollHistoryUpdate,
    },
    TeamChat {
        message: TeamChatMessage,
    },
}

pub const TEAM_CHAT_TEXT_LIMIT: usize = 2000;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamChatMessage {
    pub id: String,
    pub user_id: String,
    pub author: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamChatSend {
    pub workspace_id: String,
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollHistoryUpdate {
    pub event_id: String,
    pub poll_id: u64,
    pub channel_id: String,
    pub external_id: Option<String>,
    pub question: String,
    pub options: Vec<String>,
    pub state: String,
    pub votes: Vec<u64>,
}

impl ProjectEvent {
    pub fn kind(&self) -> EventKind {
        match self {
            Self::Donation { .. } | Self::DonationCorrection { .. } => EventKind::Donation,
            Self::InteractionRequested { .. } | Self::Interaction { .. } => EventKind::Interaction,
            Self::ClientExecution { .. } => EventKind::ClientExecution,
            Self::LiveFormat { .. } => EventKind::LiveFormat,
            Self::RelayRoute { .. } => EventKind::RelayRoute,
            Self::Poll { .. } => EventKind::Poll,
            Self::TeamChat { .. } => EventKind::TeamChat,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventInput {
    /// Team chat belongs to the whole workspace. All other events require a project.
    pub project_id: Option<crate::server_workspace::ProjectId>,
    pub source: String,
    pub occurred_at_ms: u64,
    pub event: ProjectEvent,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventRecord {
    pub cursor: u64,
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at_ms: Option<u64>,
    pub input: EventInput,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventBatch {
    pub workspace_id: String,
    pub events: Vec<EventInput>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventQuery {
    pub project_id: Option<crate::server_workspace::ProjectId>,
    pub workspace_id: String,
    pub kind: Option<EventKind>,
    /// Omit for the most recent page. For incremental reads, use the page cursor.
    pub after: Option<u64>,
    pub before: Option<u64>,
}

impl EventQuery {
    pub fn accepts(&self, input: &EventInput) -> bool {
        input.project_id == self.project_id
            && self.kind.is_none_or(|kind| kind == input.event.kind())
            && (input.event.kind() == EventKind::TeamChat) == self.project_id.is_none()
    }

    pub fn matches(&self, active: &crate::workspace::Workspace) -> bool {
        self.workspace_id == active.id
            && match self.kind {
                Some(EventKind::TeamChat) => self.project_id.is_none(),
                _ => self.project_id.as_ref() == Some(&active.project_id),
            }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EventPage {
    pub records: Vec<EventRecord>,
    pub cursor: u64,
    pub gap: bool,
    pub has_older: bool,
    #[serde(default)]
    pub coordinator_team_history: bool,
    #[serde(default)]
    pub coordinator_event_history: bool,
}
