//! Installed metadata and live, project-bound bindings are distinct snapshots.
use crate::{
    control::ControlHost,
    services::{Implementation, Registry},
};
use acheflow_extension_api::{
    contributions::{Definition, Scope as Declared, Spec},
    dependency::Locks,
    integration::GuestManifest,
};
use acheflow_media_api::{
    access::{AccessRole, Permission, Scope, Session},
    projects::{ProjectData, ProjectType},
    server_workspace::ProjectId,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Default)]
pub(crate) struct Acl {
    pub project: Option<ProjectId>,
    pub ids: BTreeSet<Permission>,
    pub roles: BTreeMap<String, AccessRole>,
}
#[derive(Clone)]
struct Live {
    project: ProjectId,
    links: Locks,
    generation: String,
}
#[derive(Clone, Default)]
pub(crate) struct Catalog {
    revision: u64,
    manifests: BTreeMap<String, GuestManifest>,
    live: BTreeMap<String, Live>,
}
struct Probe(bool);
impl Implementation for Probe {
    fn ready(&self) -> bool {
        self.0
    }
    fn in_use(&self) -> bool {
        self.0
    }
}
fn scope(s: Declared) -> Scope {
    match s {
        Declared::Server => Scope::Server,
        Declared::Project => Scope::Project,
    }
}
fn target(d: &Definition) -> Option<&str> {
    match &d.spec {
        Spec::Entry { target, .. } | Spec::Settings { target, .. } => Some(target),
        _ => None,
    }
}
impl Catalog {
    fn bound(&self, owner: &str, d: &Definition) -> bool {
        let Some(live) = self.live.get(owner) else {
            return false;
        };
        target(d).is_none_or(|t| {
            let provider = t.split_once(':').unwrap().0;
            provider == "acheflow"
                || provider == owner
                || live
                    .links
                    .values()
                    .any(|b| b.provider == provider && self.live.contains_key(provider))
        })
    }
    pub fn snapshot(&self, s: &Session) -> Value {
        let mut rows = vec![];
        for (owner, m) in &self.manifests {
            for d in &m.contributions {
                let active = self.bound(owner, d) && self.live[owner].project == s.project_id;
                let generation = active.then(|| &self.live[owner].generation);
                let label = match &d.spec {
                    Spec::Entry { entry, .. } => {
                        m.entries.iter().find(|e| e.id == *entry).map(|e| &e.label)
                    }
                    _ => None,
                };
                rows.push(json!({"owner":owner,"label":label,"release":m.version,"definition":d,"active":active,"generation":generation}));
            }
        }
        json!({"revision":self.revision,"project_id":s.project_id,"effective_permissions":s.device.permissions,"contributions":rows})
    }
    fn stage(
        &self,
        mut registry: Registry,
    ) -> Result<(Registry, Acl, Vec<crate::PermissionDefinition>), String> {
        let mut acl = Acl::default();
        let mut definitions = vec![];
        for (owner, m) in &self.manifests {
            let active = self.live.get(owner);
            if let Some(l) = active {
                acl.project = Some(l.project.clone());
            }
            for d in &m.contributions {
                let id = &d.id;
                if let Spec::Entry { requires, .. } = &d.spec
                    && requires.iter().any(|id| {
                        id.starts_with("acheflow:")
                            && !acheflow_media_api::server::builtins().contains_key(id)
                    })
                {
                    return Err(format!("{id}: unknown required service"));
                }
                match &d.spec {
                    Spec::Permission { scope: s } => {
                        let p = Permission::parse(id).ok_or("Invalid permission")?;
                        definitions.push((owner.clone(), p, scope(*s)));
                        if active.is_some() {
                            acl.ids.insert(p);
                        }
                    }
                    Spec::Role {
                        scope: s,
                        name,
                        grants,
                    } if active.is_some() => {
                        acl.roles.insert(
                            id.clone(),
                            AccessRole {
                                name: name.clone(),
                                scope: scope(*s),
                                template: true,
                                grants: grants
                                    .iter()
                                    .map(|p| Permission::parse(p).unwrap())
                                    .collect(),
                            },
                        );
                    }
                    Spec::Capability { requires } => registry.register(
                        owner,
                        id,
                        requires.clone(),
                        Arc::new(Probe(active.is_some())),
                    )?,
                    Spec::ProjectType {
                        settings,
                        data,
                        required,
                        optional,
                        operations,
                    } => {
                        let settings = settings.clone();
                        let data = data.clone();
                        let descriptor = ProjectType {
                            id: id.clone(),
                            schema_version: d.schema_version,
                            required: required.clone(),
                            optional: optional.clone(),
                            operations: operations.clone(),
                            defaults: ProjectData {
                                type_id: id.clone(),
                                data_schema_version: data.version,
                                settings_schema_version: settings.version,
                                settings: json!(settings.defaults),
                                data: json!(data.defaults),
                            },
                        };
                        registry.projects.register(owner, descriptor, move |p| {
                            settings.accepts(&p.settings) && data.accepts(&p.data)
                        })?;
                    }
                    _ => {}
                }
            }
        }
        registry.validate_all()?;
        Ok((registry, acl, definitions))
    }
    fn publish(mut self, host: &ControlHost, current: &mut Self) -> Result<(), String> {
        let services = &host.runtime.services;
        let (registry, acl, defs) = self.stage(services.base())?;
        if let Some(access) = host.access() {
            access.publish_acl(false, acl, &defs)?;
        }
        services.publish(registry);
        self.revision = current.revision.wrapping_add(1);
        *current = self;
        Ok(())
    }
}
impl ControlHost {
    pub(crate) fn check_install(&self, m: &GuestManifest) -> Result<(), String> {
        let mut next = self.contributions.lock().unwrap().clone();
        next.live.remove(&m.id);
        next.manifests.remove(&m.id);
        if !m.contributions.is_empty() {
            m.validate()?;
            next.manifests.insert(m.id.clone(), m.clone());
        }
        let (registry, acl, defs) = next.stage(self.runtime.services.base())?;
        self.runtime.services.check_selection(&registry)?;
        if let Some(a) = self.access() {
            a.publish_acl(true, acl, &defs)?;
        }
        Ok(())
    }
    pub(crate) fn refresh_catalog(&self) -> Result<(), String> {
        let mut current = self.contributions.lock().unwrap();
        let mut next = current.clone();
        next.manifests.clear();
        for (owner, e) in self.installed.read().unwrap().iter() {
            if e.manifest.contributions.is_empty() {
                continue;
            }
            if owner != &e.manifest.id {
                return Err("Invalid installed owner".into());
            }
            e.manifest.validate()?;
            next.manifests.insert(owner.clone(), e.manifest.clone());
        }
        next.live.retain(|id, _| next.manifests.contains_key(id));
        next.publish(self, &mut current)
    }
    pub(crate) fn validate_targets(&self, m: &GuestManifest, links: &Locks) -> Result<(), String> {
        let installed = self.installed.read().unwrap();
        for t in m.contributions.iter().filter_map(target) {
            let provider = t.split_once(':').unwrap().0;
            if provider == "acheflow" || provider == m.id {
                continue;
            }
            if !links.values().any(|b| b.provider == provider) {
                if m.dependencies
                    .requires
                    .values()
                    .any(|r| r.optional && r.target.package.as_deref() == Some(provider))
                {
                    continue;
                }
                return Err(format!("{t}: missing dependency binding"));
            }
            if !installed.get(provider).is_some_and(|e| {
                e.manifest
                    .contributions
                    .iter()
                    .any(|d| d.id == t && matches!(d.spec, Spec::ProjectType { .. }))
            }) {
                return Err(format!("{t}: expected project type"));
            }
        }
        Ok(())
    }
    pub(crate) fn activate_contributions(
        &self,
        owner: &str,
        instance: &str,
        m: &GuestManifest,
        project: &ProjectId,
        links: &Locks,
    ) -> Result<(), String> {
        let mut current = self.contributions.lock().unwrap();
        if !self.extension_is_live(owner, &m.id, instance) {
            return Err("Registration expired".into());
        }
        let mut next = current.clone();
        next.live.retain(|_, l| &l.project == project);
        next.manifests.insert(m.id.clone(), m.clone());
        next.live.insert(
            m.id.clone(),
            Live {
                project: project.clone(),
                generation: instance.into(),
                links: links.clone(),
            },
        );
        next.publish(self, &mut current)
    }
    pub(crate) fn withdraw(&self, id: &str, generation: &str) {
        let mut current = self.contributions.lock().unwrap();
        if current
            .live
            .get(id)
            .is_none_or(|l| l.generation != generation)
        {
            return;
        }
        let mut next = current.clone();
        next.live.remove(id);
        loop {
            let missing: Vec<_> = next
                .live
                .iter()
                .filter(|(k, l)| {
                    l.links.iter().any(|(f, b)| {
                        !next.live.contains_key(&b.provider)
                            && next.manifests.contains_key(&b.provider)
                            && !next.manifests[*k].dependencies.requires[f].optional
                    })
                })
                .map(|(k, _)| k.clone())
                .collect();
            if missing.is_empty() {
                break;
            }
            for k in missing {
                next.live.remove(&k);
            }
        }
        if let Err(e) = next.publish(self, &mut current) {
            eprintln!("Contribution withdrawal: {e}")
        }
    }
}

