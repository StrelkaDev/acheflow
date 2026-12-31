use super::*;

impl WorkspaceRecord {
    pub(super) fn belongs_to(&self, workspace: &Workspace) -> bool {
        self.config.id == workspace.id && self.config.server_url == workspace.server_url
    }

    pub(super) fn title(&self) -> String {
        if self.project_name.is_empty() {
            tr("Main project").to_string()
        } else {
            self.project_name.clone()
        }
    }
}

impl Catalog {
    pub(super) fn active_record(&self) -> &WorkspaceRecord {
        self.workspaces
            .iter()
            .find(|r| r.id == self.active)
            .expect("active workspace exists")
    }

    fn create_project(&mut self, name: String) {
        let w = self.current();
        // Keep workspace settings, never copy sources, destinations or executor grants.
        let config = Workspace {
            id: w.id.clone(),
            name: w.name.clone(),
            server_url: w.server_url.clone(),
            extensions: w.extensions.clone(),
            client_extensions: w.client_extensions.clone(),
            server_integrations: w.server_integrations.clone(),
            client_capabilities: w.client_capabilities.clone(),
            callback_proxy_url: w.callback_proxy_url.clone(),
            client_callback_proxy_url: w.client_callback_proxy_url.clone(),
            ..Default::default()
        };
        self.add(config);
        self.rename_project(name);
    }

    fn copy_project(&mut self, name: String) {
        let mut w = self.current().clone();
        w.project_id = acheflow_media_api::server_workspace::ProjectId::new();
        w.edit_revision = 0;
        w.executor_rules = Default::default();
        self.add(w);
        self.rename_project(name);
    }

    fn rename_project(&mut self, name: String) {
        if let Some(record) = self.workspaces.iter_mut().find(|r| r.id == self.active) {
            record.project_name = name;
        }
    }

