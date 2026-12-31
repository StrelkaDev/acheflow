use super::*;
use crate::server_access;
use acheflow_extension_api::contributions::{Definition, Spec, Surface};
use acheflow_media_api::{
    access::Session,
    server::{LIVE, MODERATION, RELAY, Services},
};

#[derive(Clone, PartialEq, Debug)]
pub(super) struct View {
    pub id: String,
    pub page: &'static str,
    pub label: String,
    pub guest: Option<(String, String, String)>,
}
pub(super) fn builtins(kind: Option<&str>) -> Vec<View> {
    [
        (LIVE, "Live", P::LiveMode),
        (RELAY, "Relay", P::RelayMode),
        (MODERATION, "Moderation", P::ModerationMode),
    ]
    .into_iter()
    .filter(|(id, _, permission)| {
        (kind.is_none_or(|k| k == *id || (*id == MODERATION && matches!(k, LIVE | RELAY))))
            && crate::server_settings::service_allowed(id, *permission)
            && match *id {
                LIVE => crate::live::SECTIONS
                    .iter()
                    .any(|name| crate::live::section_allowed(name)),
                RELAY => server_access::section_allowed(&[P::RelayManage, P::StudioView]),
                _ => crate::moderation::available(),
            }
    })
    .map(|(id, page, _)| View {
        id: id.into(),
        page,
        label: tr(page).into(),
        guest: None,
    })
    .collect()
}
pub(super) fn selected(views: &[View], preferred: Option<&str>) -> Option<View> {
    views
        .iter()
        .find(|v| Some(v.id.as_str()) == preferred)
        .or_else(|| views.first())
        .cloned()
}
#[derive(serde::Deserialize)]
struct Row {
    label: Option<String>,
    owner: String,
    definition: Definition,
    active: bool,
    generation: Option<String>,
}
#[derive(serde::Deserialize)]
struct Snapshot {
    member: bool,
    server_id: String,
    user_id: String,
    device_id: String,
    project_id: acheflow_media_api::server_workspace::ProjectId,
    effective_permissions: std::collections::BTreeSet<P>,
    contributions: Vec<Row>,
}
impl Snapshot {
    fn matches(&self, s: &Session) -> bool {
        self.server_id == s.server_id
            && self.user_id == s.user.id
            && self.device_id == s.device.id
            && self.project_id == s.project_id
            && self.effective_permissions == s.device.permissions
    }
    fn entries(&self, kind: &str, ready: &Services) -> Vec<View> {
        self.contributions
            .iter()
            .filter_map(|row| {
                let Spec::Entry {
                    target,
                    permissions,
                    requires,
                    entry,
                    surface,
                } = &row.definition.spec
                else {
                    return None;
                };
                if !self.member
                    || !row.active
                    || target != kind
                    || !requires.is_subset(ready)
                    || !permissions.iter().all(|id| {
                        P::parse(id).is_some_and(|p| self.effective_permissions.contains(&p))
                    })
                {
                    return None;
                }
                let page = match surface {
                    Surface::View => "Guest",
                    Surface::Panel => "Panel",
                    Surface::Tab => "Tab",
                    Surface::Action => "Action",
                };
                Some(View {
                    id: row.definition.id.clone(),
                    label: row
                        .label
                        .clone()
                        .unwrap_or_else(|| row.definition.id.clone()),
                    page,
                    guest: Some((row.owner.clone(), row.generation.clone()?, entry.clone())),
                })
            })
            .collect()
    }
}
pub(super) fn registry(
    project: Signal<crate::project::Workspace>,
    access: server_access::AccessState,
) -> (String, Vec<View>, Vec<View>) {
    let endpoint = use_memo(move || {
        crate::media::server_url(&project.read(), "/api/access/contributions").ok()
    });
    let mut snapshot = use_signal(|| None::<Snapshot>);
    use_resource(move || {
        let user = (access.session)();
        let url = endpoint();
        snapshot.set(None);
        async move {
            if let (Some(_), Some(url)) = (user, url) {
                let mut previous = None;
                loop {
                    let data = server_access::get::<serde_json::Value>(&url).await.ok();
                    if previous != data {
                        snapshot.set(
                            data.as_ref()
                                .and_then(|v| serde_json::from_value(v.clone()).ok()),
                        );
                        previous = data;
                    }
                    crate::scene_preview::pause(2000).await;
                }
            }
        }
    });
    let catalog = use_context::<Signal<crate::workspaces::Catalog>>();
    let w = project.read();
    let kind = w.project.type_id.as_str();
    let mut views = builtins(Some(kind));
    let mut extras = vec![];
    let key = if let Some(s) = access.session.read().as_ref() {
        if s.project_id != w.project_id
            && !catalog.read().local_selection
            && s.project_id != acheflow_media_api::access::PermissionRegistry::studio()
        {
            views.retain(|v| v.id == MODERATION && crate::moderation::network_selected());
        } else if s.project_id == w.project_id
            && let Some(data) = snapshot.read().as_ref().filter(|data| data.matches(s))
        {
            let ready = crate::server_settings::ready_services();
            for entry in data.entries(kind, &ready) {
                if entry.page == "Guest" {
                    views.push(entry)
                } else {
                    extras.push(entry)
                }
            }
        }
        serde_json::json!([s.server_id, s.user.id, s.device.id, w.project_id]).to_string()
    } else {
        serde_json::json!(["local", w.project_id]).to_string()
    };
    (key, views, extras)
}

