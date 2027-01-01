use super::*;

fn label(id: &str) -> &str {
    match id {
        LIVE => "Live",
        RELAY => "Relay",
        MEDIA => "Media engine",
        MODERATION => "Moderation",
        _ => id,
    }
}

#[component]
pub(super) fn ServiceChoices(
    selected: Services,
    definitions: ServiceDefinitions,
    busy: bool,
    prefix: String,
    onchange: EventHandler<Services>,
) -> Element {
    rsx! {
        div {class:"access-permission-group",role:"group","aria-label":tr("Server services"),
            h4 {{tr("Server services")}}
            for name in PROFILES {
                ActionButton {disabled:busy,onclick:move |_|onchange.call(preset(name)),{tr_text(name)}}
            }
            for id in definitions.keys() {
                {
                    let enabled=selected.contains(id);
                    let next=toggle(&definitions,&selected,id);
                    let name=label(id);
                    rsx!{ActionButton {
                        id:format!("{prefix}-mode-{name}").replace(' ',"-"),
                        class:if enabled {"access-permission selected"}else{"access-permission"},
                        pressed:Some(enabled),disabled:busy,
                        onclick:move |_|onchange.call(next.clone()),
                        span {class:"access-check","aria-hidden":"true",if enabled {"✓"}}
                        {tr_text(name)}
                    }}
                }
            }
        }
    }
}

#[component]
pub(super) fn RemoteServices(endpoint: String, rows: Vec<ServiceStatus>) -> Element {
    let mut draft = use_signal(|| None::<Services>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let current: Services = rows
        .iter()
        .filter(|s| s.configured())
        .map(|s| s.id.clone())
        .collect();
    let selected = draft().unwrap_or_else(|| current.clone());
    let mut state = use_context::<ServerState>();
    let definitions = rows
        .iter()
        .map(|s| (s.id.clone(), s.requires.clone()))
        .collect::<ServiceDefinitions>();
    rsx! {
        div {class:"padded",
            if crate::server_access::allows(acheflow_media_api::access::Permission::ServerConfigure){
                ServiceChoices {definitions,selected:selected.clone(),busy:busy(),prefix:"remote",onchange:move |value|draft.set(Some(value))}
                ActionButton {disabled:busy()||(current==selected&&rows.iter().all(|s|s.reason.is_none())),onclick:move |_|{
                    let url=endpoint.clone();
                    let ids=selected.clone();
                    busy.set(true);
                    error.set(String::new());
                    spawn(async move{
                        let result=async{
                            let res=crate::server_access::request(reqwest::Method::PUT,&url)?.json(&ids).send().await.map_err(|_|"Cannot reach the server.")?;
                            crate::server_access::decode::<Vec<ServiceStatus>>(res).await
                        }.await;
                        match result{
                            Ok(rows)=>{
                                if let Some(info)=state.info.write().as_mut(){info.services=Some(rows);}
                                draft.set(None);
                            }
                            Err(e)=>error.set(e)
                        }
                        busy.set(false);
                    });
                },{tr("Apply services")}}
            }
            for row in rows {
                p {class:"form-help",{tr_text(label(&row.id))}" · "{tr_text(format!("{:?}",row.state))} " "{tr_text(row.reason.unwrap_or_default())}}
            }
            if !error().is_empty(){p {role:"alert",class:"error",{tr_text(error())}}}
        }
    }
}

fn toggle(definitions: &ServiceDefinitions, selected: &Services, id: &str) -> Services {
    let mut next = selected.clone();
    if next.remove(id) {
        loop {
            let before = next.len();
            let available = next.clone();
            next.retain(|key| {
                definitions
                    .get(key)
                    .is_none_or(|deps| deps.is_subset(&available))
            });
            if next.len() == before {
                break;
            }
        }
    } else {
        let mut pending = vec![id.to_string()];
        while let Some(key) = pending.pop() {
            if next.insert(key.clone())
                && let Some(deps) = definitions.get(&key)
            {
                pending.extend(deps.iter().cloned());
            }
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_a_profile_resolves_transitive_dependencies() {
        let mut definitions = builtins();
        definitions.insert("example:archive".into(), [RELAY.into()].into());
        let initial = preset("Moderation Server");
        let archive = toggle(&definitions, &initial, "example:archive");
        assert!(archive.contains(MEDIA) && archive.contains(RELAY));
        assert_eq!(toggle(&definitions, &archive, MEDIA), initial);
    }
    #[test]
    fn obsolete_mode_policy_cannot_become_a_default_or_expanded_service_set() {
        let old = r#"{"client_modes":["relay"],"http_port":5555}"#;
        assert!(serde_json::from_str::<ServerPreferences>(old).is_err());
        for name in PROFILES {
            let prefs = ServerPreferences {
                services: preset(name),
                ..Default::default()
            };
            let saved = serde_json::to_value(&prefs).unwrap();
            assert_eq!(
                serde_json::from_value::<ServerPreferences>(saved).unwrap(),
                prefs
            );
        }
    }
}
