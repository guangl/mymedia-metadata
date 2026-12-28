//! Public metadata without a scanner, media library, persistence or background worker.
use super::{Collected, Host, Job, Links, Sidecar, chapters::Fact, policy, translation, workflow};
use crate::{
    api::Endpoint,
    resolution::Choice,
    source::{Candidate, Executor, Fetch, Response, Result, Source},
};
use connectrpc::ConnectError;
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};

/// Direct reads use the provider credentials from the environment. A remote
/// endpoint can be supplied instead. AI resolution requires explicit opt-in.
pub struct Client {
    /// Additional attempts per transient GET. Zero disables immediate retries.
    pub retries: u8,
    pub endpoint: Option<Endpoint>,
    pub resolve_missing: bool,
    pub links: Links,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            endpoint: None,
            resolve_missing: false,
            links: Links::default(),
            retries: 1,
        }
    }
}

struct Direct(u8);
impl Executor for Direct {
    fn read_retries(&self) -> Option<u8> {
        Some(self.0)
    }
    fn execute<'a>(&'a self, job: Fetch<'a>) -> Response<'a> {
        job.run()
    }
}

impl Job {
    /// No local path is needed. Set year, season, episode, or a known provider
    /// and external_id before calling Client::lookup.
    pub fn new(kind: &str, title: &str, language: &str) -> Self {
        Self {
            kind: kind.into(),
            series: title.into(),
            language: language.into(),
            provider: "auto".into(),
            external_id: String::new(),
            year: String::new(),
            season: String::new(),
            episode: String::new(),
            library_id: String::new(),
            queued_ms: 0,
            claimed: Instant::now(),
            path: String::new(),
            root: String::new(),
            identification: None,
            fields: json!({}),
            locked: Vec::new(),
            public_translation: true,
            automatic: true,
            force_refresh: false,
            days: 0,
        }
    }
}

impl Client {
    /// Returns the resolved provider, identifier and merged record. Ambiguity
    /// is distinct from a request failure. Never submit a private lookup.
    pub async fn lookup(&self, mut job: Job) -> Result<Option<Collected>> {
        if !matches!(
            job.kind.as_str(),
            "movie" | "series" | "anime" | "documentary"
        ) || !matches!(
            job.provider.as_str(),
            "auto" | "tmdb" | "bangumi" | "tvmaze" | "wikidata"
        ) || !job.fields.is_object()
            || job.language.trim().is_empty()
            || (job.series.trim().is_empty() && job.external_id.is_empty())
            || (!job.external_id.is_empty()
                && (job.provider == "auto"
                    || !crate::fields::valid_id(&job.provider, &job.external_id)))
        {
            return Err(ConnectError::invalid_argument("请核对作品、来源和语言"));
        }
        job.configure("auto", false);
        job.claimed = Instant::now();
        let Some((provider, id, evidence)) =
            workflow::acquire(self, &mut job, &mut Vec::new()).await?
        else {
            return Ok(None);
        };
        if id.is_empty() {
            return Err(ConnectError::failed_precondition("未配置可用的元数据来源"));
        }
        let verified = policy::verified_titles(&job, &evidence);
        policy::save_title_evidence(&mut job.fields, verified);
        translation::summary_sources(&mut job.fields, &evidence, &job.locked);
        Ok(Some((provider, id, job.fields)))
    }
}

impl Host for Client {
    fn source(&self, name: &str, language: &str, kind: String) -> Result<Source> {
        Ok(self.attach(Source::managed(
            name,
            language,
            kind,
            self.endpoint.clone(),
        )?))
    }
    fn attach(&self, source: Source) -> Source {
        source.with_executor(Arc::new(Direct(self.retries)), Ok(self.endpoint.clone()))
    }
    fn links(&self) -> &Links {
        &self.links
    }
    fn ai_enabled(&self, _: &str) -> bool {
        self.resolve_missing && self.endpoint.is_some()
    }
    async fn suggest(
        &self,
        job: &Job,
        movie: bool,
        sources: Vec<(&str, Vec<Candidate>)>,
    ) -> Option<Choice> {
        self.endpoint
            .as_ref()?
            .resolve_candidates(&job.library_id, &job.series, &job.year, movie, sources)
            .await
    }
    async fn complete_fields(&self, job: &Job, evidence: Value, missing: &[&str]) -> Option<Value> {
        self.endpoint
            .as_ref()?
            .lookup_fields(&job.library_id, evidence, missing, &job.language)
            .execute()
            .await
    }
    async fn import_cover(&self, _: &str) -> Option<String> {
        None
    }
    async fn sidecar(&self, _: &str) -> Sidecar {
        Sidecar::Missing
    }
    async fn reverse(&self, _: i32, _: i32, _: i32) -> Result<Vec<[u32; 2]>> {
        Ok(vec![])
    }
    async fn chapters(&self, _: &Job, _: i32, _: i32, _: i32) -> Result<Vec<Fact>> {
        Ok(vec![])
    }
    async fn air_dates(&self, _: &str, _: i32, _: u32) -> Result<Vec<String>> {
        Ok(vec![])
    }
    async fn prepared(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Value> {
        None
    }
    async fn private_movie(&self, _: &str, _: &Value, _: &str) -> Result<Option<Collected>> {
        Err(ConnectError::invalid_argument("请使用私密来源接口"))
    }
    async fn relations(&self, _: &Source, _: &str) -> Result<()> {
        Ok(())
    }
    async fn collection(&self, _: &Source, _: &Value) -> Result<()> {
        Ok(())
    }
    async fn guide(&self, _: &Source, _: &str, _: &str, _: &str, _: &Value) -> Result<()> {
        Ok(())
    }
}
