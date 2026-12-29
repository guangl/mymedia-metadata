//! In-process refresh controller. Only the selected provider requests cross the wire.
use crate::{
    fields::valid_id,
    resolution::Choice,
    source::{Candidate, Result, Source},
};
use collection::collect;
pub use fallback::Related;
pub use mapping::Links;
pub use movie::{Preparation, preparation_key, prepare};
use regex::Regex;
use serde_json::Value;
use std::{
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

pub mod chapters;
pub mod client;
mod collection;
mod fallback;
mod mapping;
mod movie;
mod policy;
pub mod preview;
pub mod scan;
#[cfg(test)]
#[path = "../../../tests/unit/providers/refresh/tests.rs"]
mod tests;
pub mod translation;
pub mod workflow;

pub type Collected = (String, String, Value);
/// Files that cannot be safely read must not trigger a weaker identity match.
pub enum Sidecar {
    Missing,
    Unreadable,
    Xml(String),
}

/// Supplies local evidence and executes requests chosen by this module.
pub trait Host: Sync {
    fn related(
        &self,
        _job: &Job,
        _provider: &str,
        _id: &str,
    ) -> impl Future<Output = Related> + Send {
        std::future::ready(Related::default())
    }
    fn source(&self, name: &str, language: &str, kind: String) -> Result<Source>;
    fn attach(&self, source: Source) -> Source;
    fn import_cover(&self, url: &str) -> impl Future<Output = Option<String>> + Send;
    fn links(&self) -> &Links;
    fn ai_enabled(&self, library: &str) -> bool;
    fn sidecar(&self, path: &str) -> impl Future<Output = Sidecar> + Send;
    fn reverse(
        &self,
        show: i32,
        season: i32,
        episode: i32,
    ) -> impl Future<Output = Result<Vec<[u32; 2]>>> + Send;
    fn chapters(
        &self,
        job: &Job,
        show: i32,
        season: i32,
        depth: i32,
    ) -> impl Future<Output = Result<Vec<chapters::Fact>>> + Send;
    fn air_dates(
        &self,
        language: &str,
        show: i32,
        episode: u32,
    ) -> impl Future<Output = Result<Vec<String>>> + Send;
    fn prepared(
        &self,
        library: &str,
        language: &str,
        provider: &str,
        id: &str,
    ) -> impl Future<Output = Option<Value>> + Send;
    fn private_movie(
        &self,
        path: &str,
        fields: &Value,
        language: &str,
    ) -> impl Future<Output = Result<Option<Collected>>> + Send;
    fn suggest(
        &self,
        job: &Job,
        movie: bool,
        sources: Vec<(&str, Vec<Candidate>)>,
    ) -> impl Future<Output = Option<Choice>> + Send;
    fn complete_fields(
        &self,
        job: &Job,
        evidence: Value,
        missing: &[&str],
    ) -> impl Future<Output = Option<Value>> + Send;
    fn relations(&self, src: &Source, id: &str) -> impl Future<Output = Result<()>> + Send;
    fn collection(&self, src: &Source, fields: &Value) -> impl Future<Output = Result<()>> + Send;
    fn guide(
        &self,
        src: &Source,
        id: &str,
        season: &str,
        group: &str,
        fields: &Value,
    ) -> impl Future<Output = Result<()>> + Send;
}

pub fn kind(category: &str, season: &str, requested: &str) -> String {
    if matches!(requested, "movie" | "tv") {
        return requested.into();
    }
    if category == "movie" || category == "documentary" && season.is_empty() {
        "movie".into()
    } else {
        "tv".into()
    }
}

#[derive(serde::Deserialize)]
pub struct Job {
    pub library_id: String,
    queued_ms: u64,
    #[serde(skip, default = "Instant::now")]
    claimed: Instant,
    pub path: String,
    pub root: String,
    pub identification: Option<Value>,
    pub kind: String,
    pub language: String,
    pub series: String,
    pub year: String,
    pub season: String,
    pub episode: String,
    pub fields: Value,
    pub locked: Vec<String>,
    pub provider: String,
    #[serde(default)]
    pub public_translation: bool,
    #[serde(default)]
    pub automatic: bool,
    pub external_id: String,
    pub force_refresh: bool,
    pub days: i32,
}

pub fn tmdb_hint<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[tmdbid=([0-9]+)\]").unwrap());
    path_id(path, root, &TAG, "tmdb")
}

pub fn bangumi_hint<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\[bangumiid=([0-9]+)\]").unwrap());
    path_id(path, root, &TAG, "bangumi")
}

fn path_id<'a>(path: &'a str, root: &str, tag: &Regex, provider: &str) -> Option<&'a str> {
    let relative = Path::new(path)
        .strip_prefix(root)
        .ok()?
        .to_str()
        .unwrap_or_default();
    let mut ids = tag
        .captures_iter(relative)
        .map(|m| m.get(1).unwrap().as_str());
    let first = ids.next()?;
    (valid_id(provider, first) && ids.all(|id| id == first)).then_some(first)
}

impl Job {
    /// Only a prior automatic selection may continue across providers. Manual
    /// bindings stay pinned even if the containing library uses auto selection.
    pub fn configure(&mut self, library_provider: &str, previously_automatic: bool) {
        self.automatic =
            library_provider == "auto" && (self.provider == "auto" || previously_automatic);
        self.public_translation = library_provider != "av" && self.provider != "av";
    }

    pub fn needs_probe(&self, missing: bool) -> bool {
        missing
            && matches!(
                self.kind.as_str(),
                "movie" | "series" | "anime" | "documentary"
            )
    }

    fn tmdb_hint(&self) -> Option<&str> {
        tmdb_hint(&self.path, &self.root).or_else(|| {
            if self.provider == "tmdb" && !self.external_id.is_empty() {
                return Some(&self.external_id);
            }
            self.fields["_tmdbHint"]
                .as_str()
                .filter(|id| valid_id("tmdb", id))
        })
    }
}

fn set_batch(src: &mut Source, job: &Job) {
    if !job.season.is_empty() || job.kind == "movie" {
        src.refresh = Some(job.force_refresh);
        src.batch = Some((
            job.library_id.clone(),
            job.claimed
                .checked_sub(Duration::from_millis(job.queued_ms))
                .unwrap_or(job.claimed),
        ));
    }
}