impl ControlHost {
    pub(crate) fn permits_entry(
        &self,
        action: &acheflow_media_api::control::ControlAction,
        session: Option<&Session>,
    ) -> bool {
        let acheflow_media_api::control::ControlAction::InvokeEntry {
            id,
            call,
            instance_id,
        } = action
        else {
            return true;
        };
        let catalog = self.contributions.lock().unwrap();
        let Some(m) = catalog.manifests.get(id) else {
            return true;
        };
        let mut constrained = false;
        for d in &m.contributions {
            if let Spec::Entry {
                target,
                entry,
                permissions,
                requires,
                ..
            } = &d.spec
                && entry == &call.id
            {
                constrained = true;
                if catalog.bound(id, d)
                    && catalog.live[id].generation == *instance_id
                    && self
                        .runtime
                        .workspace
                        .read()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|w| {
                            w.project.type_id == *target && w.project_id == catalog.live[id].project
                        })
                    && permissions.iter().all(|p| {
                        session.is_some_and(|s| {
                            s.project_id == catalog.live[id].project
                                && s.device
                                    .permissions
                                    .contains(&Permission::parse(p).unwrap())
                        })
                    })
                    && requires.iter().all(|k| self.runtime.services.ready(k))
                {
                    return true;
                }
            }
        }
        !constrained
    }
}

