//! Additional read-only programme and credit data needed by subscription rules.
use crate::Catalog;
use crate::providers::{
    media::{MediaKind, MediaProvider, tvmaze, wikidata},
    tmdb_auth,
};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use std::num::NonZeroU64;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Query {
    TmdbPeople {
        query: String,
    },
    TmdbCredits {
        id: NonZeroU64,
        movie: bool,
    },
    TmdbCredit {
        id: String,
    },
    TmdbSeason {
        id: NonZeroU64,
        season: u16,
        detail: bool,
    },
    MazePeople {
        query: String,
    },
    MazeCredits {
        id: NonZeroU64,
        guest: bool,
    },
    MazeShows {
        query: String,
    },
    MazeShow {
        id: NonZeroU64,
        seasons: bool,
    },
    MazeEpisodes {
        id: NonZeroU64,
    },
    MazeLookup {
        imdb: String,
    },
    WikiPeople {
        query: String,
    },
    WikiCredits {
        id: String,
        director: bool,
    },
    WikiSeries {
        query: String,
    },
    WikiEntities {
        ids: Vec<String>,
        aliases: bool,
    },
    BangumiSearch {
        query: String,
    },
    BangumiCalendar,
    BangumiEpisodes {
        id: NonZeroU64,
    },
    BangumiRelated {
        id: NonZeroU64,
    },
}

fn text(query: &str) -> Option<&str> {
    (!query.trim().is_empty() && query.len() <= 1024 && !query.contains('\0')).then_some(query)
}

impl Query {
    pub fn lookup_id(&self, location: &str) -> Option<u64> {
        if !matches!(self, Self::MazeLookup { .. }) {
            return None;
        }
        let id = location.strip_prefix("https://api.tvmaze.com/shows/")?;
        if id.len() > 12 || id.starts_with('0') || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        id.parse().ok()
    }

    fn provider(&self) -> MediaProvider {
        match self {
            Self::TmdbPeople { .. }
            | Self::TmdbCredits { .. }
            | Self::TmdbCredit { .. }
            | Self::TmdbSeason { .. } => MediaProvider::Tmdb,
            Self::WikiPeople { .. }
            | Self::WikiCredits { .. }
            | Self::WikiSeries { .. }
            | Self::WikiEntities { .. } => MediaProvider::Wikidata,
            Self::BangumiEpisodes { .. }
            | Self::BangumiRelated { .. }
            | Self::BangumiCalendar
            | Self::BangumiSearch { .. } => MediaProvider::Bangumi,
            _ => MediaProvider::Tvmaze,
        }
    }
}

impl Catalog {
    pub fn subscription(&self, query: &Query) -> Option<RequestBuilder> {
        let provider = query.provider();
        self.subscription_at(query, &self.provider_base(provider))
    }

    pub(super) fn subscription_at(&self, query: &Query, base: &str) -> Option<RequestBuilder> {
        let provider = query.provider();
        let root = base.strip_suffix("/v0").unwrap_or(base);
        let get = |path: &str| self.client.get(format!("{root}{path}"));
        let wiki = || get("/w/api.php").query(&[("format", "json")]);
        let search = |q: String, limit: &str| {
            wiki().query(&[
                ("action", "query"),
                ("list", "search"),
                ("srsearch", &q),
                ("srnamespace", "0"),
                ("srprop", ""),
                ("srlimit", limit),
            ])
        };
        let request = match query {
            Query::TmdbPeople { query } => {
                get("/search/person").query(&[("query", text(query)?), ("include_adult", "false")])
            }
            Query::TmdbCredits { id, movie } => get(&format!("/person/{id}")).query(&[(
                "append_to_response",
                if *movie {
                    "movie_credits"
                } else {
                    "tv_credits"
                },
            )]),
            Query::TmdbCredit { id } => {
                if id.len() != 24 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                get(&format!("/credit/{id}"))
            }
            Query::TmdbSeason { id, season, detail } => {
                if *detail {
                    get(&format!("/tv/{id}/season/{season}"))
                } else {
                    get(&format!("/tv/{id}"))
                        .query(&[("append_to_response", format!("season/{season}"))])
                }
            }
            Query::MazePeople { query } => get("/search/people").query(&[("q", text(query)?)]),
            Query::MazeCredits { id, guest } => {
                if *guest {
                    get(&format!("/people/{id}/guestcastcredits?embed=episode"))
                } else {
                    get(&format!("/people/{id}/castcredits?embed=show"))
                }
            }
            Query::MazeShows { query } => self.client.get(tvmaze::search_url(root, text(query)?)?),
            Query::MazeShow { id, seasons } => {
                let request = get(&format!("/shows/{id}"));
                if *seasons {
                    request.query(&[("embed", "seasons")])
                } else {
                    request
                }
            }
            Query::MazeEpisodes { id } => get(&format!("/seasons/{id}/episodes")),
            Query::MazeLookup { imdb } => {
                let digits = imdb.strip_prefix("tt")?;
                if !(7..=12).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                get("/lookup/shows").query(&[("imdb", imdb)])
            }
            Query::WikiPeople { query } => {
                let name = text(query)?.replace(['"', '\\'], " ");
                search(
                    format!("inlabel:\"{}\" haswbstatement:P31=Q5", name.trim()),
                    "12",
                )
            }
            Query::WikiCredits { id, director } => {
                if !wikidata::valid_id(id) {
                    return None;
                }
                let prop = if *director { "P57" } else { "P161" };
                let filter = wikidata::class_filter(MediaKind::Movie);
                search(
                    format!("haswbstatement:{prop}={id} haswbstatement:{filter}"),
                    "48",
                )
                .query(&[("srsort", "create_timestamp_desc")])
            }
            Query::WikiSeries { query } => {
                search(wikidata::search_query(MediaKind::Series, text(query)?), "8")
            }
            Query::WikiEntities { ids, aliases } => {
                if !(1..=12).contains(&ids.len()) || !ids.iter().all(|id| wikidata::valid_id(id)) {
                    return None;
                }
                let (props, languages) = if *aliases {
                    (
                        "labels|claims|aliases",
                        "zh-cn|zh-hans|zh|en|ja|zh-hant|zh-tw|zh-hk",
                    )
                } else {
                    ("labels|claims|descriptions", "zh-cn|zh-hans|zh|en|ja")
                };
                wiki().query(&[
                    ("action", "wbgetentities"),
                    ("ids", &ids.join("|")),
                    ("props", props),
                    ("languages", languages),
                ])
            }
            Query::BangumiEpisodes { id } => {
                get(&format!("/v0/episodes?subject_id={id}&type=0&limit=100"))
            }
            Query::BangumiRelated { id } => get(&format!("/v0/subjects/{id}/subjects")),
            Query::BangumiCalendar => get("/calendar"),
            Query::BangumiSearch { query } => {
                if matches!(query.as_str(), "." | "..") {
                    return None;
                }
                let mut url = Url::parse(&format!("{root}/search/subject")).ok()?;
                url.path_segments_mut().ok()?.push(text(query)?);
                self.client.get(url).query(&[("type", "2")])
            }
        };
        Some(if provider == MediaProvider::Tmdb {
            let key = &self.tmdb.as_ref()?.credential;
            tmdb_auth(
                request.query(&[("language", "zh-CN")]),
                if base == provider.base() { key } else { "" },
            )
        } else {
            request
        })
    }
}
