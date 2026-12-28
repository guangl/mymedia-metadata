//! Cross-source identity resolution and completion of unlocked catalogue fields.
#[cfg(any(test, feature = "models"))]
use crate::{Catalog, ai};
use crate::{
    api::Endpoint,
    mymedia::metadata::v1::{
        LookupRequest, LookupResponse, ResolveRequest, ResolveResponse, ValidateRequest,
        ValidateResponse,
    },
    providers::media::MediaProvider,
    reuse,
    source::Candidate,
};
use buffa::Message;
#[cfg(any(test, feature = "models"))]
use connectrpc::ConnectError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize, Clone)]
pub enum Choice {
    Match(MediaProvider, String),
    Search(String),
}

#[cfg(any(test, feature = "models"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidates {
    title: String,
    year: String,
    sources: Vec<(String, Vec<Candidate>)>,
}

impl Endpoint {
    pub async fn matching_configured(&self) -> bool {
        self.post::<ValidateResponse>(
            "Validate",
            &ValidateRequest {
                check_matching: true,
                ..Default::default()
            },
        )
        .await
        .is_ok_and(|reply| reply.matching_configured)
    }

    pub async fn resolve_candidates(
        &self,
        library: &str,
        title: &str,
        year: &str,
        movie: bool,
        sources: Vec<(&str, Vec<Candidate>)>,
    ) -> Option<Choice> {
        let request = ResolveRequest {
            kind: if movie { "movie" } else { "tv" }.into(),
            cache_scope: reuse::digest(&[&self.scope(), library.as_bytes()])
                .to_hex()
                .to_string(),
            candidates_json: Some(json!({"title":title,"year":year,"sources":sources}).to_string()),
            ..Default::default()
        };
        let reply: ResolveResponse = self.post("Resolve", &request).await.ok()?;
        serde_json::from_str(&reply.result_json).ok()
    }

    pub fn lookup_fields(
        &self,
        library: &str,
        evidence: Value,
        missing: &[&str],
        language: &str,
    ) -> FieldLookup<'_> {
        let request = LookupRequest {
            language: language.into(),
            evidence_json: Some(evidence.to_string()),
            missing: missing.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        };
        let key = reuse::digest(&[
            b"metadata-fields-v1",
            &self.scope(),
            library.as_bytes(),
            &request.encode_to_vec(),
        ]);
        FieldLookup {
            endpoint: self,
            request,
            key,
        }
    }
}

pub struct FieldLookup<'a> {
    endpoint: &'a Endpoint,
    request: LookupRequest,
    key: blake3::Hash,
}
impl FieldLookup<'_> {
    pub fn key(&self) -> blake3::Hash {
        self.key
    }
    pub async fn execute(self) -> Option<Value> {
        let reply: LookupResponse = self.endpoint.post("Lookup", &self.request).await.ok()?;
        serde_json::from_str(&reply.fields_json)
            .ok()
            .filter(Value::is_object)
    }
}

#[cfg(any(test, feature = "models"))]
impl Catalog {
    pub fn matching_configured(&self) -> bool {
        ai::Ai::from_environment().is_some()
    }

    pub(crate) async fn resolve_candidates(
        &self,
        data: &str,
        request: &ResolveRequest,
    ) -> crate::source::Result<Value> {
        let invalid = || ConnectError::invalid_argument("作品候选信息无效");
        let mut candidates: Candidates = serde_json::from_str(data).map_err(|_| invalid())?;
        if !matches!(request.kind.as_str(), "movie" | "tv")
            || candidates.title.contains(['/', '\\'])
        {
            return Err(invalid());
        }
        let groups = candidates
            .sources
            .iter_mut()
            .map(|(name, hits)| (name.as_str(), std::mem::take(hits)))
            .collect();
        Ok(json!(
            ai::suggest(
                &self.client,
                &request.cache_scope,
                &candidates.title,
                &candidates.year,
                request.kind == "movie",
                groups
            )
            .await
        ))
    }

    pub(crate) async fn lookup_fields(
        &self,
        data: &str,
        request: &LookupRequest,
    ) -> crate::source::Result<Value> {
        let invalid = || ConnectError::invalid_argument("作品字段信息无效");
        let evidence: Value = serde_json::from_str(data).map_err(|_| invalid())?;
        if !evidence.is_object() || request.missing.is_empty() {
            return Err(invalid());
        }
        let keys: Vec<_> = request.missing.iter().map(String::as_str).collect();
        let fields = match ai::Completion::prepare(evidence, &keys, &request.language) {
            Some(job) => job.execute(&self.client).await,
            None => None,
        };
        Ok(json!(fields))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/providers/resolution/tests.rs"]
mod tests;