/// Populate only data owned by this guest, under the same project and DEP
/// binding as the invocation. Never forward a caller-supplied project object.
pub(crate) fn guest_input(
    input: &mut Value,
    manifest: &GuestManifest,
    project: &acheflow_media_api::projects::ProjectData,
    links: &Locks,
) {
    if let Some(fields) = input.as_object_mut() {
        fields.remove("project");
        fields.remove("project_settings");
    }
    for d in &manifest.contributions {
        match &d.spec {
            Spec::ProjectType { .. } if d.id == project.type_id => {
                input["project"] = json!(project)
            }
            Spec::Settings { target, schema } => {
                let raw = input["config"]
                    .as_object_mut()
                    .and_then(|o| o.remove(&d.id));
                let provider = target.split_once(':').unwrap().0;
                if target != &project.type_id
                    || (provider != "acheflow"
                        && provider != manifest.id
                        && !links.values().any(|b| b.provider == provider))
                {
                    continue;
                }
                input["project_settings"][&d.id] = raw
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str(s).ok())
                    .filter(|v| schema.accepts(v))
                    .unwrap_or_else(|| json!(schema.defaults));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_settings_require_a_resolved_target_and_never_expose_foreign_data() {
        let mut m:GuestManifest=serde_json::from_value(json!({
            "id":"notes","name":"Notes","version":"1.0.0","api_version":2,"module":"notes.wasm",
            "dependencies":{"requires":{"extra":{"optional":true,"target":{"package":"review","release":"^2"}}}},
            "contributions":[{"id":"notes:layout","schema_version":1,"spec":{"kind":"settings","target":"review:board","schema":{"version":1,"defaults":{"dense":false}}}}]
        })).unwrap();
        m.validate().unwrap();
        let data = ProjectData {
            type_id: "review:board".into(),
            data: json!({"private":true}),
            ..Default::default()
        };
        let raw = json!({"config":{"notes:layout":"{\"dense\":true}"},"project":{"foreign":true},"project_settings":{"other:key":1}});
        let mut input = raw.clone();
        guest_input(&mut input, &m, &data, &Locks::new());
        assert_eq!(input, json!({"config":{}}));
        let links = serde_json::from_value(
            json!({"extra":{"provider":"review","release":"2.0.0","host":"server"}}),
        )
        .unwrap();
        let mut input = raw;
        guest_input(&mut input, &m, &data, &links);
        assert_eq!(
            input,
            json!({"config":{},"project_settings":{"notes:layout":{"dense":true}}})
        );
        m.dependencies.requires.clear();
        assert!(m.validate().is_err());
        m.contributions[0].id = "acheflow:live".into();
        m.contributions[0].spec = Spec::Permission {
            scope: Declared::Server,
        };
        assert!(m.validate().is_err());
    }
}
