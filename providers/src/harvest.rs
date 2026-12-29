//! Manual public lookups, disambiguation and local-only private acquisitions.
use crate::fields::string;
#[cfg(any(test, feature = "models"))]
use crate::{Catalog, ai::Ai};
use crate::{
    api::{Backend, Details, Search, check},
    av::{self, Identifier},
    collect::{LookupResponse, make_lookup},
    mymedia::metadata::v1::{SearchRequest, SearchResponse},
    providers::media::{Candidate, MediaKind, MediaProvider, SearchResult},
};
use reqwest::Client;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

pub mod manual;

fn unique(hits: &[Candidate], query: &str, year: Option<u16>) -> Option<usize> {
    let q = query.to_lowercase();
    let mut matches = hits.iter().enumerate().filter(|(_, h)| {
        year.is_none_or(|y| h.year == Some(y))
            && (h.title.to_lowercase() == q
                || h.match_titles.iter().any(|t| t.to_lowercase() == q)
                || (h.provider == MediaProvider::Wikidata && h.id.to_lowercase() == q))
    });
    let (i, _) = matches.next()?;
    matches.next().is_none().then_some(i)
}

pub struct Query<'a> {
    pub kind: MediaKind,
    pub provider: Option<MediaProvider>,
    pub query: &'a str,
    pub year: Option<u16>,
    pub language: &'a str,
    pub ai: bool,
}

pub enum Outcome {
    Review(SearchResult),
    Ready {
        provider: MediaProvider,
        id: String,
        lookup: LookupResponse,
    },
}

#[cfg(any(test, feature = "models"))]
impl Catalog {
    /// Keep candidate evidence and any second search inside the metadata service.
    pub async fn search_match(
        &self,
        mut query: Search,
        year: Option<u16>,
        manual: bool,
    ) -> Result<(SearchResult, Option<usize>), String> {
        let model = Ai::from_environment();
        if manual && model.is_none() {
            return Err("请先在元数据服务配置 AI 地址和模型".into());
        }
        let mut hits = self.search(query.clone()).await?;
        if hits.candidates.is_empty() && !hits.notes.is_empty() {
            return Err(hits.notes.join(" "));
        }
        if !manual && let Some(index) = unique(&hits.candidates, &query.query, year) {
            return Ok((hits, Some(index)));
        }
        let Some(model) = model else {
            return Ok((hits, None));
        };
        let suggestion = model
            .suggest(
                &self.client,
                query.kind,
                &query.query,
                year,
                &hits.candidates,
            )
            .await;
        let choice = match suggestion {
            Err(error) => {
                hits.notes.push(error);
                None
            }
            Ok(answer) if answer.confident && answer.index.is_some() => answer
                .index
                .filter(|i| year.is_none_or(|y| hits.candidates[*i].year == Some(y))),
            Ok(answer) => {
                if let Some(title) = answer.search_title
                    && title != query.query
                {
                    query.query = title.clone();
                    let revised = self.search(query).await?;
                    if !revised.candidates.is_empty() {
                        let selected = unique(&revised.candidates, &title, year);
                        return Ok((revised, selected));
                    }
                }
                None
            }
        };
        Ok((hits, choice))
    }
}

