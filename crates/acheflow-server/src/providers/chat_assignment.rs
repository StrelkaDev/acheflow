use crate::access::Access;
use acheflow_media_api::server_membership::{
    ChatCollectorLease, ChatCollectorRequest, SharedChatEvent,
};
use std::{future::pending, sync::Weak, time::Duration};
use tokio::time::{self, Instant};

pub(super) const RETRY: Duration = Duration::from_secs(2);
const MAX_USE_MS: u64 = 10_000;

#[derive(Clone)]
pub(super) struct Active {
    access: Weak<Access>,
    request: ChatCollectorRequest,
    deadline: Instant,
}

impl Active {
    pub(super) fn generation(&self) -> Option<String> {
        self.request.generation.clone()
    }

    pub(super) fn share(&self, workspace_id: &str, event: SharedChatEvent) {
        if let Some(access) = self.access.upgrade() {
            access.share_chat(workspace_id, &self.request, event);
        }
    }
}

fn deadline(started: Instant, lease: &ChatCollectorLease) -> Option<Instant> {
    let candidate = started + Duration::from_millis(lease.valid_for_ms.min(MAX_USE_MS));
    (candidate > Instant::now()).then_some(candidate)
}

pub(super) async fn acquire(
    access: &Weak<Access>,
    request: &ChatCollectorRequest,
) -> Option<Active> {
    let started = Instant::now();
    let lease = access
        .upgrade()?
        .claim_chat_collector(request.clone())
        .await
        .ok()??;
    let deadline = deadline(started, &lease)?;
    let mut request = request.clone();
    request.generation = Some(lease.generation);
    Some(Active {
        access: access.clone(),
        request,
        deadline,
    })
}

pub(super) async fn maintain(assignment: Option<Active>) -> Result<(), String> {
    let Some(mut assignment) = assignment else {
        return pending().await;
    };
    let lost = || "Chat collector assignment ended.".to_owned();
    loop {
        time::timeout_at(assignment.deadline, time::sleep(RETRY))
            .await
            .map_err(|_| lost())?;
        let started = Instant::now();
        if started >= assignment.deadline {
            return Err(lost());
        }
        let access = assignment.access.upgrade().ok_or_else(lost)?;
        let result = time::timeout_at(
            assignment.deadline,
            access.claim_chat_collector(assignment.request.clone()),
        )
        .await
        .map_err(|_| lost())?;
        if Instant::now() >= assignment.deadline {
            return Err(lost());
        }
        match result {
            Ok(Some(lease))
                if assignment.request.generation.as_deref() == Some(&lease.generation) =>
            {
                assignment.deadline = deadline(started, &lease).ok_or_else(lost)?;
            }
            // A transport failure can use the remainder of the current assignment.
            Err(_) => {}
            Ok(_) => return Err(lost()),
        }
    }
}
