//! A supplemental source may fill a field, never rebind the primary work.
use super::{Host, Job, collection::episode_plot, set_batch};
use crate::{
    fields::{string, usable, valid_id},
    source::supplement,
};
use serde_json::Value;
use std::time::Duration;
use tokio::time::timeout;

impl Job {
    pub fn related_scope(&self, provider: &str) -> (bool, &str) {
        if provider == "bangumi" {
            (true, &self.season)
        } else {
            (false, self.fields["groupId"].as_str().unwrap_or_default())
        }
    }
}

#[derive(Default)]
pub struct Related {
    pub siblings: Vec<Value>,
    pub guide: Value,
}

pub(super) const WORK: &[&str] = &[
    "title",
    "original",
    "summary",
    "date",
    "country",
    "language",
    "genres",
    "tags",
    "companies",
    "classification",
    "distributors",
    "actors",
    "characters",
    "voices",
    "seasonCount",
    "episodeCount",
    "tagline",
    "status",
    "poster",
    "backdrop",
    "logo",
    "landscape",
    "gallery",
    "aliases",
    "mediaType",
    "ended",
    "imdb",
    "wikidata",
    "rating",
    "votes",
    "tmdbScore",
    "tmdbVotes",
    "imdbScore",
    "imdbVotes",
];
pub(super) const SEASON: &[&str] = &[
    "seasonTitle",
    "seasonPoster",
    "directors",
    "writer",
    "studio",
];
pub(super) const EPISODE: &[&str] = &["episodeTitle", "episodeSummary", "episodeAirDate", "still"];

fn blank(v: &Value, key: &str) -> bool {
    let text = string(&v[key]);
    text.is_empty() || (key == "episodeTitle" && !usable(&text))
}

struct Gaps<'a> {
    job: &'a Job,
    data: &'a mut Value,
}
impl Gaps<'_> {
    fn same_series(&self, row: &Value) -> bool {
        row["series"] == self.job.series
            && row["year"] == self.job.year
            && row["locked"].as_array().is_some_and(Vec::is_empty)
            && ["imdb", "wikidata"].iter().all(|key| {
                self.field(key).is_empty()
                    || blank(&row["fields"], key)
                    || row["fields"][key] == self.field(key)
            })
    }
    fn need(&self, key: &str) -> bool {
        !self.job.locked.iter().any(|v| v == key)
            && blank(self.data, key)
            && blank(&self.job.fields, key)
    }
    fn field(&self, key: &str) -> String {
        if blank(self.data, key) {
            string(&self.job.fields[key])
        } else {
            string(&self.data[key])
        }
    }
    fn any(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.need(k))
    }
    fn copy(&mut self, other: &Value, keys: &[&str]) {
        for &key in keys {
            if self.need(key) && !blank(other, key) {
                self.data[key] = other[key].clone();
                if key == "episodeSummary" && other["_episodeSummarySource"].is_object() {
                    self.data["_episodeSummarySource"] = other["_episodeSummarySource"].clone();
                }
            }
        }
    }
    fn consistent(&self, v: &Value) -> bool {
        ["imdb", "wikidata", "date"].into_iter().all(|key| {
            let a = self.field(key);
            let b = string(&v[key]);
            a.is_empty() || b.is_empty() || a == b || (key == "date" && a.get(..4) == b.get(..4))
        })
    }
    fn linked(&mut self, extra: &Value, tvdb: &mut String, douban: &mut String) {
        if !self.consistent(extra) {
            return;
        }
        self.copy(extra, WORK);
        self.copy(extra, &["directors", "_tvmaze"]);
        if tvdb.is_empty() {
            *tvdb = string(&extra["_tvdb"]);
        }
        *douban = string(&extra["_douban"]);
    }
    fn episode(&mut self, other: &Value, exact: bool) {
        let air = self.field("episodeAirDate");
        let date = string(&other["episodeAirDate"]);
        if (air.is_empty() && exact)
            || (!air.is_empty() && air == date)
            || (date.is_empty() && exact)
        {
            self.copy(other, EPISODE);
        }
    }
    fn local(&mut self, related: Related, guide_safe: bool) {
        for row in related.siblings {
            let mut fields = row["fields"].clone();
            if !self.consistent(&fields) {
                continue;
            }
            if let Some(map) = fields.as_object_mut() {
                for lock in row["locked"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    map.remove(lock);
                }
                // Never detach an attributed plot from its license and revision.
                if map.contains_key("_summarySource") {
                    map.remove("summary");
                }
            }
            let actors = self.need("actors") && !blank(&fields, "actors");
            self.copy(&fields, WORK);
            if actors
                && self.job.fields["_credits"].is_null()
                && self.data["_credits"].is_null()
                && fields["_credits"].is_array()
                && row["locked"].as_array().is_some_and(Vec::is_empty)
            {
                self.data["_credits"] = fields["_credits"].clone();
            }
            if row["season"] == self.job.season
                && (self.job.kind != "anime"
                    || blank(&fields, "bangumiId")
                    || self.field("bangumiId").is_empty()
                    || fields["bangumiId"] == self.field("bangumiId"))
            {
                self.copy(&fields, SEASON);
            }
        }
        if guide_safe {
            self.episode(&related.guide, true);
        }
    }
}

