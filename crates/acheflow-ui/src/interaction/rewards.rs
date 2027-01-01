use super::*;
use acheflow_media_api::{
    discovery::Directory,
    routes::{Endpoint, NamedAction},
    workspace::Workspace,
};
use serde_json::{Value, json};
const PATH: &str = "/api/server-membership/subscriptions/extensions";

async fn post(w: &Workspace, path: &str, data: Value) -> Result<Value, String> {
    let url = crate::media::server_url(w, path)?;
    let response = crate::server_access::request(reqwest::Method::POST, &url)?
        .json(&data)
        .timeout(std::time::Duration::from_secs(14))
        .send()
        .await
        .map_err(|_| "Reward service unavailable")?;
    if !response.status().is_success() {
        return Err("Check workspace leader, permissions and active instances.".into());
    }
    response
        .json()
        .await
        .map_err(|_| "Invalid reward response".into())
}

#[component]
pub(super) fn Rewards() -> Element {
    let client = use_context::<ControlClient>();
    let mut refresh = use_signal(|| 0u64);
    let source = use_signal(String::new);
    let device = use_signal(String::new);
    let scene = use_signal(String::new);
    let mut reward = use_signal(String::new);
    let mut running = use_signal(|| false);
    let directory = use_resource(move || {
        let _ = refresh();
        let w = client.project.peek().clone();
        async move {
            let value = post(
                &w,
                "/api/server-membership/extension-instances",
                json!({"version":1,"workspace_id":w.id}),
            )
            .await?;
            serde_json::from_value::<Directory>(value)
                .map_err(|_| "Invalid reward response".to_string())
        }
    });
    let mut sources = vec![];
    if let Some(Ok(d)) = directory.read().as_ref() {
        for instance in &d.instances {
            if let Some(operation) = instance
                .operations
                .iter()
                .find(|op| op.id == "reward.redeemed" && op.schema_version == 1)
            {
                let endpoint = Endpoint {
                    api: Some("^1".into()),
                    release: None,
                    host_id: instance.host_id.clone(),
                    instance_id: instance.instance_id.clone(),
                    generation: instance.generation.clone(),
                    operation: operation.clone(),
                };
                sources.push((
                    format!(
                        "{} / {} / {}",
                        instance.extension_id, instance.host_id, instance.instance_id
                    ),
                    serde_json::to_string(&endpoint).unwrap(),
                ));
            }
        }
    }
    let mut devices = vec![];
    let mut scenes = vec![];
    if let Some(snapshot) = client.state.read().as_ref() {
        for offer in &snapshot.interaction_executors {
            let Some(route) = &offer.target.route else {
                continue;
            };
            let server = &route.server_id;
            let value = |interaction_id: String| {
                serde_json::to_string(&NamedAction {
                    interaction_id,
                    executor: offer.target.clone(),
                })
                .unwrap()
            };
            if let (Some(c), Some(actor)) = (&offer.connection, &offer.target.client) {
                if c.channel_id == "pulse" {
                    let id = format!("{}:pulse", c.provider);
                    devices.push((format!("{server} / {id} / {}", actor.client_id), value(id)));
                }
            } else if offer.target.client.is_none() {
                for id in &offer.interactions {
                    scenes.push((format!("{server} / {id}"), value(id.clone())))
                }
            }
        }
    }
    let valid = acheflow_extension_api::integration::valid_id(&reward(), 128)
        && [
            (&sources, source()),
            (&devices, device()),
            (&scenes, scene()),
        ]
        .iter()
        .all(|(entries, selected)| entries.iter().any(|(_, v)| v == selected));
    let select = |label: &'static str,
                  items: Vec<(String, String)>,
                  mut selected: Signal<String>| {
        rsx! {
        label{class:"field",span{{tr(label)}}select{aria_label:tr(label),value:selected(),disabled:running(),onchange:move|e|selected.set(e.value()),
        option{value:"","—"}
        for (label,value) in items{option{value,"{label}"}}
        }}
        }
    };
    rsx! {section{class:"panel",
    div{class:"panel-heading",h2{{tr("Reward actions")}}}
    div{class:"padded",
    p{class:"form-help",{tr("Listen on the workspace leader. Leaving this panel stops listening.")}}
    if let Some(Err(message))=directory.read().as_ref(){p{role:"alert",class:"field-error",{tr_text(message)}}}
    {select("Reward source",sources,source)}
    label{class:"field",span{{tr("Reward ID")}}input{value:reward(),disabled:running(),maxlength:128,oninput:move |event|reward.set(event.value())}}
    {select("Device action",devices,device)}
    {select("Scene effect",scenes,scene)}
    div{class:"row",
    button{disabled:running(),onclick:move |_|refresh+=1,{tr("Refresh")}}
    button{disabled:!running()&&!valid,onclick:move |_|running.toggle(),if running(){{tr("Stop listening")}}else{{tr("Listen for rewards")}}}
    }
    if running(){Listener{source:source(),device:device(),scene:scene(),reward:reward()}}
    }
    }}
}

