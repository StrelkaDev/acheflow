use super::*;
use acheflow_media_api::access::Assignment;

// Only validated identifiers enter the log. Never serialize a request,
// credential, display name or an entire stored registration here.
fn assignment_keys(keys: &mut BTreeSet<String>, scope: &str, a: &Assignment) {
    for role in &a.roles {
        keys.insert(format!("{scope}/role/{role}"));
    }
    for p in &a.grants {
        keys.insert(format!("{scope}/grant/{}", p.id()));
    }
    for p in &a.denials {
        keys.insert(format!("{scope}/deny/{}", p.id()));
    }
}
impl Disk {
    fn audit_keys(&self, event: &AccessAudit) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        let id = &event.target;
        match event.action.as_str() {
            "user.create" | "user.update" | "user.remove" => {
                if let Some(user) = self.users.get(id) {
                    assignment_keys(&mut keys, "server", &user.server);
                    for (project, a) in &user.projects {
                        keys.insert(format!("{project}/member"));
                        assignment_keys(&mut keys, project.as_str(), a);
                    }
                }
            }
            "role.save" | "role.remove" => {
                if let Some(role) = self.roles.get(id) {
                    for p in &role.grants {
                        keys.insert(format!("grant/{}", p.id()));
                    }
                }
            }
            "device.limits" => {
                if let Some(d) = self.devices.iter().find(|d| d.device.id == *id) {
                    if let Ceiling::Only(set) = &d.device.limits.ceiling {
                        keys.insert("allowlist".into());
                        for p in set {
                            keys.insert(format!("allowlist/{}", p.id()));
                        }
                    }
                    for p in &d.device.limits.exclusions {
                        keys.insert(format!("exclude/{}", p.id()));
                    }
                }
            }
            _ => {}
        }
        keys
    }
    pub(super) fn audit_changes(&mut self, old: &Disk, actor: &Session, now: u64) {
        let Some(event) = self.audit.last().cloned() else {
            return;
        };
        let before = old.audit_keys(&event);
        let after = self.audit_keys(&event);
        for key in before.symmetric_difference(&after) {
            let action = if after.contains(key) {
                "access.add"
            } else {
                "access.remove"
            };
            self.audit(actor, now, action, &format!("{}/{key}", event.target));
        }
    }
}
