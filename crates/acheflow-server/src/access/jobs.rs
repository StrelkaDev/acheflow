use super::*;
use acheflow_media_api::{routes::Poll, server_workspace::ProjectTarget};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub(super) const PATH: &str = "/api/server-membership/jobs";
pub(super) const RULES: &str = "/api/server-membership/jobs/rules";

pub(super) const HOSTS: &str = "/api/server-membership/jobs/hosts";

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Job {
    pub id: String,
    pub generation: String,
    pub health: String,
}

impl Job {
    pub(crate) fn new(id: String, generation: String, health: String) -> Self {
        Self {
            id,
            generation,
            health,
        }
    }
}

#[derive(Default)]
pub(super) struct Rules(tokio::sync::Mutex<Vec<Worker>>);
struct Worker {
    target: ProjectTarget,
    job: Job,
    cancel: CancellationToken,
    health: tokio::sync::watch::Receiver<&'static str>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
fn check(access: &Access, grant: &DeviceGrant, target: &ProjectTarget) -> Result<(), Error> {
    if grant
        .current()
        .is_some_and(|p| p.workspace_management() && discovery::allowed(&p))
        && access.host.active_project_id(&target.workspace_id).as_ref() == Some(&target.project_id)
    {
        Ok(())
    } else {
        Err(denied())
    }
}

pub(super) async fn list(
    State(a): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(target): Json<ProjectTarget>,
) -> Result<Json<serde_json::Value>, Error> {
    check(&a, &grant, &target)?;
    let jobs = snapshot(&a, &target).await;
    check(&a, &grant, &target)?;
    Ok(Json(
        serde_json::json!({"target":target,"owner":a.server_id(),"jobs":jobs}),
    ))
}

pub(super) async fn snapshot(a: &Access, target: &ProjectTarget) -> Vec<Job> {
    let runtime = &a.host.runtime;
    let _guard = runtime.control.lock().await;
    let mut jobs = Vec::new();
    a.host.providers.jobs(target, &mut jobs);
    for format in runtime
        .formats
        .lock()
        .await
        .iter()
        .filter(|f| f.workspace_id == target.workspace_id && f.project_id == target.project_id)
    {
        format.jobs(&mut jobs);
    }
    runtime.relay.jobs(target, &mut jobs).await;
    for worker in a
        .rules
        .0
        .lock()
        .await
        .iter()
        .filter(|w| &w.target == target)
    {
        let mut job = worker.job.clone();
        job.health = if worker.task.is_finished() {
            "stopped"
        } else {
            *worker.health.borrow()
        }
        .into();
        jobs.push(job);
    }
    jobs
}

#[derive(Serialize)]
pub(super) struct HostJobs {
    owner: String,
    jobs: Option<Vec<Job>>,
}

pub(super) async fn hosts(
    State(a): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(target): Json<ProjectTarget>,
) -> Result<Json<Vec<HostJobs>>, Error> {
    use anchor_transport::chat::{self, Request, Response};
    use futures_util::{StreamExt, stream};
    check(&a, &grant, &target)?;
    let workspace = &target.workspace_id;
    let mut hosts = vec![HostJobs {
        owner: a.server_id(),
        jobs: Some(snapshot(&a, &target).await),
    }];
    if a.registry.workspace_group(workspace).is_some() {
        let peers = chat::discovery_peers(&a, workspace);
        let remote = stream::iter(peers)
            .map(|owner| {
                let a = &a;
                let actor = grant.current().map(|p| Box::new(p.0.clone()));
                let project_id = target.project_id.clone();
                async move {
                    let jobs = if let Some(actor) = actor
                        && let Ok(Response::Jobs { jobs }) =
                            chat::call(a, workspace, &owner, Request::Jobs { actor, project_id })
                                .await
                    {
                        Some(jobs)
                    } else {
                        None
                    };
                    HostJobs { owner, jobs }
                }
            })
            .buffered(8)
            .collect::<Vec<_>>()
            .await;
        hosts.extend(remote);
    }
    check(&a, &grant, &target)?;
    Ok(Json(hosts))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Control {
    Start {
        poll: Box<Poll>,
    },
    Stop {
        target: ProjectTarget,
        id: String,
        generation: String,
    },
}

pub(super) async fn control(
    State(a): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(command): Json<Control>,
) -> Result<Json<Job>, Error> {
    let mut workers = a.rules.0.lock().await;
    let mut poll = match command {
        Control::Stop {
            target,
            id,
            generation,
        } => {
            check(&a, &grant, &target)?;
            let index = workers
                .iter()
                .position(|w| {
                    w.target == target && w.job.id == id && w.job.generation == generation
                })
                .ok_or(Error(409, "Rule generation changed."))?;
            let worker = &mut workers[index];
            worker.cancel.cancel();
            let _ = (&mut worker.task).await;
            let mut job = workers.remove(index).job.clone();
            job.health = "stopped".into();
            return Ok(Json(job));
        }
        Control::Start { poll } => *poll,
    };
    let stream = &poll.subscription.stream;
    let target = ProjectTarget {
        workspace_id: stream.workspace_id.clone(),
        project_id: stream.project_id.clone().ok_or_else(denied)?,
    };
    check(&a, &grant, &target)?;
    let id = match (&poll.rule, &poll.reward) {
        (Some(r), None) => format!("rule/{}", r.id),
        (None, Some(r)) => format!("reward/{}", r.id),
        _ => return Err(Error(422, "Choose one rule or reward binding.")),
    };
    workers.retain(|w| !w.task.is_finished());
    if workers.len() >= 32 || workers.iter().any(|w| w.target == target && w.job.id == id) {
        return Err(Error(409, "Rule already running or worker limit reached."));
    }
    routing::authorize_poll(&a, &grant, &poll)?;
    let dispatch = workspace_quorum::chat_dispatch(&a, &target.workspace_id).await?;
    if dispatch.project_id != target.project_id {
        return Err(denied());
    }
    let owner = dispatch.scope;
    let generation = registry::random(16)?;
    let stream = openssl::sha::sha256(&serde_json::to_vec(stream).map_err(|_| denied())?);
    let prior = dispatch.checkpoints.get(&id).cloned();
    let mut after = poll.subscription.cursor.as_ref().map_or(0, |c| c.after);
    if let Some(saved) = prior.as_ref().filter(|c| c.stream == stream) {
        after = after.max(saved.after);
        poll.subscription.cursor = Some(acheflow_media_api::routes::Cursor {
            stream: poll.subscription.stream.clone(),
            after,
        });
    }
    let mut checkpoint = workspace_quorum::RuleCheckpoint {
        owner: a.server_id(),
        term: owner.1,
        generation: generation.clone(),
        stream,
        after,
    };
    workspace_quorum::checkpoint(&a, &target, &owner.0, &id, prior, checkpoint.clone()).await?;
    let job = Job::new(id.clone(), generation, "starting".into());
    let cancel = a.host.runtime.shutdown.child_token();
    let stop = cancel.clone();
    let (tx, health) = tokio::sync::watch::channel("starting");
    let scope = target.clone();
    let weak = Arc::downgrade(&a);
    let session = grant.session;
    let task = tokio::spawn(async move {
        loop {
            let Some(access) = weak.upgrade() else { break };
            let grant = DeviceGrant {
                access: access.clone(),
                session: session.clone(),
            };
            if check(&access, &grant, &scope).is_err() {
                break;
            }
            let result = tokio::select! {
                biased;
                _=stop.cancelled()=>break,
                result=routing::evaluate(&access,&grant,&poll,Some(&owner))=>result,
            };
            let delay = match result {
                Ok((page, _)) => {
                    if page.cursor.after != checkpoint.after {
                        let next = workspace_quorum::RuleCheckpoint {
                            after: page.cursor.after,
                            ..checkpoint.clone()
                        };
                        if workspace_quorum::checkpoint(
                            &access,
                            &scope,
                            &owner.0,
                            &id,
                            Some(checkpoint.clone()),
                            next.clone(),
                        )
                        .await
                        .is_err()
                        {
                            tx.send_replace("unavailable");
                            break;
                        }
                        checkpoint = next;
                    }
                    poll.subscription.cursor = Some(page.cursor);
                    tx.send_replace(if page.gap { "gap" } else { "running" });
                    if page.more { 50 } else { 500 }
                }
                Err(Error(401 | 403 | 422, _)) => break,
                Err(_) => {
                    tx.send_replace("unavailable");
                    1000
                }
            };
            drop(grant);
            drop(access);
            tokio::select! {_=stop.cancelled()=>break,_=tokio::time::sleep(std::time::Duration::from_millis(delay))=>{}}
        }
    });
    workers.push(Worker {
        target,
        job: job.clone(),
        cancel,
        health,
        task,
    });
    Ok(Json(job))
}

// Called under runtime.control, before taking the format or relay locks.
pub(super) async fn reserve(
    runtime: &crate::live::Runtime,
    target: &ProjectTarget,
    extra: Vec<String>,
) -> Result<(), Error> {
    let Some(a) = runtime.access() else {
        return Ok(());
    };
    if a.registry.workspace_group(&target.workspace_id).is_none() {
        return Ok(());
    }
    let mut jobs = Vec::new();
    for f in runtime
        .formats
        .lock()
        .await
        .iter()
        .filter(|f| f.workspace_id == target.workspace_id && f.project_id == target.project_id)
    {
        f.jobs(&mut jobs);
    }
    runtime.relay.jobs(target, &mut jobs).await;
    workspace_quorum::media::replace(
        &a,
        target,
        jobs.into_iter().map(|j| j.id).chain(extra).collect(),
    )
    .await
    .map_err(|e| {
        if e.0 == 409 {
            Error(409, "Media job already owned or ownership changed.")
        } else {
            Error(503, "Workspace media authority unavailable.")
        }
    })?;
    Ok(())
}

pub(crate) async fn current(
    runtime: &crate::live::Runtime,
    extra: Vec<String>,
) -> Result<(), (StatusCode, Json<acheflow_media_api::live::ApiError>)> {
    let target = runtime
        .workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|w| w.target());
    if let Some(t) = target {
        reserve(runtime, &t, extra).await.map_err(|e| {
            (
                StatusCode::from_u16(e.0).unwrap(),
                Json(acheflow_media_api::live::ApiError { error: e.1.into() }),
            )
        })?;
    }
    Ok(())
}

pub(super) const RECONCILE: &str = "/api/server-membership/jobs/reconcile";
pub(super) async fn reconcile(
    State(a): State<Arc<Access>>,
    Extension(grant): Extension<DeviceGrant>,
    Json(target): Json<ProjectTarget>,
) -> Result<StatusCode, Error> {
    let runtime = &a.host.runtime;
    let _guard = runtime.control.lock().await;
    if !grant
        .current()
        .is_some_and(|p| p.workspace_management() && p.allows(P::MediaManage))
        || !a.host.owns(&target.workspace_id)
    {
        return Err(denied());
    }
    reserve(runtime, &target, vec![]).await?;
    Ok(StatusCode::NO_CONTENT)
}
