use acheflow_extension_api::discovery::Descriptor;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
/// Host-mediated event and action service, independent of guest package releases.
pub const ROUTE_API: &str = "1.0.0";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub version: u32,
    pub workspace_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_api: Option<String>,
    pub host_id: String,
    pub instance_id: String,
    pub extension_id: String,
    pub generation: String,
    pub expires_at_ms: u64,
    pub operations: Vec<Descriptor>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Directory {
    pub version: u32,
    pub workspace_id: String,
    pub instances: Vec<Instance>,
}

impl Instance {
    pub fn compatible(&self, endpoint: &crate::routes::Endpoint) -> bool {
        use semver::{Version, VersionReq};
        let accepts = |range: &str, offered: Option<&str>| {
            range.len() <= 128
                && VersionReq::parse(range).is_ok_and(|r| {
                    offered.is_some_and(|s| {
                        s.len() <= 128 && Version::parse(s).is_ok_and(|v| r.matches(&v))
                    })
                })
        };
        accepts("^1", self.route_api.as_deref())
            && endpoint
                .api
                .as_deref()
                .is_none_or(|r| accepts(r, self.route_api.as_deref()))
            && endpoint
                .release
                .as_deref()
                .is_none_or(|r| accepts(r, self.version.as_deref()))
    }
}

impl Directory {
    /// Resolve a selection only against the latest snapshot.
    pub fn resolve(
        &self,
        host: &str,
        instance: &str,
        generation: &str,
        operation: &Descriptor,
        now: u64,
    ) -> Option<&Instance> {
        if self.version != VERSION {
            return None;
        }
        self.instances.iter().find(|i| {
            i.host_id == host
                && i.instance_id == instance
                && i.generation == generation
                && i.expires_at_ms > now
                && i.operations.contains(operation)
        })
    }
}

#[test]
fn linked_route_requires_compatible_release_api_generation_and_schema() {
    use crate::routes::Endpoint;
    let mut instance:Instance=serde_json::from_value(serde_json::json!({
        "version":"2.4.0","route_api":"1.2.0","host_id":"server","instance_id":"provider.sample",
        "extension_id":"sample","generation":"live","expires_at_ms":42,
        "operations":[{"kind":"event","id":"chat.message","capability":"chat.read","schema_version":1}]
    })).unwrap();
    let mut e = Endpoint {
        host_id: instance.host_id.clone(),
        instance_id: instance.instance_id.clone(),
        generation: instance.generation.clone(),
        operation: instance.operations[0].clone(),
        release: Some("^2.3".into()),
        api: Some(">=1.1, <2".into()),
    };
    assert!(instance.compatible(&e));
    instance.version = None;
    assert!(!instance.compatible(&e));
    instance.version = Some("3.0.0".into());
    assert!(!instance.compatible(&e));
    e.release = None;
    instance.route_api = Some("2.0.0".into());
    assert!(!instance.compatible(&e));
    instance.route_api = Some("1.0.0".into());
    assert!(!instance.compatible(&e));
    let d = Directory {
        version: VERSION,
        workspace_id: "studio".into(),
        instances: vec![instance],
    };
    assert!(
        d.resolve("server", "provider.sample", "old", &e.operation, 1)
            .is_none()
    );
    assert!(
        d.resolve("server", "provider.sample", "live", &e.operation, 42)
            .is_none()
    );
    e.operation.schema_version = 2;
    assert!(
        d.resolve("server", "provider.sample", "live", &e.operation, 1)
            .is_none()
    );
}
