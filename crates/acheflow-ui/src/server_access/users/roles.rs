use super::*;

fn change(op: RoleChange) -> Change {
    Change(Method::POST, "roles".into(), json!(op))
}

#[component]
pub(super) fn RolePanel(
    registry: PermissionRegistry,
    roles: Roles,
    available: BTreeSet<P>,
    bootstrap: bool,
    busy: bool,
    submit: Callback<Change>,
) -> Element {
    let mut open = use_signal(|| false);
    let mut editing = use_signal(|| None::<(Option<String>, AccessRole)>);
    rsx! {div{class:"access-custom",
    ActionButton{class:"access-custom-toggle",expanded:Some(open()),onclick:move |_|open.set(!open()),{tr("Roles and templates")}}
    if open(){
    if let Some((id,role))=editing(){
    ActionButton{class:"access-text-button",disabled:busy,onclick:move |_|editing.set(None),{tr("Back")}}
    RoleEditor{id,role,registry,available,busy,submit}
    }else{
    for scope in [Scope::Server,Scope::Project]{
    h4{{scope_label(scope)}}
    for template in [false,true]{
    ActionButton{class:"access-text-button",disabled:busy,onclick:move |_|editing.set(Some((None,AccessRole{name:String::new(),scope,template,grants:Default::default()}))),if template{{tr("Create template")}}else{{tr("Create role")}}}
    for (id,role) in roles.iter().filter(|(_,r)|r.scope==scope&&r.template==template){
    {let item=(Some(id.clone()),role.clone());
    rsx!{ActionButton{class:"access-permission",disabled:busy||!role.grants.is_subset(&available),onclick:move |_|editing.set(Some(item.clone())),if template{{tr("Template")}" · "}"{role.name} · {role.grants.len()}"}}}
    }
    }
    if bootstrap{
    for permission in registry.in_scope(scope).into_iter().filter(|p|!P::ALL.contains(p)){
    {let checked=available.contains(&permission);
    rsx!{ActionButton{class:"access-permission",disabled:busy,pressed:Some(checked),onclick:move |_|submit.call(change(RoleChange::OwnerPermission{permission,grant:!checked})),if checked{"✓ "}{tr("Owner grant")}" · "{permission.id().to_owned()}}}}
    }
    }
    }
    }
    }
    }}
}

#[component]
pub(super) fn RoleEditor(
    id: Option<String>,
    role: AccessRole,
    registry: PermissionRegistry,
    available: BTreeSet<P>,
    busy: bool,
    submit: Callback<Change>,
) -> Element {
    let mut name = use_signal(|| role.name.clone());
    let grants = use_signal(|| role.grants.clone());
    let mut confirm = use_signal(|| false);
    let choices = registry
        .in_scope(role.scope)
        .intersection(&available)
        .copied()
        .collect::<BTreeSet<_>>();
    let save_id = id.clone();
    let invalid = busy || !valid_participant_name(name.read().trim());
    let scope = role.scope;
    let template = role.template;
    rsx! {
    h4{{scope_label(scope)}}
    label{class:"field",span{if template{{tr("Template name")}}else{{tr("Role name")}}}input{value:name(),disabled:busy,maxlength:80,oninput:move |e|name.set(e.value())}}
    PermissionEditor{available:choices,grants,busy}
    ActionButton{class:"primary",disabled:invalid,onclick:move |_|submit.call(change(RoleChange::Save{id:save_id.clone(),role:AccessRole{name:name(),scope,template,grants:grants()}})),{tr("Save")}}
    if let Some(key)=id{
    if template{
    {let source=key.clone();rsx!{ActionButton{class:"access-text-button",disabled:invalid||grants()!=role.grants,onclick:move |_|submit.call(change(RoleChange::Copy{template:source.clone(),name:name()})),{tr("Create role from saved template")}}}}
    }
    if confirm(){
    ActionButton{class:"access-revoke",disabled:busy,onclick:move |_|submit.call(change(RoleChange::Remove{id:key.clone()})),{tr("Confirm removal and clear assignments")}}
    }else{
    ActionButton{class:"access-revoke",disabled:busy,onclick:move |_|confirm.set(true),{tr("Remove")}}
    }
    }
    }
}