#[component]
pub(super) fn GuestEntry(view: View) -> Element {
    let client = use_context::<crate::control_client::ControlClient>();
    let Some((id, instance_id, entry)) = view.guest else {
        return rsx! {p {class:"form-help",{tr("Extension view unavailable. Check access and instance status.")}}};
    };
    let state = client.state.read();
    let Some(snapshot) = state.as_ref().filter(|s| {
        s.workspace_id.as_deref() == Some(client.project.read().id.as_str())
            && s.project_id.as_ref() == Some(&client.project.read().project_id)
    }) else {
        return rsx! {p {class:"form-help",{tr("Extension view unavailable. Check access and instance status.")}}};
    };
    let Some(status) = snapshot
        .extensions
        .iter()
        .find(|s| s.id == id && s.instance_id.as_ref() == Some(&instance_id))
    else {
        return rsx! {p {class:"form-help",{tr("Extension view unavailable. Check access and instance status.")}}};
    };
    let Some(item) = status.entries.iter().find(|e| e.id == entry) else {
        return rsx! {p {class:"form-help",{tr("Extension view unavailable. Check access and instance status.")}}};
    };
    let config = snapshot
        .extension_settings
        .get(&id)
        .map(|s| s.config.clone())
        .unwrap_or_default();
    let owner = id.clone();
    let call = acheflow_extension_api::registration::Invocation::from(item);
    rsx! {section{class:"panel padded",
        button{disabled:(client.busy)() || !item.allowed(&config) || !server_access::allows_all(&P::EXTENSION_PANEL_ACTION),
            onclick:move |_|client.command(acheflow_media_api::control::ControlAction::InvokeEntry{id:id.clone(),instance_id:instance_id.clone(),call:call.clone()}),"{item.label}"}
        if let Some(value)=status.entry_values.get(&entry){p{"{value}"}}
        if view.page!="Action"{
            for panel in snapshot.panels.iter().filter(|p|p.extension_id==owner){
                {crate::extension_panel::render(panel)}
            }
        }
    }}
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn guest_rechecks_membership_device_service_target_and_lifecycle() {
        let mut data:Snapshot=serde_json::from_value(json!({
            "member":true,"server_id":"server","user_id":"user","device_id":"device",
            "project_id":acheflow_media_api::server_workspace::ProjectId::new(),
            "effective_permissions":["library:read"],
            "contributions":[{"owner":"notes","label":"Notes","active":true,"generation":"first",
             "definition":{"id":"notes:view","schema_version":1,"spec":{"kind":"entry","surface":"view","entry":"notes:list","target":"library:book","permissions":["library:read"],"requires":["library:index"]}}}]
        })).unwrap();
        let ready = ["library:index".to_owned()].into();
        let kind = "library:book";
        let entries = data.entries(kind, &ready);
        let preference = Some("notes:view");
        assert_eq!(selected(&entries, preference).unwrap().label, "Notes");
        assert!(data.entries(LIVE, &ready).is_empty());
        assert!(data.entries(kind, &Services::new()).is_empty());
        data.member = false;
        assert!(data.entries(kind, &ready).is_empty());
        data.member = true;
        data.contributions[0].active = false;
        assert!(selected(&data.entries(kind, &ready), preference).is_none());
        data.contributions[0].active = true;
        data.effective_permissions.clear();
        assert!(data.entries(kind, &ready).is_empty());
    }
    #[test]
    fn unavailable_preference_falls_back_without_replacing_saved_choice() {
        let views = [LIVE, MODERATION].map(|id| View {
            id: id.into(),
            label: id.into(),
            page: "test",
            guest: None,
        });
        let saved = Some(MODERATION);
        assert_eq!(selected(&views[..1], saved).unwrap().id, LIVE);
        assert_eq!(selected(&views, saved).unwrap().id, MODERATION);
        assert!(selected(&[], saved).is_none());
    }
}
