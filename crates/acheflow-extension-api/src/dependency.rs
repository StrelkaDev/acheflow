//! One immutable catalog per execution host and project (or personal device).
//! Only the caller supplies active IDs. A match never enables a package.
use crate::{integration::GuestManifest, parts::ExecutionHost};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Contract {
    pub exports: BTreeMap<String, Export>,
    pub requires: BTreeMap<String, Requirement>,
    pub conflicts: Vec<Target>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub version: String,
    #[serde(default)]
    pub callers: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub target: Target,
    #[serde(default)]
    pub optional: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub release: Option<String>,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub api: Option<String>,
}
fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}
fn matches(range: Option<&str>, version: Option<&str>) -> bool {
    range.is_none_or(|r| {
        VersionReq::parse(r).is_ok_and(|req| {
            version
                .and_then(|v| Version::parse(v).ok())
                .is_some_and(|v| req.matches(&v))
        })
    })
}
impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(id) = &self.package {
            write!(f, "{id}")?;
        }
        if let Some(range) = &self.release {
            write!(f, " {range}")?;
        }
        if let Some(cap) = &self.capability {
            write!(f, " {cap} API {}", self.api.as_deref().unwrap_or("*"))?;
        }
        Ok(())
    }
}
impl Target {
    fn accepts(&self, m: &GuestManifest) -> bool {
        self.package.as_ref().is_none_or(|id| id == &m.id)
            && matches(self.release.as_deref(), m.version.as_deref())
            && self.capability.as_ref().is_none_or(|c| {
                m.dependencies
                    .exports
                    .get(c)
                    .is_some_and(|e| matches(self.api.as_deref(), Some(&e.version)))
            })
    }
}
impl Contract {
    pub fn empty(&self) -> bool {
        self == &Self::default()
    }
    pub(crate) fn validate(&self, m: &GuestManifest) -> Result<(), String> {
        if self.empty() {
            return Ok(());
        }
        if m.version.is_none()
            || self.exports.len() + self.requires.len() + self.conflicts.len() > 32
            || self.exports.iter().any(|(id, e)| {
                !name(id)
                    || e.version.len() > 128
                    || Version::parse(&e.version).is_err()
                    || e.callers.len() > 32
                    || e.callers.iter().any(|s| !name(s))
            })
            || self.requires.keys().any(|s| !name(s))
        {
            return Err("invalid or unversioned dependency contract".into());
        }
        for t in self
            .requires
            .values()
            .map(|r| &r.target)
            .chain(&self.conflicts)
        {
            if t.package.is_none() && t.capability.is_none()
                || t.api.is_some() != t.capability.is_some()
                || t.package.iter().chain(&t.capability).any(|s| !name(s))
                || t.release
                    .iter()
                    .chain(&t.api)
                    .any(|s| s.len() > 128 || VersionReq::parse(s).is_err())
            {
                return Err("invalid dependency target or SemVer requirement".into());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub provider: String,
    pub release: String,
    pub capability: Option<String>,
    pub api: Option<String>,
    pub host: ExecutionHost,
}
pub type Locks = BTreeMap<String, Binding>;
#[derive(Clone, Default, Debug)]
pub struct Plan {
    pub order: Vec<String>,
    pub edges: BTreeMap<String, Locks>,
    pub degraded: BTreeMap<(String, String), String>,
}
pub struct Catalog<'a> {
    pub host: ExecutionHost,
    pub installed: BTreeMap<String, &'a GuestManifest>,
    pub active: BTreeSet<String>,
    pub locks: BTreeMap<String, Locks>,
}
impl Catalog<'_> {
    pub fn resolve(&self, id: &str) -> Result<Plan, String> {
        let mut plan = Plan::default();
        let mut budget = 4096;
        self.visit(id, &mut vec![], &mut plan, &mut budget)?;
        let mut done = BTreeSet::new();
        while let Some(node) = plan.order.iter().find(|n| !done.contains(*n)).cloned() {
            done.insert(node.clone());
            for (feature, r) in &self.installed[&node].dependencies.requires {
                if r.optional {
                    let mut branch = plan.clone();
                    match self.bind(
                        &node,
                        feature,
                        r,
                        &mut [node.clone()],
                        &mut branch,
                        &mut budget,
                    ) {
                        Ok(()) => plan = branch,
                        Err(e) => {
                            plan.degraded.insert((node.clone(), feature.clone()), e);
                        }
                    }
                }
            }
        }
        Ok(plan)
    }
    fn visit(
        &self,
        id: &str,
        path: &mut Vec<String>,
        plan: &mut Plan,
        budget: &mut usize,
    ) -> Result<(), String> {
        if path.iter().any(|s| s == id) {
            return Err(format!("cycle {} -> {id}", path.join(" -> ")));
        }
        if plan.order.iter().any(|s| s == id) {
            return Ok(());
        }
        let m = self
            .installed
            .get(id)
            .ok_or_else(|| format!("missing {id}"))?;
        m.require_host(self.host)?;
        if !self.active.contains(id) {
            return Err(format!("{id} inactive"));
        }
        for other in self.active.iter().filter_map(|s| self.installed.get(s)) {
            if m.dependencies.conflicts.iter().any(|t| t.accepts(other))
                || other.dependencies.conflicts.iter().any(|t| t.accepts(m))
            {
                return Err(format!("{id} conflicts with {}", other.id));
            }
        }
        path.push(id.into());
        for (feature, r) in &m.dependencies.requires {
            if !r.optional {
                self.bind(id, feature, r, path, plan, budget)?
            }
        }
        path.pop();
        plan.order.push(id.into());
        Ok(())
    }
    fn bind(
        &self,
        id: &str,
        feature: &str,
        r: &Requirement,
        path: &mut [String],
        plan: &mut Plan,
        budget: &mut usize,
    ) -> Result<(), String> {
        let pin = self.locks.get(id).and_then(|l| l.get(feature));
        let mut viable = vec![];
        let mut reasons = vec![];
        for (key, m) in &self.installed {
            let export = r
                .target
                .capability
                .as_ref()
                .and_then(|c| m.dependencies.exports.get(c));
            let binding = Binding {
                provider: key.clone(),
                release: m.version.clone().unwrap_or_default(),
                capability: r.target.capability.clone(),
                api: export.map(|e| e.version.clone()),
                host: self.host,
            };
            if !r.target.accepts(m)
                || binding.release.is_empty()
                || pin.is_some_and(|p| p != &binding)
                || !self.active.contains(key)
            {
                reasons.push(format!(
                    "{key}@{} api {:?} active={}",
                    binding.release,
                    binding.api,
                    self.active.contains(key)
                ));
                continue;
            }
            *budget = budget.checked_sub(1).ok_or("dependency search limit")?;
            let mut branch = plan.clone();
            match self.visit(key, &mut path.to_vec(), &mut branch, budget) {
                Err(e) => reasons.push(e),
                Ok(()) => {
                    branch
                        .edges
                        .entry(id.into())
                        .or_default()
                        .insert(feature.into(), binding);
                    // Optional edges may point back into an already solved required graph.
                    if let Err(e) = branch.sort() {
                        reasons.push(e);
                        continue;
                    }
                    viable.push((key, branch))
                }
            }
        }
        if viable.len() == 1 {
            *plan = viable.pop().unwrap().1;
            return Ok(());
        }
        let choices = viable.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>();
        Err(format!(
            "{:?} {id}.{feature} requires {}, locked {pin:?}, viable {choices:?}: {}",
            self.host,
            r.target,
            reasons.join(", ").chars().take(2048).collect::<String>()
        ))
    }
}
impl Plan {
    fn sort(&mut self) -> Result<(), String> {
        let mut pending = std::mem::take(&mut self.order);
        while !pending.is_empty() {
            let Some(i) = pending.iter().position(|id| {
                self.edges
                    .get(id)
                    .into_iter()
                    .flatten()
                    .all(|(_, b)| self.order.contains(&b.provider))
            }) else {
                return Err(format!("cycle involving {pending:?}"));
            };
            self.order.push(pending.remove(i));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn manifest(id: &str, d: serde_json::Value) -> GuestManifest {
        let m:GuestManifest=serde_json::from_value(json!({"id":id,"version":"1.0.0","name":id,"api_version":2,"module":"test.wasm","dependencies":d})).unwrap();
        m.validate().unwrap();
        m
    }
    fn catalog(ms: &[GuestManifest]) -> Catalog<'_> {
        Catalog {
            host: ExecutionHost::Server,
            installed: ms.iter().map(|m| (m.id.clone(), m)).collect(),
            active: ms.iter().map(|m| m.id.clone()).collect(),
            locks: Default::default(),
        }
    }
    #[test]
    fn alternatives_transitive_cycles_optional_and_pins() {
        let mut ms = [
            manifest(
                "root",
                json!({"requires":{"read":{"target":{"capability":"index","api":"^2","release":">=1.0.0"}},"extra":{"target":{"package":"absent"},"optional":true}}}),
            ),
            manifest(
                "bad",
                json!({"exports":{"index":{"version":"2.2.0"}},"requires":{"back":{"target":{"package":"root"}}}}),
            ),
            manifest(
                "good",
                json!({"exports":{"index":{"version":"2.0.0"}},"requires":{"db":{"target":{"package":"base"}}}}),
            ),
            manifest("base", json!({})),
        ];
        let p = catalog(&ms).resolve("root").unwrap();
        assert_eq!(p.order, ["base", "good", "root"]);
        assert_eq!(p.degraded.len(), 1);
        ms[1].dependencies.requires.clear();
        let mut c = catalog(&ms);
        assert!(c.resolve("root").unwrap_err().contains("bad"));
        c.locks = p.edges;
        assert_eq!(c.resolve("root").unwrap().order, p.order);
        c.active.remove("good");
        assert!(c.resolve("root").is_err());
        c.active.insert("good".into());
        c.host = ExecutionHost::Client;
        assert!(c.resolve("root").is_err());
        ms[2]
            .dependencies
            .conflicts
            .push(serde_json::from_value(json!({"package":"root"})).unwrap());
        assert!(
            catalog(&ms)
                .resolve("root")
                .unwrap_err()
                .contains("conflicts")
        );
    }
    #[test]
    fn minimum_and_cycle_diagnostics() {
        let mut ms = [
            manifest(
                "a",
                json!({"requires":{"x":{"target":{"package":"b","release":">=1.1"}}}}),
            ),
            manifest("b", json!({"requires":{"y":{"target":{"package":"a"}}}})),
        ];
        let e = catalog(&ms).resolve("a").unwrap_err();
        assert!(e.contains(">=1.1") && e.contains("b@1.0.0"));
        ms[1].version = Some("1.1.0".into());
        assert!(
            catalog(&ms)
                .resolve("a")
                .unwrap_err()
                .contains("a -> b -> a")
        );
    }
}
