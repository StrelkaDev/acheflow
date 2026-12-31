use super::*;
use acheflow_media_api::access::{AccessRole, Assignment, PermissionRegistry, RoleChange, Scope};
use std::collections::BTreeMap;
mod roles;
use roles::RolePanel;
type Roles = BTreeMap<String, AccessRole>;
fn manageable(user: &UserAccess, roles: &Roles, available: &BTreeSet<P>) -> bool {
    std::iter::once(&user.server)
        .chain(user.projects.values())
        .all(|a| {
            a.grants.is_subset(available)
                && a.denials.is_subset(available)
                && a.roles
                    .iter()
                    .all(|id| roles.get(id).is_some_and(|r| r.grants.is_subset(available)))
        })
}

use acheflow_media_api::access::{AccessDirectory, Ceiling, DeviceLimits, Invitation, UserAccess};
use reqwest::Method;
use serde_json::{Value, json};

struct Change(Method, String, Value);

#[component]
pub(super) fn Directory(url: String, actor: Session) -> Element {
    let endpoint = url.clone();
    let mut directory = use_resource(move || get_directory(endpoint.clone()));
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut show = use_signal(|| false);
    let mut code = use_signal(String::new);
    let mut revision = use_signal(|| 0_u64);
    let mut membership = use_signal(|| None);
    let mut selection = use_signal(|| None::<String>);
    let submit = use_callback(move |Change(method, path, body): Change| {
        if *busy.peek() {
            return;
        }
        let target = format!("{url}/{path}");
        busy.set(true);
        show.set(false);
        code.set(String::new());
        error.set(String::new());
        spawn(async move {
            let result = async {
                let response = request(method, &target)?
                    .json(&body)
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                    .map_err(|_| "Server access request failed.")?;
                if path.ends_with("/invitations") {
                    code.set(decode::<Invitation>(response).await?.code);
                } else {
                    decode::<Value>(response).await?;
                    revision += 1;
                    selection.set(None);
                    directory.restart();
                }
                Ok::<_, String>(())
            }
            .await;
            if let Err(message) = result {
                error.set(message)
            }
            busy.set(false);
        });
    });
    let Some(result) = directory.read().clone() else {
        return rsx! {};
    };
    let data = match result {
        Ok(data) => data,
        Err(message) => {
            return rsx! {div {class:"access-error",{crate::localization::tr_text(message)} ActionButton {onclick:move |_|directory.restart(),{tr("Refresh")}}}};
        }
    };
    let available = &data.actor_permissions;
    let selected = selection();
    let target = membership()
        .filter(|id| data.project_ids.contains(id))
        .unwrap_or_else(|| data.project_id.clone());
    rsx! {section {class:"access-card access-participants-card",
       div {class:"access-card-heading",h3 {{tr("Server users")}}
           ActionButton {class:"access-text-button",disabled:busy(),onclick:move |_|{selection.set(None);code.set(String::new());revision+=1;directory.restart();},{tr("Refresh")}}
       }
       if !error.read().is_empty(){div {class:"access-error",role:"alert",{crate::localization::tr_text(error())}}}
       if let Some(id)=selected {
           ActionButton {class:"access-text-button",disabled:busy(),onclick:move |_|{selection.set(None);error.set(String::new());code.set(String::new())},{tr("Back")}}
           if id.is_empty() || data.users.get(&id).is_some_and(|u|manageable(u,&data.roles,available) && id!=actor.user.id && id!=data.owner_user){
               if data.project_ids.len()>1{
                div{class:"project-tabs",for pid in data.project_ids.iter().cloned(){
                    button{class:if pid==target{"selected"}else{""},disabled:busy(),onclick:move |_|membership.set(Some(pid.clone())),"{pid}"}
                }}
               }
               div{UserEditor {key:"user-{id}-{target}-{revision}",project_id:target.clone(),registry:data.permissions.clone(),roles:data.roles.clone(),id:id.clone(),initial:data.users.get(&id).cloned(),available:available.clone(),busy:busy(),submit}}
           }
           if !code.read().is_empty(){
               label {class:"field",span {{tr("One-time invitation code")}} input {r#type:if show(){"text"}else{"password"},readonly:true,value:code()}}
               ActionButton {class:"access-text-button",onclick:move |_|show.set(!show()),if show(){{tr("Hide")}}else{{tr("Show")}}}
               p {{tr("One use. Expires 10 minutes after creation.")}}
           }
           for (device,limits) in data.devices.iter().filter(|(d,_)|d.user_id==id){
               LimitsEditor {registry:data.permissions.clone(),key:"limits-{device.id}",device:device.clone(),initial:limits.clone(),busy:busy(),submit}
           }
       } else {
           RolePanel {key:"roles-{revision}",registry:data.permissions.clone(),roles:data.roles.clone(),available:available.clone(),bootstrap:actor.device.id=="owner",busy:busy(),submit}
           ActionButton {class:"primary",disabled:busy(),onclick:move |_|selection.set(Some(String::new())),{tr("Create user")}}
           for (id,user) in &data.users {
               {let key=id.clone();let count=data.devices.iter().filter(|(d,_)|&d.user_id==id).count();
               rsx!{div {class:"access-device-row",div {class:"access-device-copy",strong {"{user.name}"} p {"{id}"} p {{trf("{0} devices", &[&count])}}}
               ActionButton {class:"access-text-button",disabled:busy() || !manageable(user,&data.roles,available),onclick:move |_|selection.set(Some(key.clone())),{tr("Manage")}}
               }}}
           }
       }
    }}
}

async fn get_directory(url: String) -> Result<AccessDirectory, String> {
    get(&format!("{url}/users")).await
}

#[component]
fn UserEditor(
    project_id: acheflow_media_api::server_workspace::ProjectId,
    id: String,
    initial: Option<UserAccess>,
    registry: PermissionRegistry,
    roles: Roles,
    available: BTreeSet<P>,
    busy: bool,
    submit: Callback<Change>,
) -> Element {
    let mut name = use_signal(|| initial.as_ref().map(|u| u.name.clone()).unwrap_or_default());
    let server = use_assignment(initial.as_ref().map(|u| &u.server));
    let project = use_assignment(initial.as_ref().and_then(|u| u.projects.get(&project_id)));
    let mut member = use_signal(|| {
        initial
            .as_ref()
            .is_none_or(|u| u.projects.contains_key(&project_id))
    });
    let saved = use_signal(|| {
        initial
            .as_ref()
            .map(|u| u.projects.clone())
            .unwrap_or_default()
    });
    let target = use_signal(|| project_id.clone());
    let draft = move || UserAccess {
        name: name(),
        server: server.value(),
        projects: {
            let mut projects = saved();
            if member() {
                projects.insert(target(), project.value());
            } else {
                projects.remove(&target());
            }
            projects
        },
    };
    let mut confirm = use_signal(|| false);
    let path = format!("users/{id}");
    let invitation = format!("{path}/invitations");
    let update = path.clone();
    rsx! {
    label {class:"field",span {{tr("Participant name")}} input {value:name(),disabled:busy,maxlength:80,oninput:move|e|name.set(e.value())}}
    AssignmentEditor {scope:Scope::Server,fields:server,registry:registry.clone(),available:available.clone(),roles:roles.clone(),busy}
    ActionButton {class:"access-permission",pressed:Some(member()),disabled:busy,onclick:move |_|member.set(!member()),if member(){"✓ "}{tr("Studio project access")}}
    small {"{project_id}"}
    if member(){AssignmentEditor {scope:Scope::Project,fields:project,registry,available,roles,busy}}
    ActionButton {class:"primary",disabled:busy||!valid_participant_name(name.read().trim()),onclick:move |_|{
       let (method,path)=if id.is_empty(){(Method::POST,"users".into())}else{(Method::PUT,update.clone())};
       submit.call(Change(method,path,json!(draft())));
    },{tr("Save")}}
    if let Some(current)=initial{
       ActionButton {class:"access-text-button",disabled:busy || draft()!=current,onclick:move |_|submit.call(Change(Method::POST,invitation.clone(),json!({}))),{tr("Invite device to this user")}}
       if confirm(){
           ActionButton {class:"access-revoke",disabled:busy,onclick:move |_|submit.call(Change(Method::DELETE,path.clone(),json!({}))),{tr("Confirm removal and revoke all devices")}}
       }else{
           ActionButton {class:"access-revoke",disabled:busy,onclick:move |_|confirm.set(true),{tr("Remove user")}}
       }
    }
    }
}

#[component]
fn LimitsEditor(
    device: Device,
    initial: DeviceLimits,
    registry: PermissionRegistry,
    busy: bool,
    submit: Callback<Change>,
) -> Element {
    let all = registry
        .in_scope(Scope::Server)
        .union(&registry.in_scope(Scope::Project))
        .copied()
        .collect::<BTreeSet<_>>();
    let mut open = use_signal(|| false);
    let mut inherit = use_signal(|| matches!(initial.ceiling, Ceiling::Unrestricted));
    let allowed = use_signal(|| match &initial.ceiling {
        Ceiling::Only(p) => p.clone(),
        Ceiling::Unrestricted => device.permissions.clone(),
    });
    let excluded = use_signal(|| initial.exclusions.clone());
    rsx! {div {class:"access-custom",
    ActionButton {class:"access-custom-toggle",expanded:Some(open()),onclick:move |_|open.set(!open()),"{device.name} · {device.id}"}
    if open(){
    ActionButton {class:"access-text-button",disabled:busy,onclick:move |_|inherit.set(!inherit()),if inherit(){{tr("Use an allowlist")}}else{{tr("Remove allowlist")}}}
    if !inherit(){h4 {{tr("Device allowlist")}}PermissionEditor {grants:allowed,available:all.clone(),busy}}
    h4 {{tr("Device exclusions")}}
    PermissionEditor {grants:excluded,available:all.clone(),busy}
    ActionButton {class:"primary",disabled:busy,onclick:move |_|{
       let ceiling=if inherit(){Ceiling::Unrestricted}else{Ceiling::Only(allowed())};
       submit.call(Change(Method::PUT,format!("devices/{}",device.id),json!(DeviceLimits{ceiling,exclusions:excluded()})));
    },{tr("Save device limits")}}
    }
    }}
}

#[derive(Clone, Copy, PartialEq)]
struct Fields {
    grants: Signal<BTreeSet<P>>,
    denials: Signal<BTreeSet<P>>,
    roles: Signal<BTreeSet<String>>,
}
fn use_assignment(initial: Option<&Assignment>) -> Fields {
    Fields {
        grants: use_signal(|| initial.map(|a| a.grants.clone()).unwrap_or_default()),
        denials: use_signal(|| initial.map(|a| a.denials.clone()).unwrap_or_default()),
        roles: use_signal(|| initial.map(|a| a.roles.clone()).unwrap_or_default()),
    }
}
impl Fields {
    fn value(self) -> Assignment {
        Assignment {
            grants: (self.grants)(),
            denials: (self.denials)(),
            roles: (self.roles)(),
        }
    }
}
fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Server => tr("Server permissions"),
        Scope::Project => tr("Project permissions"),
    }
}
#[component]
fn AssignmentEditor(
    scope: Scope,
    fields: Fields,
    registry: PermissionRegistry,
    available: BTreeSet<P>,
    roles: Roles,
    busy: bool,
) -> Element {
    let choices = registry
        .in_scope(scope)
        .intersection(&available)
        .copied()
        .collect::<BTreeSet<_>>();
    let mut selected = fields.roles;
    let mut direct = use_signal(|| !fields.grants.peek().is_empty());
    let mut denied = use_signal(|| !fields.denials.peek().is_empty());
    rsx! {div{class:"access-custom",
    h4{{scope_label(scope)}}
    for (id,role) in roles.into_iter().filter(|(_,r)|!r.template&&r.scope==scope&&r.grants.is_subset(&available)){
    {let checked=selected.read().contains(&id);
    rsx!{ActionButton{class:"access-permission",pressed:Some(checked),disabled:busy,onclick:move |_|{let mut set=selected.write();if !set.remove(&id){set.insert(id.clone());}},span{class:"access-check",if checked{"✓"}}"{role.name}"}}}
    }
    ActionButton{class:"access-custom-toggle",expanded:Some(direct()),onclick:move |_|direct.set(!direct()),{tr("Individual grants")}" · {fields.grants.read().len()}"}
    if direct(){PermissionEditor{grants:fields.grants,available:choices.clone(),busy}}
    ActionButton{class:"access-custom-toggle",expanded:Some(denied()),onclick:move |_|denied.set(!denied()),{tr("Explicit denials")}" · {fields.denials.read().len()}"}
    if denied(){p{{tr("Denials override all roles and individual grants.")}}PermissionEditor{grants:fields.denials,available:choices,busy}}
    }}
}
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};
    #[tokio::test]
    async fn removal_requires_a_second_activation_before_sending_delete() {
        fn panel() -> Element {
            let sent = use_context::<Rc<Cell<usize>>>();
            let submit = use_callback(move |Change(method, path, _): Change| {
                assert_eq!(method, Method::DELETE);
                assert_eq!(path, "users/fixture");
                sent.set(sent.get() + 1);
            });
            rsx! {UserEditor{project_id:PermissionRegistry::studio(),roles:Roles::new(),registry:PermissionRegistry::default(),id:"fixture".to_owned(),initial:Some(PermissionRegistry::default().split("Alice".into(),Default::default())),available:BTreeSet::new(),busy:false,submit}}
        }
        activate(panel, &[(".access-revoke", 0), (".access-revoke", 1)]);
    }

    #[tokio::test]
    async fn role_editor_copies_saved_template_with_its_own_identity() {
        fn panel() -> Element {
            let sent = use_context::<Rc<Cell<usize>>>();
            let submit = use_callback(move |Change(method, path, body): Change| {
                assert_eq!(method, Method::POST);
                assert_eq!(path, "roles");
                assert_eq!(
                    body,
                    json!({"action":"copy","template":"fixture","name":"Reader"})
                );
                sent.set(sent.get() + 1);
            });
            let role = AccessRole {
                name: "Reader".into(),
                template: true,
                scope: Scope::Project,
                grants: [P::ChatRead].into(),
            };
            rsx! {roles::RoleEditor{id:Some("fixture".to_owned()),role,registry:PermissionRegistry::default(),available:[P::ChatRead].into_iter().collect::<BTreeSet<_>>(),busy:false,submit}}
        }
        activate(panel, &[(".access-text-button", 1)]);
    }

    fn activate(panel: fn() -> Element, steps: &[(&str, usize)]) {
        use blitz_dom::Document;
        use blitz_traits::events::{BlitzKeyEvent, KeyState, UiEvent};
        use dioxus_native::DioxusDocument;

        let sent = Rc::new(Cell::new(0usize));
        let mut doc = DioxusDocument::new(
            VirtualDom::new(panel).with_root_context(sent.clone()),
            blitz_dom::DocumentConfig {
                font_ctx: Some(dioxus_native::build_single_font_ctx(include_bytes!(
                    "../../assets/DejaVuSans.woff2"
                ))),
                ..Default::default()
            },
        );
        doc.initial_build();
        for &(selector, expected) in steps {
            doc.inner.borrow_mut().resolve(0.);
            let id = doc
                .inner
                .borrow()
                .query_selector(selector)
                .unwrap()
                .unwrap();
            doc.inner.borrow_mut().set_focus_to(id);
            doc.handle_ui_event(UiEvent::KeyDown(BlitzKeyEvent {
                key: Key::Character(" ".into()),
                code: Code::Space,
                modifiers: Modifiers::empty(),
                location: Location::Standard,
                is_auto_repeating: false,
                is_composing: false,
                state: KeyState::Pressed,
                text: None,
            }));
            for _ in 0..40 {
                if !doc.poll(None) {
                    break;
                }
            }
            assert_eq!(sent.get(), expected);
        }
    }
}
