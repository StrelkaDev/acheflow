//! An owner replaces only its own set, under the runtime control lock.
//! Even an empty set retains its revision to fence delayed release requests.
use super::*;
use crate::access::anchor_transport::chat::{self, Request, Response};
use acheflow_media_api::server_workspace::ProjectTarget;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(in crate::access) struct Record {
    pub revision: u64,
    pub jobs: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::access) struct Update {
    pub project_id: ProjectId,
    pub(super) owner: String,
    pub(super) expected: u64,
    pub(super) jobs: BTreeSet<String>,
}

impl Update {
    pub(super) fn validate(&self, project: &ProjectExecution) -> Result<()> {
        if self.owner.is_empty()
            || self.owner.len() > 128
            || self.jobs.len() > MAX_ASSIGNMENTS
            || self.jobs.iter().any(|id| {
                id.len() > 128
                    || !matches!(id.split('/').next(), Some("render" | "publish" | "relay"))
            })
            || project.media.get(&self.owner).map_or(0, |r| r.revision) != self.expected
            || (self.expected == 0 && project.media.len() >= MAX_ASSIGNMENTS)
            || project
                .media
                .iter()
                .any(|(peer, r)| peer != &self.owner && !r.jobs.is_disjoint(&self.jobs))
        {
            return Err(conflict());
        }
        Ok(())
    }
}

pub(in crate::access) async fn serve(
    access: &Access,
    workspace: &str,
    owner: &str,
    project: ProjectId,
    change: Option<Record>,
) -> Result<Record> {
    let group = group_for(access, workspace)?;
    let raft = access.workspace_authority.raft(&group)?;
    if raft.metrics().borrow_watched().state != ServerState::Leader {
        return Err(unavailable());
    }
    let state = if let Some(record) = change {
        submit(
            access,
            workspace,
            Command::Media(Update {
                project_id: project.clone(),
                owner: owner.into(),
                expected: record.revision,
                jobs: record.jobs,
            }),
        )
        .await?
    } else {
        applied(&raft).await?
    };
    Ok(state
        .projects
        .get(&project)
        .and_then(|p| p.media.get(owner))
        .cloned()
        .unwrap_or_default())
}

async fn exchange(a: &Access, t: &ProjectTarget, change: Option<Record>) -> Result<Record> {
    let w = &t.workspace_id;
    if writable(a) == Some(true) {
        return serve(a, w, &a.server_id(), t.project_id.clone(), change).await;
    }
    let group = group_for(a, w)?;
    let mut peers = match current_voters(a) {
        Some((workspace, voters)) if workspace == *w => voters.server_ids,
        _ => a.registry.quorum_routing(&group)?.1.server_ids,
    };
    let hint = chat_leader_hint(a, w);
    peers.sort_by_key(|p| Some(p) != hint.as_ref());
    for peer in peers {
        if peer == a.server_id() {
            continue;
        }
        match chat::call(
            a,
            w,
            &peer,
            Request::Media {
                project_id: t.project_id.clone(),
                change: change.clone(),
            },
        )
        .await
        {
            Ok(Response::Media { record }) => return Ok(record),
            Ok(Response::Rejected { status: 409 }) => return Err(conflict()),
            _ => {}
        }
    }
    Err(unavailable())
}

pub(in crate::access) async fn replace(
    a: &Access,
    t: &ProjectTarget,
    jobs: BTreeSet<String>,
) -> Result<Record> {
    let group = group_for(a, &t.workspace_id)?;
    let mut record = exchange(a, t, None).await?;
    record.jobs = jobs;
    // Always write, including recovery of the identical set. A stale read
    // must never authorize a start, even across a leadership change.
    let committed = exchange(a, t, Some(record.clone())).await?;
    if committed.revision <= record.revision
        || committed.jobs != record.jobs
        || group_for(a, &t.workspace_id)? != group
    {
        return Err(conflict());
    }
    Ok(committed)
}
