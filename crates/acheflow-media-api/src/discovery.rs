use acheflow_extension_api::discovery::Descriptor;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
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
