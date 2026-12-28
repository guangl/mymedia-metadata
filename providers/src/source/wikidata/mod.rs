use super::{Source, fail};
use crate::fields::normalized_title;
use crate::fields::valid_id;
use crate::providers::media::{
    MediaKind,
    wikidata::{claim_values, matches_kind, publication_date, search_query},
};
use crate::source::Action;
use crate::source::Result;
use crate::source::detail::wikidata::{self, identified, languages};
use reqwest::RequestBuilder;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

mod series;

struct Results {
    ids: Vec<String>,
    details: Arc<Value>,
    locales: Option<Vec<String>>,
}

pub(super) fn fields(item: &Value, id: &str, locale: &str) -> Result<Value> {
    wikidata::fields(item, id, locale).ok_or_else(fail)
}

fn exact_movie(item: &Value, query: &str, year: &str, locales: Option<&[String]>) -> bool {
    let query = normalized_title(query);
    !query.is_empty()
        && matches_kind(item, MediaKind::Movie)
        && publication_date(item).and_then(|date| date.get(..4)) == Some(year)
        && item["labels"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(lang, _)| locales.is_none_or(|allowed| allowed.contains(lang)))
            .filter_map(|(_, label)| label["value"].as_str())
            .chain(claim_values(item, "P1476").filter_map(|v| v["text"].as_str()))
            .any(|name| normalized_title(name) == query)
}

impl Source {
    pub(super) fn wikidata_entities(&self, ids: &str) -> RequestBuilder {
        self.get("/w/api.php").query(&[
            ("format", "json"),
            ("action", "wbgetentities"),
            ("ids", ids),
            ("props", "labels|descriptions|claims|sitelinks"),
            ("sitefilter", "enwiki"),
            ("languages", &languages(&self.lang).join("|")),
        ])
    }

    fn series_entities(&self, ids: &str) -> RequestBuilder {
        self.get("/w/api.php").query(&[
            ("format", "json"),
            ("action", "wbgetentities"),
            ("ids", ids),
            ("props", "labels|aliases|claims"),
            ("languages", "zh|zh-hans|zh-hant|zh-cn|zh-hk|zh-tw|en"),
        ])
    }

    // A partial page or missing entity cannot prove that a match is unique.
    async fn typed_results(&self, kind: MediaKind, title: &str) -> Result<Option<Results>> {
        if self.name != "wikidata"
            || title.trim().is_empty()
            || title.chars().count() > 160
            || title.contains(['/', '\\'])
            || title.chars().any(char::is_control)
        {
            return Ok(None);
        }
        let query = search_query(kind, title);
        let hits = self
            .shared(self.get("/w/api.php").query(&[
                ("format", "json"),
                ("action", "query"),
                ("list", "search"),
                ("srsearch", &query),
                ("srnamespace", "0"),
                ("srprop", ""),
                ("srlimit", "8"),
            ]))
            .await?;
        let rows = hits["query"]["search"].as_array().ok_or_else(fail)?;
        if rows.is_empty()
            || rows.len() > 8
            || hits.get("continue").is_some()
            || hits["query"]["searchinfo"]["totalhits"]
                .as_u64()
                .is_some_and(|n| n != rows.len() as u64)
        {
            return Ok(None);
        }
        let ids = rows
            .iter()
            .map(|row| {
                row["title"]
                    .as_str()
                    .filter(|id| valid_id("wikidata", id))
                    .map(str::to_owned)
                    .ok_or_else(fail)
            })
            .collect::<Result<Vec<_>>>()?;
        let complete = |data: &Value| ids.iter().all(|id| identified(data, id));
        let query = if kind == MediaKind::Series {
            self.series_entities(&ids.join("|"))
        } else {
            self.wikidata_entities(&ids.join("|"))
        };
        let (details, locales) = match self.shared_checked(query, &complete).await {
            // Do not fan out a failed batch or infer uniqueness from a subset.
            Err(error) if ids.len() == 1 && Self::transient(&error) => {
                let path = format!("/wiki/Special:EntityData/{}.json", ids[0]);
                let details = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.shared_checked(self.get(&path), &complete),
                )
                .await
                .unwrap_or(Err(error))?;
                // The full entity includes unrelated translations that were
                // not requested from the primary API.
                (details, Some(languages(&self.lang)))
            }
            result => (result?, None),
        };
        Ok(Some(Results {
            ids,
            details,
            locales,
        }))
    }

    pub async fn wikidata_movie(&self, title: &str, year: &str) -> Result<Option<(String, Value)>> {
        if let Some(result) = self
            .remote(Action::Movie {
                title: title.into(),
                year: year.into(),
            })
            .await
        {
            return result;
        }

        if self.kind != "movie"
            || year.len() != 4
            || !year
                .parse::<u16>()
                .is_ok_and(|n| (1870..=2199).contains(&n))
        {
            return Ok(None);
        }
        let Some(results) = self.typed_results(MediaKind::Movie, title).await? else {
            return Ok(None);
        };
        let mut selected = None;
        for id in results.ids {
            let item = &results.details["entities"][&id];
            if exact_movie(item, title, year, results.locales.as_deref()) {
                if selected.is_some() {
                    return Ok(None);
                }
                let mut data = fields(item, &id, &self.lang)?;
                data["mediaType"] = json!("movie");
                selected = Some((id, data));
            }
        }
        Ok(selected)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/wikidata/tests.rs"]
mod tests;
