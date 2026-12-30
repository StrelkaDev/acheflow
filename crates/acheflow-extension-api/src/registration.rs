//! Package-owned domain operations. These never resolve to privileged host actions.
use crate::integration::{GuestManifest, valid_id, valid_provider_id};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Point {
    Section,
    Mode,
    Channel,
    Capability,
    Event,
    Command,
    Action,
    Permission,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub point: Point,
    pub label: String,
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

impl Entry {
    pub fn view(&self) -> bool {
        matches!(self.point, Point::Section | Point::Mode)
    }
    pub fn allowed(&self, config: &BTreeMap<String, String>) -> bool {
        self.point != Point::Permission
            && self
                .permission
                .as_ref()
                .is_none_or(|id| config.get(id).is_some_and(|s| s == "true"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    pub id: String,
    pub schema_version: u32,
    #[serde(default)]
    pub value: String,
}
impl From<&Entry> for Invocation {
    fn from(entry: &Entry) -> Self {
        Self {
            id: entry.id.clone(),
            schema_version: entry.schema_version,
            value: String::new(),
        }
    }
}

impl GuestManifest {
    pub(crate) fn validate_entries(&self) -> Result<(), String> {
        if self.entries.is_empty() {
            return Ok(());
        }
        if self.selected_host() == Some(crate::parts::ExecutionHost::Server)
            && self.execution_side == crate::integration::ExecutionSide::Client
        {
            return Err("server domain entries require a logic part".into());
        }
        if self.entries.len() > 64 || !valid_provider_id(&self.id) {
            return Err("invalid registration namespace or count".into());
        }
        let mut ids = BTreeSet::new();
        for entry in &self.entries {
            let Some((owner, key)) = entry.id.split_once(':') else {
                return Err("missing registration namespace".into());
            };
            if owner != self.id
                || !valid_id(key, 64)
                || key.contains(':')
                || !ids.insert(&entry.id)
                || entry.schema_version == 0
                || entry.label.trim().is_empty()
                || entry.label.len() > 128
                || entry.label.chars().any(char::is_control)
                || self.source_types.iter().any(|s| s.id == key)
                || self.descriptors.iter().any(|d| d.id == key)
                || self
                    .settings
                    .iter()
                    .any(|s| s.id == key || (s.id == entry.id && entry.point != Point::Permission))
            {
                return Err("invalid or conflicting extension entry".into());
            }
            if entry.point == Point::Permission
                && (entry.permission.is_some()
                    || entry.section.is_some()
                    || !self.settings.iter().any(|s| {
                        s.id == entry.id
                            && s.label == entry.label
                            && s.toggle
                            && !s.secret
                            && !s.hidden
                            && !s.live_options
                            && s.default_value.as_deref() == Some("false")
                            && s.max_length >= 5
                    }))
            {
                return Err("permission requires a visible default-off setting".into());
            }
            if entry.permission.as_ref().is_some_and(|p| {
                !self
                    .entries
                    .iter()
                    .any(|e| e.id == *p && e.point == Point::Permission)
            }) || entry.section.as_ref().is_some_and(|p| {
                entry.view()
                    || !self.entries.iter().any(|e| {
                        e.id == *p
                            && e.view()
                            && (e.permission.is_none() || e.permission == entry.permission)
                    })
            }) {
                return Err("invalid entry permission or section".into());
            }
        }
        Ok(())
    }

    pub fn entry_update(
        &self,
        effect: &serde_json::Value,
        config: &BTreeMap<String, String>,
    ) -> Result<Invocation, String> {
        let update =
            serde_json::from_value(effect["update"].clone()).map_err(|_| "invalid entry update")?;
        let entry = self.resolve_entry(&update, config)?;
        if !matches!(
            entry.point,
            Point::Channel | Point::Event | Point::Capability
        ) {
            return Err("invalid entry output".into());
        }
        Ok(update)
    }

    pub fn resolve_entry(
        &self,
        call: &Invocation,
        config: &BTreeMap<String, String>,
    ) -> Result<&Entry, String> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.id == call.id && e.schema_version == call.schema_version)
            .filter(|_| call.value.len() <= 4096)
            .ok_or("invalid_argument: unknown entry or schema")?;
        if !entry.allowed(config) {
            return Err("permission_denied: extension permission required".into());
        }
        Ok(entry)
    }
}

#[test]
fn package_versions_and_registration_namespaces_are_independent() {
    use crate::parts::ExecutionHost;
    let sample: GuestManifest =
        serde_json::from_str(include_str!("../../../extensions/sample/manifest.json")).unwrap();
    let other: GuestManifest =
        serde_json::from_str(include_str!("../../../extensions/cue/manifest.json")).unwrap();
    let before = other
        .select_part(ExecutionHost::Client)
        .unwrap()
        .unwrap()
        .version;
    assert!(before.is_some());
    let mut next = sample.clone();
    next.version = Some("2.7.1-beta.2+build".into());
    let mut part = next.select_part(ExecutionHost::Server).unwrap().unwrap();
    assert_eq!(next.version, part.version);
    assert_eq!(sample.api_version, part.api_version);
    assert_eq!(
        other
            .select_part(ExecutionHost::Client)
            .unwrap()
            .unwrap()
            .version,
        before
    );
    assert_eq!(
        sample.version,
        sample
            .select_part(ExecutionHost::Server)
            .unwrap()
            .unwrap()
            .version
    );
    next.version = None;
    assert!(
        next.select_part(ExecutionHost::Server)
            .unwrap()
            .unwrap()
            .version
            .is_none()
    );
    next.version = Some("1.2".into());
    assert!(next.validate().is_err());
    let first = part.entries[0].clone();
    part.entries.push(first);
    assert!(part.validate().is_err());
    part.entries.pop();
    part.entries[0].id = "acheflow:run".into();
    assert!(part.validate().is_err());
}