pub(super) fn binding(job: &Job) -> Option<(String, String)> {
    let saved = &job.fields["_remember"];
    let (name, id) = if !job.external_id.is_empty() {
        (&*job.provider, &*job.external_id)
    } else if let (Some(name), Some(id)) = (saved["provider"].as_str(), saved["id"].as_str()) {
        if job.provider != "auto" && job.provider != name {
            return None;
        }
        (name, id)
    } else {
        ("tmdb", job.tmdb_hint()?)
    };
    (matches!(name, "tmdb" | "tvmaze" | "bangumi") && valid_id(name, id))
        .then(|| (name.into(), id.into()))
}

fn cast_season(job: &Job) -> String {
    job.identification
        .as_ref()
        .map(|v| string(&v["verified"]["season"]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| job.season.clone())
}

pub(super) async fn fill(
    host: &impl Host,
    job: &Job,
    provider: &str,
    id: &str,
    data: &mut Value,
    failed: bool,
) {
    if !job.automatic
        || !job.public_translation
        || !valid_id(provider, id)
        || !matches!(provider, "tmdb" | "tvmaze" | "bangumi" | "wikidata")
        || data["_mappingConflict"] == true
        || data["_pendingBangumi"] == true
        || job.fields["mediaType"] == "movie" && !job.episode.is_empty()
    {
        return;
    }
    let series =
        !job.episode.is_empty() && matches!(job.kind.as_str(), "series" | "anime" | "documentary");
    let movie = job.episode.is_empty()
        && matches!(job.kind.as_str(), "movie" | "documentary")
        && job.season.is_empty();
    if !series && !movie {
        return;
    }
    let standard = series
        && job.identification.is_none()
        && data["_mappedEpisode"] != true
        && string(&job.fields["groupId"]).is_empty()
        && job.season.parse::<u32>().is_ok_and(|n| n > 0)
        && job.episode.parse::<u32>().is_ok_and(|n| n > 0);
    let mut gaps = Gaps { job, data };
    if !gaps.consistent(&job.fields) {
        return;
    }
    if series && (gaps.any(WORK) || gaps.any(SEASON) || gaps.any(EPISODE)) {
        gaps.local(host.related(job, provider, id).await, standard);
    }
    // A linked subject can have a different premiere and a different season title.
    // Only take production facts from a confirmed same-library TMDB series.
    if series
        && provider != "tmdb"
        && let Some(show) = job.tmdb_hint()
        && gaps.any(&[
            "country",
            "language",
            "genres",
            "companies",
            "status",
            "backdrop",
            "logo",
        ])
    {
        let peers = host.related(job, "tmdb", show).await;
        for row in peers.siblings {
            if gaps.same_series(&row) {
                gaps.copy(
                    &row["fields"],
                    &[
                        "country",
                        "language",
                        "genres",
                        "companies",
                        "status",
                        "backdrop",
                        "logo",
                        "landscape",
                    ],
                );
            }
        }
    }
    // Related rows and guide data are usable even when the network budget expires.
    let _ = timeout(Duration::from_secs(22), async {
        if failed
            && series
            && gaps.any(&["title", "poster", "summary", "imdb"])
            && let Ok(mut src) = host.source(provider, &job.language, "tv".into())
        {
            set_batch(&mut src, job);
            if let Ok(work) = src.detail(id, "", "", "").await
                && gaps.consistent(&work)
            {
                gaps.copy(&work, WORK);
                gaps.copy(&work, &["_tvdb"]);
            }
        }
        if series
            && provider == "tmdb"
            && gaps.any(&["actors", "directors", "writer"])
            && string(&job.fields["groupId"]).is_empty()
            && let Ok(mut src) = host.source("tmdb", &job.language, "tv".into())
        {
            let season = cast_season(job);
            set_batch(&mut src, job);
            if let Ok(Some(cast)) =
                timeout(Duration::from_secs(5), src.season_cast(id, &season)).await
            {
                let missing_actors = gaps.need("actors");
                gaps.copy(&cast, &["actors", "characters", "directors", "writer"]);
                if missing_actors
                    && !blank(&cast, "actors")
                    && gaps.job.fields["_credits"].is_null()
                    && gaps.data["_credits"].as_array().is_none_or(Vec::is_empty)
                    && job.locked.is_empty()
                {
                    gaps.data["_credits"] = cast["_credits"].clone();
                }
            }
        }
        let subject = if provider == "bangumi" {
            id.to_owned()
        } else {
            gaps.field("bangumiId")
        };
        if job.kind == "anime"
            && valid_id("bangumi", &subject)
            && gaps.any(&["directors", "studio", "writer"])
            && let Ok(mut bgm) = host.source("bangumi", &job.language, "tv".into())
        {
            set_batch(&mut bgm, job);
            if let Ok(Some(staff)) =
                timeout(Duration::from_secs(5), bgm.subject_staff(&subject)).await
            {
                gaps.copy(&staff, &["directors", "studio", "writer"]);
            }
        }
        let imdb = gaps.field("imdb");
        let wiki = gaps.field("wikidata");
        let mut tvdb = gaps.field("_tvdb");
        let mut douban = String::new();
        let detail = [
            "title",
            "summary",
            "date",
            "genres",
            "country",
            "language",
            "poster",
            "backdrop",
            "actors",
            "directors",
            "companies",
            "rating",
            "characters",
            "status",
            "original",
            "logo",
        ];
        let needs_episode = |g: &Gaps<'_>| standard && g.any(EPISODE);
        if !gaps.any(&detail) && !needs_episode(&gaps) {
            return;
        }
        if valid_id("wikidata", &wiki)
            && let Ok(mut src) = host.source(
                "wikidata",
                &job.language,
                if movie { "movie" } else { "tv" }.into(),
            )
        {
            set_batch(&mut src, job);
            if let Ok(Some(extra)) = timeout(
                Duration::from_secs(7),
                src.linked_fields(&wiki, provider, id, &imdb, movie),
            )
            .await
            {
                gaps.linked(&extra, &mut tvdb, &mut douban);
            }
        }
        let imdb = gaps.field("imdb");
        if series
            && provider != "tvmaze"
            && supplement::imdb_id(&imdb)
            && (needs_episode(&gaps)
                || gaps.any(&[
                    "title", "summary", "poster", "actors", "country", "language", "genres",
                    "rating", "status",
                ]))
            && let Ok(mut maze) = host.source("tvmaze", &job.language, "tv".into())
        {
            set_batch(&mut maze, job);
            if let Ok(Some((key, mut other))) = timeout(
                Duration::from_secs(7),
                maze.by_imdb(
                    &imdb,
                    &gaps.field("_tvmaze"),
                    if standard {
                        Some((&job.season, &job.episode))
                    } else {
                        None
                    },
                ),
            )
            .await
                && gaps.consistent(&other)
            {
                gaps.copy(&other, WORK);
                if tvdb.is_empty() {
                    tvdb = string(&other["_tvdb"]);
                }
                if standard && other["_tvmazeEpisode"] == true {
                    if gaps.need("episodeSummary")
                        && super::collection::allow_episode_plot(job, &other)
                    {
                        episode_plot(host, job, &key, &mut other).await;
                    }
                    gaps.episode(&other, job.kind == "series");
                }
            }
        }
        if series
            && valid_id("tvdb", &tvdb)
            && let Ok(mut src) = host.source("tvmaze", &job.language, "tv".into())
            && (needs_episode(&gaps)
                || gaps.any(&[
                    "title",
                    "summary",
                    "poster",
                    "backdrop",
                    "logo",
                    "actors",
                    "country",
                    "language",
                    "genres",
                    "characters",
                    "date",
                    "status",
                ]))
            && let Some(other) = {
                set_batch(&mut src, job);
                src
            }
            .tvdb(
                &tvdb,
                &imdb,
                needs_episode(&gaps).then_some((&job.season, &job.episode)),
            )
            .await
            && gaps.consistent(&other)
        {
            gaps.copy(&other, WORK);
            if standard {
                gaps.episode(&other, job.kind == "series");
            }
        }
        if valid_id("douban", &douban)
            && supplement::imdb_id(&imdb)
            && gaps.any(&["title", "summary", "directors", "actors", "genres", "date"])
            && let Ok(mut src) = host.source(
                "wikidata",
                &job.language,
                if movie { "movie" } else { "tv" }.into(),
            )
            && let Some(other) = {
                set_batch(&mut src, job);
                src
            }
            .douban(&douban, &imdb, movie)
            .await
            && gaps.consistent(&other)
        {
            gaps.copy(&other, WORK);
            gaps.copy(&other, &["directors"]);
        }
    })
    .await;
    // Internal links are evidence for this pass only.
    if let Some(map) = gaps.data.as_object_mut() {
        map.remove("_tvmaze");
        map.remove("_tvdb");
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/refresh/fallback/tests.rs"]
mod tests;
