//! Manual public lookups, disambiguation and local-only private acquisitions.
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