impl Query<'_> {
    fn search(&self) -> Search {
        Search {
            kind: self.kind,
            query: self.query.into(),
            provider: self.provider,
            language: self.language.into(),
        }
    }

    pub async fn choose(
        &self,
        backend: &Backend,
        manual: bool,
    ) -> Result<(SearchResult, Option<usize>), String> {
        if (manual || self.ai)
            && let Backend::Remote(endpoint) = backend
        {
            check(self.kind, self.language)?;
            let req = SearchRequest {
                select_match: true,
                manual,
                year: self.year.map(u32::from),
                ..self.search().into()
            };
            let reply: SearchResponse = endpoint.post("Search", &req).await?;
            let invalid = "元数据服务返回的匹配结果无效";
            let hits: SearchResult =
                serde_json::from_str(&reply.result_json).map_err(|_| invalid)?;
            if hits
                .candidates
                .iter()
                .any(|h| self.provider.is_some_and(|p| p != h.provider))
            {
                return Err(invalid.into());
            }
            let selected = reply.selected.map(|i| i as usize);
            if let Some(index) = selected {
                let hit = hits.candidates.get(index).ok_or(invalid)?;
                if self.year.is_some_and(|year| hit.year != Some(year)) {
                    return Err(invalid.into());
                }
            }
            return Ok((hits, selected));
        }
        let mut hits = backend.search(self.search()).await?;
        hits.candidates
            .retain(|h| self.provider.is_none_or(|p| p == h.provider));
        if hits.candidates.is_empty() && !hits.notes.is_empty() {
            return Err(hits.notes.join(" "));
        }
        let choice = if manual {
            None
        } else {
            unique(&hits.candidates, self.query, self.year)
        };
        Ok((hits, choice))
    }

    pub async fn collect(&self, backend: &Backend, external: &str) -> Result<Outcome, String> {
        let (provider, id) = if let Some(p) = self.provider
            && !external.is_empty()
        {
            (p, external.to_owned())
        } else {
            let (hits, choice) = self.choose(backend, false).await?;
            let Some(hit) = choice.and_then(|i| hits.candidates.get(i)) else {
                return Ok(Outcome::Review(hits));
            };
            (hit.provider, hit.id.clone())
        };
        let lookup = backend
            .details(Details {
                kind: self.kind,
                provider,
                id: id.clone(),
                language: self.language.to_owned(),
            })
            .await?;
        Ok(Outcome::Ready {
            provider,
            id,
            lookup,
        })
    }
}

pub async fn private(client: &Client, query: &str) -> Result<LookupResponse, String> {
    let code = Identifier::parse(query)?;
    let sources = av::collect(client, &code).await;
    make_lookup(MediaKind::Av, &code.formatted, None, sources)
}

impl LookupResponse {
    pub fn source_notes(&self) -> Result<String, String> {
        let note = self.record["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some(format!(
                    "{}：{}",
                    s["provider"].as_str()?,
                    s["note"].as_str()?
                ))
            })
            .collect::<Vec<_>>()
            .join(" ");
        if !self.has_fields() {
            return Err(if note.is_empty() {
                "未取得有效资料，请检查来源、凭据和作品编号".into()
            } else {
                note
            });
        }
        Ok(note)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/providers/harvest/tests.rs"]
mod tests;
pub fn patch(record: &Value, season: &str, episode: &str, cast_fields: &[&str]) -> Value {
    Value::Object(patch_fields(record, season, episode, cast_fields))
}