#[component]
fn Listener(source: String, device: String, scene: String, reward: String) -> Element {
    let client = use_context::<ControlClient>();
    let recent = use_signal(Vec::<Value>::new);
    let mut error = use_signal(String::new);
    use_future(move || {
        let w = client.project.peek().clone();
        let body = json!({"subscription":{"stream":{"workspace_id":w.id,"project_id":w.project_id,"origin":serde_json::from_str::<Value>(&source).unwrap()}}});
        let binding = json!({"id":reward,"reward_id":reward,"device":serde_json::from_str::<Value>(&device).unwrap(),"scene":serde_json::from_str::<Value>(&scene).unwrap()});
        async move {
            if let Err(message) = watch(&w, body, binding, recent).await {
                error.set(message);
            }
        }
    });
    rsx! {
    if recent.read().is_empty() && error().is_empty(){p{role:"status",{tr("Waiting")}}}
    for commands in recent.read().iter(){
        {let key=commands[0]["delivery_id"].as_str().unwrap_or_default();rsx!{div{key:"{key}",class:"panel-note",
            for (index,label) in ["Device action","Scene effect"].into_iter().enumerate(){
                {let command=&commands[index];let delivery=command["delivery_id"].as_str().unwrap_or_default().to_owned();
                 rsx!{ActionResult{key:"{delivery}",label,delivery,initial:outcome(&command["outcome"])}}}
            }
        }}}
    }
    if !error().is_empty(){p{role:"alert",class:"field-error",{tr_text(error())}}}
    }
}

// A slow or lost receipt must never stall the source cursor or the other action.
#[component]
fn ActionResult(label: &'static str, delivery: String, initial: &'static str) -> Element {
    let client = use_context::<ControlClient>();
    let mut state = use_signal(|| initial);
    use_future(move || {
        let w = client.project.peek().clone();
        let query = json!({"workspace_id":w.id,"project_id":w.project_id,"delivery_id":delivery});
        async move {
            if initial != "Pending" {
                return;
            }
            for _ in 0..36 {
                crate::scene_preview::pause(1000).await;
                if let Ok(value) = post(&w, &format!("{PATH}/receipt"), query.clone()).await {
                    let status = outcome(&value["outcome"]);
                    if matches!(status, "Completed" | "Rejected") {
                        state.set(status);
                        return;
                    }
                }
            }
            state.set("Unknown");
        }
    });
    rsx! {div{role:"status",class:"row",span{{tr(label)}}strong{{tr(state())}}}}
}

fn outcome(value: &Value) -> &'static str {
    match value["state"].as_str() {
        Some("sent") => "Completed",
        Some("rejected") => "Rejected",
        Some("unknown") => "Unknown",
        _ => "Pending",
    }
}
async fn watch(
    w: &Workspace,
    mut body: Value,
    binding: Value,
    mut recent: Signal<Vec<Value>>,
) -> Result<(), String> {
    // Start at the live tail. Never fire a newly armed binding on retained history.
    loop {
        let result = post(w, PATH, body.clone()).await?;
        let page = &result["page"];
        if page["cursor"].is_null() {
            return Err("Invalid reward response".into());
        }
        body["subscription"]["cursor"] = page["cursor"].clone();
        if page["more"] != true {
            break;
        }
    }
    body["reward"] = binding;
    loop {
        let result = post(w, PATH, body.clone()).await?;
        let page = &result["page"];
        if page["gap"] == true {
            return Err("Reward history has a gap. Restart listening.".into());
        }
        if page["cursor"].is_null() {
            return Err("Invalid reward response".into());
        }
        body["subscription"]["cursor"] = page["cursor"].clone();
        if let Some(commands) = result["commands"].as_array().filter(|v| v.len() == 2) {
            recent.with_mut(|list| {
                list.insert(0, Value::Array(commands.clone()));
                list.truncate(4);
            });
        }
        if page["more"] != true {
            crate::scene_preview::pause(750).await;
        }
    }
}
