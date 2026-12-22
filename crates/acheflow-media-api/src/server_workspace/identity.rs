use crate::workspace::valid_workspace_id;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct WorkspaceId(String);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ProjectId(String);

impl TryFrom<String> for WorkspaceId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if !valid_workspace_id(&id) {
            return Err("Invalid workspace identity");
        }
        Ok(Self(id))
    }
}

impl WorkspaceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for ProjectId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<String> for ProjectId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.len() != 64
            || !id
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        {
            return Err("Invalid project identity");
        }
        Ok(Self(id))
    }
}

impl ProjectId {
    pub fn new() -> Self {
        Self(crate::workspace::new_token())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_project_identity_and_strict_deserialization() {
        let project = ProjectId::new();
        assert_ne!(project, ProjectId::new());
        let json = serde_json::to_string(&project).unwrap();
        assert_eq!(serde_json::from_str::<ProjectId>(&json).unwrap(), project);
        for invalid in ["", "bad/id", &"x".repeat(129)] {
            let json = serde_json::to_string(invalid).unwrap();
            assert!(serde_json::from_str::<WorkspaceId>(&json).is_err());
            assert!(serde_json::from_str::<ProjectId>(&json).is_err());
        }
    }
}
