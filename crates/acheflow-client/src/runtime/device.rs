//! Session-only local capability. No wire representation or server-side constructor.
use super::*;
use acheflow_extension_api::parts::ExecutionHost;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
pub struct PulseCounter(AtomicU64);
impl PulseCounter {
    pub fn observed(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Pulse {
    #[serde(rename = "type")]
    kind: String,
    request_id: String,
    name: String,
    args: Arguments,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    count: u8,
}

impl ProviderRuntime {
    /// Keeping the returned handle alive grants this one connection permission.
    /// Dropping it withdraws consent, even with commands already in flight.
    pub fn allow_local_pulse(&mut self) -> Result<Arc<PulseCounter>, String> {
        if self.host != ExecutionHost::Client
            || !self
                .manifest
                .capabilities
                .iter()
                .any(|c| c == "device_action")
            || !self
                .identity
                .connection
                .capabilities
                .contains(&Capability::InteractionTrigger)
            || self.identity.connection.channel_id != "pulse"
        {
            return Err("This connection cannot run local cues.".into());
        }
        let counter = Arc::new(PulseCounter::default());
        self.pulse = Arc::downgrade(&counter);
        Ok(counter)
    }
    pub(super) fn apply_pulse(
        &self,
        claim: &ClaimedInstruction,
        output: &[Value],
        elapsed: std::time::Duration,
        remaining: std::time::Duration,
    ) -> ExecutionOutcome {
        let i = &claim.instruction;
        let [effect] = output else {
            return ExecutionOutcome::Rejected;
        };
        let Ok(effect) = serde_json::from_value::<Pulse>(effect.clone()) else {
            return ExecutionOutcome::Rejected;
        };
        let Some(counter) = Weak::upgrade(&self.pulse) else {
            return ExecutionOutcome::Rejected;
        };
        if elapsed >= remaining
            || effect.kind != "device_action"
            || effect.request_id != i.id
            || effect.name != "pulse"
            || effect.args.count != 1
            || !matches!(&i.action,ClientAction::TriggerInteraction{id} if id==&format!("{}:pulse",self.manifest.id))
        {
            return ExecutionOutcome::Rejected;
        }
        counter.0.fetch_add(1, Ordering::Release);
        ExecutionOutcome::Sent
    }
}
