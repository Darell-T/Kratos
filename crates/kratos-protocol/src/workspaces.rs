use serde::de::{Deserializer, Error};
use serde::{Deserialize, Serialize};

use crate::{RequiredText, Timestamp};

string_id! {
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    WorkspaceId
}

impl<'de> Deserialize<'de> for WorkspaceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        if id.is_empty() {
            return Err(D::Error::custom("must not be empty"));
        }
        Ok(WorkspaceId(id))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub path: String,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWorkspace {
    pub name: RequiredText,
    pub path: RequiredText,
}
