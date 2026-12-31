//! Project definitions are installed by the host. Documents never select executable code.
use crate::{
    server::{LIVE, MODERATION, RELAY, ServiceStatus, Services},
    server_workspace::ProjectId,
    workspace::Workspace,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectData {
    pub type_id: String,
    pub data_schema_version: u32,
    pub settings_schema_version: u32,
    pub settings: serde_json::Value,
    pub data: serde_json::Value,
}
impl Default for ProjectData {
    fn default() -> Self {
        Self {
            type_id: LIVE.into(),
            data_schema_version: 1,
            settings_schema_version: 1,
            settings: serde_json::json!({}),
            data: serde_json::json!({}),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectType {
    pub id: String,
    pub schema_version: u32,
    pub required: Services,
    pub optional: Services,
    pub operations: Services,
    pub defaults: ProjectData,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Availability {
    pub blockers: Vec<String>,
    pub missing_optional: Vec<String>,
}
#[derive(Clone)]
struct Entry {
    descriptor: ProjectType,
    validate: std::sync::Arc<dyn Fn(&ProjectData) -> bool + Send + Sync>,
}
#[derive(Clone)]
pub struct ProjectTypes(BTreeMap<String, Entry>);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LiveSettings {
    #[serde(default, rename = "preview")]
    _preview: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelaySettings {
    #[serde(default, rename = "input")]
    _input: Option<crate::relay::RelayInput>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayData {
    #[serde(default, rename = "outputs")]
    outputs: Vec<crate::relay::RelayOutput>,
}
impl Default for ProjectTypes {
    fn default() -> Self {
        let mut types = Self(Default::default());
        for (id, operation) in [(LIVE, "acheflow:compose"), (RELAY, "acheflow:route")] {
            let descriptor = ProjectType {
                id: id.into(),
                schema_version: 1,
                required: [id.into()].into(),
                optional: [MODERATION.into()].into(),
                operations: [operation.into()].into(),
                defaults: ProjectData {
                    type_id: id.into(),
                    ..Default::default()
                },
            };
            types
                .insert(
                    "acheflow",
                    descriptor,
                    if id == LIVE {
                        |p: &ProjectData| {
                            serde_json::from_value::<LiveSettings>(p.settings.clone()).is_ok()
                                && p.data == serde_json::json!({})
                        }
                    } else {
                        |p: &ProjectData| {
                            serde_json::from_value::<RelaySettings>(p.settings.clone()).is_ok()
                                && serde_json::from_value::<RelayData>(p.data.clone()).is_ok_and(
                                    |d| d.outputs.len() <= crate::relay::MAX_RELAY_OUTPUTS,
                                )
                        }
                    },
                )
                .unwrap();
        }
        types
    }
}
pub fn qualified(id: &str) -> bool {
    let Some((owner, key)) = id.split_once(':') else {
        return false;
    };
    [(owner, false), (key, true)].into_iter().all(|(v, dots)| {
        (1..=64).contains(&v.len())
            && v.bytes().enumerate().all(|(i, b)| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || i > 0 && (matches!(b, b'_' | b'-') || dots && b == b'.')
            })
    })
}
impl ProjectTypes {
    pub fn register(
        &mut self,
        owner: &str,
        d: ProjectType,
        validate: impl Fn(&ProjectData) -> bool + Send + Sync + 'static,
    ) -> Result<(), String> {
        if matches!(owner, "acheflow" | "ui") {
            return Err("Reserved project namespace".into());
        }
        self.insert(owner, d, validate)
    }
    fn insert(
        &mut self,
        owner: &str,
        d: ProjectType,
        validate: impl Fn(&ProjectData) -> bool + Send + Sync + 'static,
    ) -> Result<(), String> {
        if !qualified(&d.id)
            || d.id.split_once(':').unwrap().0 != owner
            || self.0.contains_key(&d.id)
            || d.schema_version != 1
            || d.defaults.type_id != d.id
            || d.defaults.data_schema_version == 0
            || d.defaults.settings_schema_version == 0
            || !d.required.is_disjoint(&d.optional)
            || d.required
                .iter()
                .chain(&d.optional)
                .chain(&d.operations)
                .any(|s| !qualified(s))
            || !validate(&d.defaults)
        {
            return Err("Invalid or duplicate project type".into());
        }
        self.0.insert(
            d.id.clone(),
            Entry {
                descriptor: d,
                validate: std::sync::Arc::new(validate),
            },
        );
        Ok(())
    }
    pub fn descriptors(&self) -> impl Iterator<Item = &ProjectType> {
        self.0.values().map(|e| &e.descriptor)
    }
    pub fn check(&self, p: &ProjectData, services: &[ServiceStatus]) -> Availability {
        let mut status = Availability::default();
        let Some(entry) = self.0.get(&p.type_id) else {
            status
                .blockers
                .push(format!("Unknown project type {}", p.type_id));
            return status;
        };
        let d = &entry.descriptor;
        if p.data_schema_version != d.defaults.data_schema_version
            || p.settings_schema_version != d.defaults.settings_schema_version
            || !(entry.validate)(p)
        {
            status.blockers.push(format!(
                "Unsupported schema or invalid data for {}",
                p.type_id
            ))
        }
        for (ids, out) in [
            (&d.required, &mut status.blockers),
            (&d.optional, &mut status.missing_optional),
        ] {
            for id in ids {
                let service = services.iter().find(|s| &s.id == id);
                if !service.is_some_and(ServiceStatus::ready) {
                    out.push(format!(
                        "{}: {}",
                        id,
                        service
                            .and_then(|s| s.reason.as_deref())
                            .unwrap_or("unavailable")
                    ))
                }
            }
        }
        status
    }
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectAction {
    List,
    Create {
        name: String,
        type_id: String,
        owner: Option<String>,
    },
    Open {
        project_id: ProjectId,
    },
    Save {
        workspace: Box<Workspace>,
    },
    Copy {
        project_id: ProjectId,
        name: String,
    },
    Delete {
        project_id: ProjectId,
        revision: u64,
    },
}
#[derive(Serialize, Deserialize)]
pub struct ProjectInfo {
    #[serde(default)]
    pub editable: bool,
    pub project_id: ProjectId,
    pub name: String,
    pub type_id: String,
    pub revision: u64,
    pub owner: String,
    pub availability: Availability,
    pub moderation: bool,
}
#[derive(Default, Serialize, Deserialize)]
pub struct ProjectResult {
    pub types: Vec<ProjectType>,
    pub projects: Vec<ProjectInfo>,
    pub workspace: Option<Workspace>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn third_party_definition_is_owned_versioned_and_recoverable() {
        let mut types = ProjectTypes::default();
        let mut d = types.descriptors().next().unwrap().clone();
        d.id = "review:board".into();
        d.defaults.type_id = d.id.clone();
        d.defaults.data_schema_version = 3;
        d.defaults.settings_schema_version = 2;
        d.required.clear();
        d.operations = ["review:inspect".into()].into();
        d.defaults.data = serde_json::json!({"notes":[]});
        let valid = |p: &ProjectData| p.data["notes"].is_array();
        assert!(types.register("other", d.clone(), valid).is_err());
        let mut invalid = d.clone();
        invalid.required = invalid.optional.clone();
        assert!(types.register("review", invalid, valid).is_err());
        types.register("review", d.clone(), valid).unwrap();
        assert!(types.register("review", d.clone(), valid).is_err());
        let mut data = d.defaults;
        assert!(types.check(&data, &[]).blockers.is_empty());
        assert!(
            !ProjectTypes::default()
                .check(&data, &[])
                .blockers
                .is_empty()
        );
        data.settings_schema_version += 1;
        assert!(!types.check(&data, &[]).blockers.is_empty());
        data.settings_schema_version -= 1;
        data.data_schema_version += 1;
        assert!(!types.check(&data, &[]).blockers.is_empty());
        data.data_schema_version -= 1;
        data.data = serde_json::json!({});
        assert!(!types.check(&data, &[]).blockers.is_empty());
    }
}
