use serde::Deserialize;

use crate::api::types::{LooseInt, LooseString};

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct UpdatesResponse {
    pub update: Vec<SchoologyUpdate>,
}

/// A single post from the Schoology updates API. Timestamps are unix seconds.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct SchoologyUpdate {
    pub id: LooseString,
    pub body: String,
    pub uid: LooseString,
    pub display_name: String,
    pub created: LooseInt,
    pub last_updated: LooseInt,
    pub likes: LooseInt,
    pub num_comments: LooseInt,
}