    fn remove_local(&mut self, whole: bool) {
        let current = self.current().clone();
        if !whole
            && !self
                .workspaces
                .iter()
                .any(|r| r.id != self.active && r.belongs_to(&current))
        {
            let removed = self.active;
            self.create_project(String::new());
            self.workspaces.retain(|r| r.id != removed);
            return;
        }
        self.workspaces
            .retain(|r| r.id != self.active && !(whole && r.belongs_to(&current)));
        if let Some(next) = self
            .workspaces
            .iter()
            .find(|r| r.belongs_to(&current))
            .or(self.workspaces.first())
        {
            self.active = next.id;
        } else {
            self.add(Workspace {
                server_url: format!("http://127.0.0.1:{}", self.preferences.server.http_port),
                ..Default::default()
            });
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Edit {
    New,
    Copy,
    Rename,
    RemoveProject,
    RemoveWorkspace,
}

#[component]
pub(super) fn Projects(
    mut project: Signal<Workspace>,
    mut catalog: Signal<Catalog>,
    mut open: Signal<bool>,
) -> Element {
    let mut edit = use_signal(|| None::<Edit>);
    let mut kind = use_signal(|| acheflow_media_api::server::LIVE.to_owned());
    let mut name = use_signal(String::new);
    let mut target =
        use_context::<Signal<Option<acheflow_media_api::project_events::ModerationWorkspace>>>();
    let sync = use_context::<crate::workspace_sync::WorkspaceSync>();
    let flush = use_context::<FlushCatalog>().0;
    let locked = try_consume_context::<crate::live_client::LiveClient>()
        .is_some_and(|live| (live.busy)() || (live.scoped_pending)());
    let active = catalog.read().active;
    let title = catalog.read().active_record().title();
    let entries = catalog
        .read()
        .workspaces
        .iter()
        .filter(|r| r.belongs_to(&project.read()))
        .map(|r| (r.id, r.title()))
        .collect::<Vec<_>>();
    let multiple = entries.len() > 1;
    let valid = !name.read().trim().is_empty()
        && !entries.iter().any(|(id, t)| {
            (*id != active || matches!(edit(), Some(Edit::New | Edit::Copy)))
                && t == name.read().trim()
        });
    let apply = move |_| {
        if locked || catalog.peek().active != active {
            return;
        }
        let Some(action) = edit() else { return };
        let mut next = catalog.peek().clone();
        next.update(project.peek().clone());
        let label = name.peek().trim().to_owned();
        match action {
            Edit::New | Edit::Copy | Edit::Rename if !valid => return,
            Edit::New => {
                let types = acheflow_media_api::projects::ProjectTypes::default();
                let Some(d) = types.descriptors().find(|d| d.id == kind()) else {
                    return;
                };
                next.create_project(label);
                let mut w = next.current().clone();
                w.project = d.defaults.clone();
                next.update(w);
            }
            Edit::Copy => next.copy_project(label),
            Edit::Rename => next.rename_project(label),
            Edit::RemoveWorkspace | Edit::RemoveProject => {
                next.remove_local(action == Edit::RemoveWorkspace)
            }
        }
        if action != Edit::Rename {
            target.set(None);
            sync.local();
            project.set(next.current().clone());
        }
        catalog.set(next);
        flush.call(());
        edit.set(None);
    };
    rsx! {
        section {class:"local-projects",
            h3 {{trf("Projects in {0}",&[&project.read().name])}}
            div {class:"project-tabs",
                for (id,label) in entries {
                    button {key:"{id}",class:if id==active {"selected"}else{""},disabled:locked,
                        onclick:move |_|{
                            target.set(None);
                            picker::switch_local(project,catalog,id,sync,flush);
                            open.set(false);
                        },"{label}"}
                }
            }
            if let Some(action)=edit() {
                if matches!(action,Edit::New|Edit::Copy|Edit::Rename) {
                    if action==Edit::New {
                        div {class:"project-tabs",
                        for id in acheflow_media_api::projects::ProjectTypes::default().descriptors().map(|d|d.id.clone()).collect::<Vec<_>>() {
                            button {class:if kind()==id {"selected"}else{""},onclick:move |_|kind.set(id.clone()),"{id}" small{{tr("Required service")} " · {id}"}}
                        }}
                    }
                    label {class:"field",span {{tr("Project name")}}
                        input {value:name(),maxlength:100,oninput:move |event|name.set(event.value())}
                    }
                    if !valid && !name.read().trim().is_empty(){p {role:"alert",{tr("This project name is already in use.")}}}
                } else {
                    p {role:"alert",if action==Edit::RemoveWorkspace {
                        {trf("Delete ‘{0}’ and all its projects from this device? The server copy stays unchanged.",&[&project.read().name])}
                    } else {
                        {trf("Delete ‘{0}’ from this device? The server copy stays unchanged.",&[&title])}
                        if !multiple {span {" " {tr("An empty project will replace the last project.")}}}
                    }}
                }
                div {class:"project-tabs",
                    button {class:if matches!(action,Edit::New|Edit::Copy|Edit::Rename) {"primary"}else{"access-revoke"},
                        disabled:locked || (matches!(action,Edit::New|Edit::Copy|Edit::Rename) && !valid),
                        onclick:apply,{tr(match action {Edit::New=>"Create project",Edit::Copy=>"Copy project",Edit::Rename=>"Save",_=>"Confirm deletion"})}}
                    button {onclick:move |_|edit.set(None),{tr("Cancel")}}
                }
            } else {
                div {class:"project-tabs",
                    button {class:"primary new-project",disabled:locked,onclick:move |_|{name.set(String::new());edit.set(Some(Edit::New));},{tr("+ New project")}}
                    button {disabled:locked,onclick:move |_|{name.set(String::new());edit.set(Some(Edit::Copy));},{tr("Copy project")}}
                    button {disabled:locked,onclick:move |_|{name.set(title.clone());edit.set(Some(Edit::Rename));},{tr("Rename project")}}
                    button {class:"access-revoke",disabled:locked,onclick:move |_|edit.set(Some(Edit::RemoveProject)),{tr("Delete project")}}
                    button {class:"access-revoke remove-local",disabled:locked,onclick:move |_|edit.set(Some(Edit::RemoveWorkspace)),{tr("Delete local workspace")}}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projects_keep_identity_and_drafts_across_reload_and_local_removal() {
        let mut c = Catalog::default();
        let mut first = c.current().clone();
        first.server_url = "http://127.0.0.1:21295".into();
        first.horizontal.fps = 60;
        c.update(first.clone());
        c.create_project("Second".into());
        assert_eq!(first.id, c.current().id);
        assert_ne!(first.project_id, c.current().project_id);
        assert_eq!(c.current().horizontal.fps, 30);
        c.rename_project("Third".into());
        let mut c = Catalog::decode(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(c.active_record().project_name, "Third");
        c.remove_local(false);
        assert_eq!(&first, c.current());
        let mut other = first.clone();
        other.server_url = "https://studio.example".into();
        c.add(other.clone());
        c.active = 1;
        c.create_project("Second".into());
        c.remove_local(true);
        assert_eq!(c.workspaces.len(), 1);
        assert_eq!(c.current(), &other);
        c.remove_local(false);
        assert_eq!(c.current().id, other.id);
        assert_ne!(c.current().project_id, other.project_id);
        c.remove_local(true);
        assert_ne!(c.current().id, first.id);
        assert_eq!(c.workspaces.len(), 1);
    }
}
