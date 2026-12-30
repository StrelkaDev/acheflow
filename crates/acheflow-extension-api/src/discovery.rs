//! Public operation schemas. No guest settings or credentials cross this boundary.
use crate::{client_execution::Capability, integration::GuestManifest};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Event,
    Action,
    State,
    Source,
    Panel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub kind: Kind,
    pub id: String,
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<Capability>,
}

pub fn validate(items: &[Descriptor]) -> Result<(), String> {
    let mut keys = std::collections::BTreeSet::new();
    if items.len() > 64
        || items.iter().any(|d| {
            d.schema_version == 0
                || d.id.is_empty()
                || d.id.len() > 96
                || !d
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                || !keys.insert((d.kind, &d.id))
                || (d.kind == Kind::Action
                    && serde_json::from_value::<Capability>(d.id.clone().into()).ok()
                        != d.capability)
                || !matches!(
                    (d.kind, d.capability),
                    (
                        Kind::Event,
                        Some(Capability::ChatRead | Capability::AudienceRead)
                    ) | (
                        Kind::Action,
                        Some(
                            Capability::ChatSend
                                | Capability::ChatDelete
                                | Capability::UserTimeout
                                | Capability::InteractionTrigger
                        )
                    ) | (Kind::State | Kind::Source | Kind::Panel, None)
                )
        })
    {
        return Err("invalid or duplicate extension descriptor".into());
    }
    Ok(())
}

pub(crate) fn validate_part(m: &GuestManifest) -> Result<(), String> {
    validate(&m.descriptors)?;
    for d in &m.descriptors {
        let has = |s: &str| m.capabilities.iter().any(|v| v == s);
        let valid = match d.kind {
            Kind::Event if d.id == "reward.redeemed" => {
                d.capability == Some(Capability::ChatRead) && has("reward")
            }
            Kind::Event => has(if d.capability == Some(Capability::ChatRead) {
                "chat"
            } else {
                "audience"
            }),
            Kind::Action => {
                m.subscriptions.contains(&d.id)
                    && m.supported_actions
                        .as_ref()
                        .is_some_and(|a| a.contains(&d.id))
            }
            Kind::Source => has("source") && m.source_types.iter().any(|s| s.id == d.id),
            Kind::Panel => has("panel"),
            Kind::State => has("status"),
        };
        if !valid {
            return Err(format!("undeclared extension operation {}", d.id));
        }
    }
    Ok(())
}

#[test]
fn descriptors_are_scoped_bounded_and_checked_against_the_part() {
    use crate::parts::ExecutionHost;
    for text in [
        include_str!("../../../extensions/twitch/manifest.json"),
        include_str!("../../../extensions/youtube/manifest.json"),
        include_str!("../../../extensions/vklive/manifest.json"),
    ] {
        let package: GuestManifest = serde_json::from_str(text).unwrap();
        let mut m = package.select_part(ExecutionHost::Server).unwrap().unwrap();
        assert!(
            package
                .select_part(ExecutionHost::Client)
                .unwrap()
                .unwrap()
                .descriptors
                .is_empty()
        );
        assert!(m.descriptors.iter().any(|d| d.kind == Kind::Action));
        let mut invalid = m.descriptors.clone();
        invalid[0].schema_version = 0;
        assert!(validate(&invalid).is_err());
        assert!(validate(&[m.descriptors.clone(), m.descriptors.clone()].concat()).is_err());
        m.subscriptions.clear();
        assert!(validate_part(&m).is_err());
    }
}
