// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::providers::media::MediaKind;

pub type Fields = BTreeMap<&'static str, Value>;

#[derive(Serialize)]
struct Lookup<'a> {
    schema_version: u32,
    media_type: MediaKind,
    query: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_id: Option<&'a str>,
    fields: Fields,
    field_sources: BTreeMap<&'static str, &'static str>,
    sources: Vec<Source>,
}

#[derive(Clone, Serialize)]
pub struct Source {
    pub provider: &'static str,
    pub url: String,
    pub status: &'static str,
    pub note: Option<String>,
    pub fields: Fields,
    pub data: Value,
}

pub fn make_lookup(
    media_type: MediaKind,
    query: &str,
    work_id: Option<&str>,
    sources: Vec<Source>,
) -> Result<LookupResponse, String> {
    let mut fields = Fields::new();
    let mut field_sources = BTreeMap::new();
    for source in &sources {
        for (&key, value) in &source.fields {
            fields.entry(key).or_insert_with(|| value.clone());
            field_sources.entry(key).or_insert(source.provider);
        }
    }

    encode(Lookup {
        schema_version: 2,
        media_type,
        query,
        work_id,
        fields,
        field_sources,
        sources,
    })
    .map(|record| LookupResponse { record })
}

pub(crate) fn encode(value: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(encode_error)
}

fn encode_error(error: serde_json::Error) -> String {
    error.to_string()
}

#[derive(Deserialize, Serialize)]
pub struct LookupResponse {
    pub record: Value,
}
impl LookupResponse {
    pub fn has_fields(&self) -> bool {
        self.record["fields"]
            .as_object()
            .is_some_and(|obj| !obj.is_empty())
    }
}
