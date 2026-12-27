//! Automatic matching needs original provider IDs and fields before it can
//! compare editions. Only named read operations can cross the service boundary.
use crate::providers::{
    media::{MediaProvider, tvmaze},
    tmdb_auth,
};
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub provider: MediaProvider,
    pub movie: bool,
    pub language: String,
    pub operation: Operation,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Operation {
    Candidates {
        title: String,
        year: String,
        anime: bool,
    },
    Work {
        id: String,
        basic: bool,
    },
}

impl MediaProvider {
    pub fn base(self) -> &'static str {
        match self {
            MediaProvider::Tmdb => "https://api.themoviedb.org/3",
            MediaProvider::Bangumi => "https://api.bgm.tv/v0",
            MediaProvider::Tvmaze => "https://api.tvmaze.com",
            MediaProvider::Wikidata => "https://www.wikidata.org",
        }
    }
}

impl Document {
    pub fn base(&self) -> &'static str {
        self.provider.base()
    }

    pub fn request(&self, client: &Client, base: &str, key: &str) -> Option<RequestBuilder> {
        let lang = self.language.as_str();
        if lang.len() > 35
            || !lang
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        let kind = if self.movie { "movie" } else { "tv" };
        let get = |path: &str| client.get(format!("{base}{path}"));
        let request = match &self.operation {
            Operation::Candidates { title, year, anime } => {
                if title.trim().is_empty()
                    || title.len() > 1024
                    || year.len() > 8
                    || title.contains('\0')
                {
                    return None;
                }
                match self.provider {
                    MediaProvider::Tmdb => {
                        let mut request =
                            get(&format!("/search/{kind}")).query(&[("query", title)]);
                        if !year.is_empty() {
                            request = request.query(&[(
                                if self.movie {
                                    "year"
                                } else {
                                    "first_air_date_year"
                                },
                                year,
                            )]);
                        }
                        request
                    }
                    MediaProvider::Bangumi => {
                        let types = if *anime { vec![2] } else { vec![2, 6] };
                        client
                            .post(format!("{base}/search/subjects?limit=12"))
                            .json(&json!({"keyword":title,"filter":{"type":types}}))
                    }
                    MediaProvider::Tvmaze => client.get(tvmaze::search_url(base, title)?),
                    MediaProvider::Wikidata => get("/w/api.php").query(&[
                        ("action", "wbsearchentities"),
                        ("format", "json"),
                        ("language", lang.split('-').next().unwrap_or("zh")),
                        ("search", title.as_str()),
                    ]),
                }
            }
            Operation::Work { id, basic } => {
                let digits = if self.provider == MediaProvider::Wikidata {
                    id.strip_prefix('Q')?
                } else {
                    id
                };
                if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.parse::<u64>().ok()? == 0 {
                    return None;
                }
                match self.provider {
                    MediaProvider::Tmdb => {
                        let extra = if self.movie {
                            "release_dates"
                        } else {
                            "content_ratings"
                        };
                        if *basic {
                            get(&format!("/{kind}/{id}"))
                        } else {
                            get(&format!(
                                "/{kind}/{id}?append_to_response=credits,external_ids,images,translations,alternative_titles,{extra}&include_image_language=null,en,zh,ja,ko"
                            ))
                        }
                    }
                    MediaProvider::Bangumi => get(&format!("/subjects/{id}")),
                    MediaProvider::Tvmaze => get(&format!(
                        "/shows/{id}{}",
                        if *basic { "" } else { "?embed=cast" }
                    )),
                    MediaProvider::Wikidata => get(&format!("/wiki/Special:EntityData/{id}.json")),
                }
            }
        };
        Some(match self.provider {
            MediaProvider::Tmdb => tmdb_auth(request.query(&[("language", lang)]), key),
            MediaProvider::Bangumi if !key.is_empty() => request.bearer_auth(key),
            _ => request,
        })
    }
}
