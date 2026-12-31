//! Declarative server logic contributions. Authority and generation are host-owned.
use crate::{
    integration::{ExecutionSide, GuestManifest},
    registration::Point,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub id: String,
    pub schema_version: u32,
    pub spec: Spec,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Server,
    Project,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    View,
    Tab,
    Panel,
    Action,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Spec {
    ProjectType {
        settings: Schema,
        data: Schema,
        #[serde(default)]
        required: BTreeSet<String>,
        #[serde(default)]
        optional: BTreeSet<String>,
        #[serde(default)]
        operations: BTreeSet<String>,
    },
    Permission {
        scope: Scope,
    },
    Role {
        scope: Scope,
        name: String,
        grants: BTreeSet<String>,
    },
    Capability {
        #[serde(default)]
        requires: BTreeSet<String>,
    },
    Settings {
        target: String,
        schema: Schema,
    },
    Entry {
        target: String,
        surface: Surface,
        entry: String,
        #[serde(default)]
        permissions: BTreeSet<String>,
        #[serde(default)]
        requires: BTreeSet<String>,
    },
}
/// Closed object. Each required scalar's default specifies its type.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub version: u32,
    pub defaults: BTreeMap<String, serde_json::Value>,
}
impl Schema {
    pub fn accepts(&self, value: &serde_json::Value) -> bool {
        value.as_object().is_some_and(|o| {
            o.len() == self.defaults.len()
                && self.defaults.iter().all(|(k, d)| {
                    o.get(k).is_some_and(|v| {
                        (v.is_boolean() && d.is_boolean())
                            || (v.is_number() && d.is_number())
                            || (d.is_string() && v.as_str().is_some_and(|s| s.len() <= 4096))
                    })
                })
        })
    }
    fn valid(&self) -> bool {
        self.version > 0
            && self.defaults.len() <= 64
            && self.defaults.keys().all(|k| key(k, true))
            && self.accepts(&serde_json::json!(self.defaults))
    }
}
fn key(v: &str, dots: bool) -> bool {
    (1..=64).contains(&v.len())
        && v.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || i > 0 && (matches!(b, b'_' | b'-') || dots && b == b'.')
        })
}
pub fn qualified(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(o, k)| key(o, false) && key(k, true))
}
pub(crate) fn validate(m: &GuestManifest) -> Result<(), String> {
    use Spec::*;
    if m.contributions.is_empty() {
        return Ok(());
    }
    if m.contributions.len() > 64
        || (m.version.is_none() && !m.contributions.iter().all(|d|matches!(&d.spec,
            Spec::Entry{target,surface:Surface::Panel|Surface::Tab|Surface::View,permissions,requires,..}
              if matches!(target.as_str(),"acheflow:live"|"acheflow:relay") && permissions.is_empty() && requires.is_empty()
        )))
        || matches!(m.id.as_str(), "acheflow" | "ui")
        || m.execution_side != ExecutionSide::Server
    {
        return Err("expected versioned server logic contributions".into());
    }
    let mut defs = BTreeMap::new();
    for d in &m.contributions {
        if d.schema_version != 1
            || !qualified(&d.id)
            || d.id.split_once(':').unwrap().0 != m.id
            || m.entries.iter().any(|e| e.id == d.id)
            || m.settings
                .iter()
                .any(|s| s.id == d.id || s.id == d.id.split_once(':').unwrap().1)
            || m.descriptors
                .iter()
                .any(|e| e.id == d.id.split_once(':').unwrap().1)
            || m.source_types
                .iter()
                .any(|e| e.id == d.id.split_once(':').unwrap().1)
            || defs.insert(&d.id, &d.spec).is_some()
        {
            return Err(format!("{}: invalid owner, duplicate ID or schema", d.id));
        }
    }
    let target = |id: &String| {
        qualified(id)
            && (matches!(id.as_str(), "acheflow:live" | "acheflow:relay")
                || matches!(defs.get(id), Some(ProjectType { .. }))
                || id.split_once(':').is_some_and(|(owner, _)| {
                    owner != m.id
                        && owner != "acheflow"
                        && m.dependencies
                            .requires
                            .values()
                            .any(|r| r.target.package.as_deref() == Some(owner))
                }))
    };
    let service = |id: &String| {
        qualified(id)
            && (id.starts_with("acheflow:") || matches!(defs.get(id), Some(Capability { .. })))
    };
    for d in &m.contributions {
        let valid = match &d.spec {
            ProjectType { settings, data, required, optional, operations } => {
                settings.valid() && data.valid() && required.is_disjoint(optional)
                && required.iter().chain(optional).all(service)
                && operations.iter().all(|op| matches!(defs.get(op),Some(Entry{surface:Surface::Action,target,..}) if target==&d.id))
            }
            Permission {..} => true,
            Role {name,scope,grants} => {
                !name.trim().is_empty() && name.len()<=64 && !name.chars().any(char::is_control)
                && grants.iter().all(|p| matches!(defs.get(p),Some(Permission{scope:s}) if s==scope))
            }
            Capability {requires} => requires.iter().all(service),
            Settings {target:t,schema} => target(t) && schema.valid(),
            Entry {target:t,surface,entry,permissions,requires} => {
                target(t) && requires.iter().all(service)
                && permissions.iter().all(|p| matches!(defs.get(p),Some(Permission{..})))
                && m.entries.iter().any(|e| &e.id==entry && match surface {
                    Surface::Action => matches!(e.point,Point::Command|Point::Action),
                    _=>e.view()
                })
            }
        };
        if !valid {
            return Err(format!("{}: invalid spec, schema or typed reference", d.id));
        }
    }
    Ok(())
}