fn cast_names(fields: &Value, keys: &[&str]) -> String {
    let mut seen = HashSet::new();
    keys.iter()
        .flat_map(|&key| {
            let value = &fields[key];
            value.as_str().into_iter().chain(
                value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
        })
        .map(str::trim)
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect::<Vec<_>>()
        .join("、")
}

fn patch_fields(
    record: &Value,
    season: &str,
    episode: &str,
    cast_fields: &[&str],
) -> Map<String, Value> {
    let f = &record["fields"];
    let mut out = Map::new();
    for (key, source) in [
        ("title", "title"),
        ("title", "title_ja"),
        ("title", "title_en"),
        ("original", "title_original"),
        ("summary", "description"),
        ("date", "release_date"),
        ("ended", "end_date"),
        ("country", "countries"),
        ("language", "original_languages"),
        ("directors", "directors"),
        ("companies", "studio"),
        ("movieSeries", "series"),
        ("tags", "tags"),
        ("genres", "genres"),
        ("aliases", "aliases"),
        ("status", "status"),
        ("classification", "official_rating"),
        ("imdb", "imdb_id"),
        ("wikidata", "wikidata_id"),
        ("poster", "cover_url"),
        ("backdrop", "backdrop_url"),
        ("logo", "logo_url"),
    ] {
        let val = &f[source];
        let text = if let Some(list) = val.as_array() {
            list.iter()
                .map(string)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("、")
        } else {
            string(val)
        };
        if !text.is_empty() && text.len() <= 16384 && !out.contains_key(key) {
            out.insert(key.into(), json!(text));
        }
    }
    // The combined cast loses role boundaries. Keep confirmed actresses for numbered posters.
    for (key, keys) in [("actors", cast_fields), ("actresses", &["actresses"][..])] {
        let names = cast_names(f, keys);
        if !names.is_empty() && names.len() <= 16384 {
            out.insert(key.into(), json!(names));
        }
    }
    for (key, value) in [("rating", "value"), ("votes", "count")] {
        let text = string(&f["rating"][value]);
        if !text.is_empty() {
            out.insert(key.into(), json!(text));
        }
    }
    if let (Ok(s), Ok(e)) = (season.parse::<u64>(), episode.parse::<u64>()) {
        let mut matches = f["episodes"].as_array().into_iter().flatten().filter(|ep| {
            ep["number"] == e
                && (ep["season"] == s
                    || (s > 0
                        && ep["season"].is_null()
                        && record["identity"]["provider"] == "bangumi"))
        });
        if let Some(ep) = matches.next()
            && matches.next().is_none()
        {
            for (key, value) in [
                ("episodeTitle", "title"),
                ("episodeSummary", "description"),
                ("episodeAirDate", "date"),
                ("still", "still_url"),
            ] {
                let text = string(&ep[value]);
                if !text.is_empty() {
                    out.insert(key.into(), json!(text));
                }
            }
        }
    }
    out
}

pub fn selected_patch(
    record: &Value,
    info: &Value,
    provider: &str,
    changed: bool,
    cast_fields: &[&str],
) -> Value {
    Value::Object(selected_fields(
        record,
        info,
        provider,
        changed,
        cast_fields,
    ))
}

fn selected_fields(
    record: &Value,
    info: &Value,
    provider: &str,
    changed: bool,
    cast_fields: &[&str],
) -> Map<String, Value> {
    // A custom episode order cannot safely use the provider's default numbering.
    let mut fields = if string(&info[4]).is_empty() {
        patch_fields(record, &string(&info[0]), &string(&info[1]), cast_fields)
    } else {
        patch_fields(record, "", "", cast_fields)
    };
    let language = string(&info[5]);
    if provider == "av" && (language.starts_with("zh") || language.starts_with("ja")) {
        let previous = if changed {
            Value::Null
        } else {
            json!({"summary":info[6]})
        };
        fields.insert(
            "summary".into(),
            json!(av::private_summary(
                &language,
                None,
                &record["fields"],
                &previous
            )),
        );
    }
    fields
}

/// Derive search terms and group only works with the same source and season.
pub fn library_works(mut rows: Vec<Value>, preview: bool, requested: &str) -> Value {
    for v in &mut rows {
        let movie = v["library_kind"] == "movie"
            || (v["library_kind"] == "documentary" && v["season"] == "");
        v["media_kind"] = json!(if movie { "movie" } else { "series" });
        if !preview {
            continue;
        }
        let private = requested == "av" || v["provider"] == "av";
        let filename = v["filename"].as_str().unwrap_or_default();
        let stem = filename
            .rsplit_once('.')
            .filter(|(_, ext)| !ext.is_empty())
            .map_or(filename, |(s, _)| s);
        let query = if private {
            [v["external_id"].as_str(), Some(stem), v["title"].as_str()]
        } else {
            [
                v["series"].as_str(),
                v["title"].as_str().filter(|_| !v["position"].is_null()),
                Some(filename),
            ]
        }
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .map(str::to_owned);
        v["query"] = json!(query);
        v["kind"] = if private {
            json!("av")
        } else {
            v["media_kind"].clone()
        };
        v["release_year"] = json!(
            v["year"]
                .as_str()
                .filter(|s| s.len() == 4 && s.bytes().all(|c| c.is_ascii_digit()))
                .and_then(|s| s.parse::<u16>().ok())
        );
        v["external"] = if private || v["provider"] == "local" {
            json!("")
        } else {
            v["external_id"].clone()
        };
    }
    if !preview {
        return rows
            .into_iter()
            .map(|r| {
                let v = r;
                json!({"id":v["id"],"revision":v["revision"],"series":v["series"],"year":v["year"],
                "kind":v["media_kind"],"provider":v["provider"],"externalId":v["external_id"],
                "season":v["season"],"path":v["filename"]})
            })
            .collect();
    }
    let count = rows.len();
    let mut groups = HashMap::new();
    let mut works = Vec::new();
    for row in rows {
        let v = row;
        let provider = if v["external"] != "" {
            v["provider"].clone()
        } else {
            Value::Null
        };
        let key = (
            string(&v["query"]),
            string(&v["kind"]),
            v["release_year"].as_i64(),
            string(&v["external"]),
            string(&v["season"]),
            provider.as_str().map(str::to_owned),
        );
        let i=*groups.entry(key).or_insert_with(||{
            let mut work=json!({"query":v["query"],"kind":v["kind"],"provider":provider,"year":v["release_year"],"external":v["external"],"targets":[],"source_files":[]});
            work.as_object_mut().unwrap().retain(|_,v|!v.is_null());
            works.push(work);
            works.len()-1
        });
        works[i]["targets"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":v["id"],"revision":v["revision"]}));
        works[i]["source_files"]
            .as_array_mut()
            .unwrap()
            .push(v["filename"].clone());
    }
    json!({"count":count,"works":works})
}

pub struct Applied {
    pub fields: Value,
    pub provider: String,
    pub external: String,
    pub refresh_days: Option<i32>,
}

pub fn apply(
    record: &Value,
    mut item: Value,
    replace: bool,
    cast_fields: &[&str],
) -> Option<Applied> {
    let identity = &record["identity"];
    let (provider, external) = if identity.is_null() {
        ("local".to_owned(), String::new())
    } else {
        (string(&identity["provider"]), string(&identity["id"]))
    };
    let info = json!([
        item["season"],
        item["episode"],
        item["provider"],
        item["external_id"],
        item["meta_group_id"],
        item["language"],
        item["meta_summary"]
    ]);
    let changed = (info[2] != provider || info[3] != external) && !string(&info[3]).is_empty();
    if changed && !replace {
        return None;
    }
    let patch = selected_fields(record, &info, &provider, changed, cast_fields);
    let mut fields = item["fields"].take();
    let locked = item["locked"].as_array()?;
    let protected = |key: &str| locked.iter().any(|v| v == key);
    if changed {
        fields.as_object_mut()?.retain(|k, _| protected(k));
    }
    for (key, v) in patch {
        if !protected(&key) && (replace || fields[&key].as_str().unwrap_or_default().is_empty()) {
            fields[key] = v;
        }
    }
    let complete = ["episodeTitle", "episodeSummary", "still"]
        .iter()
        .all(|k| !string(&fields[k]).is_empty());
    let days = item["refresh_days"].as_i64().unwrap_or_default() as i32;
    let refresh_days = if provider == "local" {
        None
    } else if item["episode"] != "" && complete && (fields["_episodeFallback"] != "ja" || days > 0)
    {
        Some(if days == 0 { 365 } else { days })
    } else {
        Some(1)
    };
    Some(Applied {
        fields,
        provider,
        external,
        refresh_days,
    })
}
pub fn reuse_confirmation(request: &Value) -> bool {
    request["external"] == "" && request["kind"] != "av" && request["provider"].is_null()
}

/// Describe which facts the catalog needs to select before applying the preview limit.
pub struct LibraryFilter {
    pub kinds: &'static [&'static str],
    pub summary: bool,
    pub poster: bool,
    pub episode: bool,
    pub unmatched: bool,
}

pub fn library_filter(request: &Value) -> Option<LibraryFilter> {
    let missing = request.get("missing").map_or(Some(""), Value::as_str)?;
    if !matches!(missing, "" | "summary" | "poster" | "episode" | "unmatched")
        || (request["action"] == "previewLibrary"
            && !matches!(request["kind"].as_str(), Some("movie" | "series" | "av")))
    {
        return None;
    }
    Some(LibraryFilter {
        kinds: &["series", "anime", "documentary", "movie"],
        summary: missing == "summary",
        poster: missing == "poster",
        episode: missing == "episode",
        unmatched: missing == "unmatched",
    })
}

/// Stable order of the rating objects in a harvested snapshot.
pub const RATING_FIELDS: [&str; 2] = ["rating", "imdb_rating"];

pub fn apply_confirmation(request: &mut Value, confirmed: &Value) {
    if reuse_confirmation(request)
        && confirmed["provider"].is_string()
        && confirmed["external"].is_string()
    {
        request["provider"] = confirmed["provider"].clone();
        request["external"] = confirmed["external"].clone();
    }
}
