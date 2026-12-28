//! Community opening and ending times. Only public episode identifiers leave the library.
use crate::api::Endpoint;
use crate::fields::valid_id;
pub use crate::mymedia::metadata::v1::{
    Segment, SegmentsRequest as Query, SegmentsResponse as Results,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use std::{path::Path, sync::LazyLock};

mod sources;
#[cfg(test)]
#[path = "../../../tests/unit/providers/segments/tests.rs"]
mod tests;

pub fn valid_imdb(id: &str) -> bool {
    id.strip_prefix("tt")
        .is_some_and(|n| (7..=8).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit()))
}

impl Query {
    fn valid(&self) -> bool {
        self.season > 0
            && self.episode > 0
            && self.duration.is_finite()
            && self.duration > 0.
            && (!self.imdb.is_empty() || !self.tmdb.is_empty() || !self.tvdb.is_empty())
            && (self.imdb.is_empty() || valid_imdb(&self.imdb))
            && (self.tmdb.is_empty() || valid_id("tmdb", &self.tmdb))
            && (self.tvdb.is_empty() || valid_id("tvdb", &self.tvdb))
    }

    pub async fn lookup(&self, endpoint: Option<&Endpoint>) -> Option<Results> {
        if !self.valid() {
            return None;
        }
        match endpoint {
            Some(server) => server.post("Segments", self).await.ok(),
            None => Some(sources::fetch(self).await),
        }
    }
}

type Bounds = (f64, f64);

fn valid((start, end): Bounds, duration: f64) -> bool {
    start >= 0. && start < end && end <= duration && end - start < duration
}

fn range(v: &Value, duration: f64) -> Option<Bounds> {
    let start = v["start_ms"].as_u64()? as f64 / 1000.;
    let end = v["end_ms"].as_u64()? as f64 / 1000.;
    if end > duration + 0.1 {
        return None;
    }
    let end = end.min(duration);
    (valid((start, end), duration) && (1.0..=300.).contains(&(end - start))).then_some((start, end))
}

fn close((s, e): Bounds, (x, y): Bounds) -> bool {
    (s - x).abs() <= 3. && (e - y).abs() <= 3.
}

impl Results {
    fn merge(intro: Option<Value>, tidb: Option<Value>, duration: f64) -> Self {
        let mut result = Self {
            sources: u32::from(intro.is_some()) + u32::from(tidb.is_some()),
            ..Default::default()
        };
        let intro = intro.unwrap_or_default();
        let tidb = tidb.unwrap_or_default();
        for (kind, left, right) in [("op", "intro", "intro"), ("ed", "outro", "credits")] {
            let a = range(&intro[left], duration);
            let b = tidb[right]
                .as_array()
                .filter(|rows| rows.len() == 1)
                .and_then(|rows| range(&rows[0], duration));
            let (start, end, source) = match (a, b) {
                (Some(x), Some(y)) if close(x, y) => (x.0.max(y.0), x.1.min(y.1), "community"),
                (Some((s, e)), None) => (s, e, "introdb"),
                (None, Some((s, e))) => (s, e, "theintrodb"),
                _ => continue,
            };
            if valid((start, end), duration) {
                result.segments.push(Segment {
                    start,
                    end,
                    kind: kind.into(),
                    source: source.into(),
                    ..Default::default()
                });
            }
        }
        result
    }

    pub fn ttl(&self) -> Duration {
        Duration::from_secs(match self.sources {
            2 => 21600,
            1 => 900,
            _ => 120,
        })
    }

    /// Compare local evidence after the cache lookup. Interrupted matches stay manual.
    pub fn candidate(
        &self,
        kind: &str,
        duration: f64,
        local: Option<Bounds>,
        interrupted: bool,
    ) -> Option<(&Segment, bool)> {
        let segment = self.segments.iter().find(|s| s.kind == kind)?;
        let bounds = (segment.start, segment.end);
        if !valid(bounds, duration)
            || segment.end - segment.start > 300.
            || !matches!(
                segment.source.as_str(),
                "community" | "introdb" | "theintrodb"
            )
            || local.is_some_and(|m| !close(bounds, m))
        {
            return None;
        }
        let automatic = (segment.source == "community" || local.is_some()) && !interrupted;
        Some((segment, automatic))
    }
}

#[derive(Default, Deserialize, Clone)]
#[serde(default)]
pub struct Identity {
    pub root: String,
    pub path: String,
    pub imdb: String,
    pub tmdb: String,
    pub tvdb: String,
    pub custom_order: bool,
}

impl Identity {
    pub fn add(&mut self, name: &str, value: &str) {
        let value = value.trim();
        match name {
            "imdb" if self.imdb.is_empty() && valid_imdb(value) => self.imdb = value.into(),
            "tmdb" if self.tmdb.is_empty() && valid_id("tmdb", value) => self.tmdb = value.into(),
            "tvdb" if self.tvdb.is_empty() && valid_id("tvdb", value) => self.tvdb = value.into(),
            _ => {}
        }
    }

    pub fn nfo(&mut self, xml: &str) {
        let Ok(document) = roxmltree::Document::parse(xml) else {
            return;
        };
        let root = document.root_element();
        if !root.has_tag_name("tvshow") {
            return;
        }
        let mut ids = Self::default();
        for node in root.children().filter(|n| n.is_element()) {
            let name = match node.tag_name().name() {
                "uniqueid" => node.attribute("type").unwrap_or_default(),
                "imdbid" => "imdb",
                "tmdbid" => "tmdb",
                "tvdbid" => "tvdb",
                _ => continue,
            };
            ids.add(name, node.text().unwrap_or_default());
        }
        for (a, b) in [
            (&self.tmdb, &ids.tmdb),
            (&self.imdb, &ids.imdb),
            (&self.tvdb, &ids.tvdb),
        ] {
            if !a.is_empty() && !b.is_empty() && a != b {
                return;
            }
        }
        self.add("tmdb", &ids.tmdb);
        self.add("imdb", &ids.imdb);
        self.add("tvdb", &ids.tvdb);
    }

    pub fn folder_tags(&mut self) {
        static TAG: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)[\[{](tmdb|imdb|tvdb)(?:id)?[-=](tt[0-9]+|[0-9]+)[\]}]").unwrap()
        });
        let path = self.path.clone();
        for folder in Path::new(&path).ancestors().skip(1).take(2) {
            if !folder.starts_with(&self.root) {
                break;
            }
            if let Some(name) = folder.file_name().and_then(|n| n.to_str()) {
                for tag in TAG.captures_iter(name) {
                    self.add(&tag[1].to_ascii_lowercase(), &tag[2]);
                }
            }
        }
    }

    pub fn normalized(&self) -> Self {
        let mut data = Self {
            root: self.root.clone(),
            path: self.path.clone(),
            ..Default::default()
        };
        data.add("imdb", &self.imdb);
        data.add("tmdb", &self.tmdb);
        data.add("tvdb", &self.tvdb);
        data.folder_tags();
        data
    }
    pub fn needs_sidecar(&self) -> bool {
        self.imdb.is_empty() || self.tmdb.is_empty()
    }
}
