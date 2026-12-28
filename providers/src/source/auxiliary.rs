//! Cacheable supplementary records. Requests carry identities and season numbers
//! only. Provider payloads and credentials stay on the service.
use super::{Result, Source, fail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Auxiliary {
    Collection {
        id: String,
        movie: String,
    },
    Relations {
        id: String,
    },
    Schedule {
        id: String,
        season: u64,
        seasons: Vec<u64>,
    },
}

impl Source {
    pub(super) async fn auxiliary(&self, op: Auxiliary) -> Result<Value> {
        match op {
            Auxiliary::Collection { id, movie } => {
                serde_json::to_value(self.fetch_collection(&id, &movie).await?)
                    .ok()
                    .ok_or_else(fail)
            }
            Auxiliary::Relations { id } => self.fetch_relations(&id).await,
            Auxiliary::Schedule {
                id,
                season,
                seasons,
            } => self
                .fetch_schedule(&id, season, &seasons)
                .await
                .map(Value::Array),
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/source/auxiliary/tests.rs"]
mod tests;
