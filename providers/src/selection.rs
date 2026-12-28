//! Source priority, identity selection and ordered merge for automatic refresh.
use crate::{
    fields::string,
    matching::combine,
    source::{Candidate, Result},
};
use connectrpc::{ConnectError, ErrorCode};
use futures_util::future::join_all;
use serde_json::{Value, json};

type Work = (String, String, Value);

pub struct Plan<'a> {
    pub provider: &'a str,
    pub external_id: &'a str,
    pub anime: bool,
    pub first_season: bool,
    pub grouped: bool,
    pub tv: bool,
    pub series: &'a str,
    pub subject: Option<&'a str>,
    pub mapped: String,
    pub tmdb_hint: Option<&'a str>,
    pub language: &'a str,
    pub allow_movie_alias: bool,
}

impl<'a> Plan<'a> {
    fn sources(&self) -> Vec<&'static str> {
        let mut providers = vec!["tmdb"];
        if self.anime || !self.mapped.is_empty() {
            providers.push("bangumi");
        }
        if self.subject.is_some() && self.provider == "auto" {
            providers = vec!["bangumi", "tmdb"];
        } else if self.tv {
            providers.push("tvmaze");
        }

        providers
    }

    fn query(&self, name: &str, anibt: Option<&Value>) -> (String, String) {
        let existing = if name == self.provider {
            self.external_id
        } else if name == "tmdb" && !self.grouped {
            self.tmdb_hint.unwrap_or("")
        } else if name == "bangumi" {
            self.subject.unwrap_or(&self.mapped)
        } else {
            ""
        };
        let title = anibt
            .as_ref()
            .and_then(|data| data["original"].as_str())
            .filter(|s| name == "tmdb" && !s.is_empty())
            .unwrap_or(self.series);

        (existing.to_owned(), title.to_owned())
    }

    fn merge(
        &self,
        result: &mut Option<Work>,
        covers: &mut Vec<String>,
        (provider, id, mut data): Work,
    ) {
        let name = provider.as_str();
        if name == "bangumi" {
            data["bangumiId"] = json!(id);
        }
        if let Some((primary, _, fields)) = result {
            if name == "bangumi"
                && (fields["_mappingConflict"] == true
                    || fields["_pendingBangumi"] == true
                    || (!string(&fields["bangumiId"]).is_empty()
                        && string(&fields["bangumiId"]) != id))
            {
                return;
            }
            let previous = string(&fields["poster"]);
            let allow_shift = self.anime
                && self.first_season
                && !self.grouped
                && matches!(
                    (primary.as_str(), name),
                    ("bangumi", "tmdb") | ("tmdb", "bangumi")
                );
            if combine(fields, &data, name, self.language, allow_shift) {
                covers.extend([previous, string(&data["poster"])]);
            }
        } else {
            *result = Some((provider, id, data));
        }
    }

    pub async fn collect<F, Fut, W, Alt>(
        &self,
        anibt: Option<&Value>,
        covers: &mut Vec<String>,
        unresolved: &mut Vec<(&'a str, Vec<Candidate>)>,
        load: F,
        alias: W,
    ) -> Result<Option<Work>>
    where
        F: Fn(&'a str, String, String) -> Fut,
        Fut: Future<Output = (Result<Option<Work>>, Vec<Candidate>)>,
        W: FnOnce() -> Alt,
        Alt: Future<Output = Result<Option<Work>>>,
    {
        let mut providers = self.sources();
        let mut result = None;
        let mut failures = Vec::new();
        let request = |name: &'a str| {
            let (id, title) = self.query(name, anibt);
            let lookup = load(name, id, title);
            async move {
                let (result, hits) = lookup.await;
                (name, result, hits)
            }
        };
        // Resolve an established identity before asking supplementary sources.
        // join_all preserves merge order even if the fastest source changes.
        let mut responses = Vec::new();
        if self.provider != "auto" {
            providers.retain(|p| *p != self.provider);
            let (name, response, _) = request(self.provider).await;
            let Some(primary) = response? else {
                return Ok(None);
            };
            responses.push((name, Ok(Some(primary)), Vec::new()));
        }
        responses.extend(join_all(providers.into_iter().map(request)).await);
        for (name, response, hits) in responses {
            match response {
                Ok(Some(work)) => self.merge(&mut result, covers, work),
                Ok(None) => unresolved.push((name, hits)),
                Err(e) if e.code == ErrorCode::InvalidArgument && name == "tmdb" => {
                    if result.is_none() && !self.tv && !self.anime && self.mapped.is_empty() {
                        if self.allow_movie_alias {
                            return alias().await;
                        }
                        return Ok(Some(("auto".into(), String::new(), json!({}))));
                    }
                }
                Err(e) => failures.push(e.message.unwrap_or_default()),
            }
        }
        if let Some(data) = anibt {
            if let Some((provider, id, fields)) = &mut result {
                if provider == "bangumi" && self.subject == Some(id.as_str()) {
                    for key in ["date", "original", "poster"] {
                        if string(&fields[key]).is_empty() {
                            fields[key] = data[key].clone();
                        }
                    }
                    fields["_anibt"] = data["_anibt"].clone();
                    covers.push(string(&data["poster"]));
                }
            } else if let Some(id) = self.subject {
                return Ok(Some(("bangumi".into(), id.to_owned(), data.clone())));
            }
        }
        if result.is_none() && !failures.is_empty() {
            return Err(ConnectError::unavailable(failures.join("；")));
        }
        Ok(result)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/providers/selection/tests.rs"]
mod tests;
