//! Read public supplements only by a verified external identifier.
use super::{Action, HTTP, NETWORK, Source, fetch_bytes};
use crate::fields::{string, valid_id};
use crate::providers::media::wikidata::claim_values;
use crate::source::detail::wikidata::{convert, languages};
pub(crate) use pages::{douban, tvdb};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::Semaphore;

mod pages;
#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/supplement/tests.rs"]
mod tests;

pub(crate) fn imdb_id(s: &str) -> bool {
    s.strip_prefix("tt")
        .is_some_and(|v| (7..=12).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()))
}

// Parse the one documented redirect but never follow an arbitrary Location.
async fn redirect(url: &str, prefix: &str) -> Option<String> {
    limited_redirect(&NETWORK, url, prefix).await
}

async fn limited_redirect(network: &Semaphore, url: &str, prefix: &str) -> Option<String> {
    if crate::peer_only() {
        return None;
    }

    let _permit = network.acquire().await.ok()?;
    let request = HTTP.get(url).timeout(Duration::from_secs(4));
    #[cfg(test)]
    let request = crate::tests::routed(request);
    let response = request.send().await.ok()?;
    if !response.status().is_redirection() {
        return None;
    }
    let key = response
        .headers()
        .get("location")?
        .to_str()
        .ok()?
        .strip_prefix(prefix)?;
    (!key.is_empty()
        && key.len() <= 180
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| key.to_owned())
}

async fn page(url: &str) -> Option<String> {
    let bytes = fetch_bytes(HTTP.get(url).timeout(Duration::from_secs(5)))
        .await
        .ok()?;
    String::from_utf8(bytes).ok()
}

fn unique<'a>(v: &'a Value, prop: &str) -> Option<&'a str> {
    let mut values = claim_values(v, prop);
    let key = values.next()?.as_str()?;
    values.all(|value| value == key).then_some(key)
}

fn links(item: &Value, provider: &str, id: &str, imdb: &str, movie: bool) -> Option<Value> {
    let prop = match provider {
        "tmdb" if movie => "P4947",
        "tmdb" => "P4983",
        "tvmaze" => "P8600",
        "bangumi" => "P5732",
        "wikidata" if item["id"] == id => "",
        _ => return None,
    };
    let linked = unique(item, "P345").filter(|s| imdb_id(s));
    if (!prop.is_empty() && unique(item, prop) != Some(id))
        || (!imdb.is_empty() && item["claims"].get("P345").is_some() && linked != Some(imdb))
    {
        return None;
    }
    Some(
        json!({"imdb":linked,"_tvdb":unique(item,"P4835"),"_tvmaze":unique(item,"P8600"),
        "_douban":unique(item,"P4529"),"original":claim_values(item,"P1476").find_map(|x|x["text"].as_str())}),
    )
}

impl Source {
    pub(crate) async fn tvdb(
        &self,
        id: &str,
        imdb: &str,
        coord: Option<(&str, &str)>,
    ) -> Option<Value> {
        if let Some(result) = self
            .remote(Action::Tvdb(
                id.into(),
                imdb.into(),
                coord.map(|(s, e)| (s.into(), e.into())),
            ))
            .await
        {
            return result.ok().flatten();
        }
        if !self.direct_public() {
            return None;
        }
        tvdb(id, imdb, &self.lang, coord).await
    }
    pub(crate) async fn douban(&self, id: &str, imdb: &str, movie: bool) -> Option<Value> {
        if let Some(result) = self
            .remote(Action::Douban(id.into(), imdb.into(), movie))
            .await
        {
            return result.ok().flatten();
        }
        if !self.direct_public() {
            return None;
        }
        douban(id, imdb, movie).await
    }

    pub(crate) fn direct_public(&self) -> bool {
        matches!(self.endpoint, Ok(None)) && self.base.starts_with("https://")
    }

    pub(crate) async fn by_imdb(
        &self,
        imdb: &str,
        known: &str,
        coord: Option<(&str, &str)>,
    ) -> Option<(String, Value)> {
        if let Some(result) = self
            .remote(Action::Maze(
                imdb.into(),
                known.into(),
                coord.map(|(s, e)| (s.into(), e.into())),
            ))
            .await
        {
            return result.ok().flatten();
        }
        if !self.direct_public() || self.name != "tvmaze" || !imdb_id(imdb) {
            return None;
        }
        let id = if valid_id("tvmaze", known) {
            known.to_owned()
        } else {
            let url = format!("https://api.tvmaze.com/lookup/shows?imdb={imdb}");
            redirect(&url, "https://api.tvmaze.com/shows/").await?
        };
        if !valid_id("tvmaze", &id) {
            return None;
        }
        let (s, e) = coord.unwrap_or_default();
        let fields = match self.detail(&id, s, e, "").await {
            Ok(fields) => fields,
            Err(_) if coord.is_some() => self.detail(&id, "", "", "").await.ok()?,
            Err(_) => return None,
        };
        (fields["imdb"] == imdb).then_some((id, fields))
    }

    pub(crate) async fn linked_fields(
        &self,
        wiki: &str,
        provider: &str,
        id: &str,
        imdb: &str,
        movie: bool,
    ) -> Option<Value> {
        if let Some(result) = self
            .remote(Action::LinkedFields(
                wiki.into(),
                provider.into(),
                id.into(),
                imdb.into(),
                movie,
            ))
            .await
        {
            return result.ok().flatten();
        }
        if !self.direct_public() || self.name != "wikidata" || !valid_id("wikidata", wiki) {
            return None;
        }
        let response = self
            .shared_checked(
                self.get(&format!("/wiki/Special:EntityData/{wiki}.json")),
                &|v| v["entities"][wiki]["id"] == wiki,
            )
            .await
            .ok()?;
        let entity = &response["entities"][wiki];
        let mut data = links(entity, provider, id, imdb, movie)?;
        let langs = languages(&self.lang);
        let label = |v: &Value| {
            langs.iter().find_map(|lang| {
                let text = v["labels"][lang]["value"].as_str()?;
                Some(if lang == "zh" && self.lang.starts_with("zh") {
                    convert(text, &self.lang)
                } else {
                    text.into()
                })
            })
        };
        data["title"] = json!(label(entity));
        let mut claims = Vec::new();
        for (key, prop) in [
            ("directors", "P57"),
            ("country", "P495"),
            ("language", "P364"),
            ("genres", "P136"),
            ("companies", "P272"),
            ("distributors", "P750"),
            ("actors", "P161"),
        ] {
            for child in claim_values(entity, prop)
                .filter_map(|v| v["id"].as_str())
                .filter(|v| valid_id("wikidata", v))
                .take(24)
            {
                claims.push((key, child));
            }
        }
        claims.truncate(48);
        let ids = claims.iter().map(|(_, v)| *v).collect::<Vec<_>>().join("|");
        if !ids.is_empty()
            && let Ok(labels) = self
                .shared(self.get("/w/api.php").query(&[
                    ("format", "json"),
                    ("action", "wbgetentities"),
                    ("ids", ids.as_str()),
                    ("props", "labels"),
                    ("languages", &langs.join("|")),
                ]))
                .await
        {
            for (key, child) in claims {
                let entry = &labels["entities"][child];
                if entry["id"] == child
                    && let Some(name) = label(entry)
                {
                    let old = string(&data[key]);
                    data[key] = json!(if old.is_empty() {
                        name
                    } else {
                        format!("{old}、{name}")
                    });
                }
            }
        }
        Some(data)
    }
}

// Series credits can be empty even when the season has a full cast.
impl Source {
    pub(crate) async fn season_cast(&self, id: &str, season: &str) -> Option<Value> {
        if let Some(result) = self
            .remote(Action::SeasonCast(id.into(), season.into()))
            .await
        {
            return result.ok().flatten();
        }
        if !self.direct_public() || self.name != "tmdb" || !valid_id("tmdb", id) {
            return None;
        }
        let n = season.parse::<u32>().ok()?;
        let data = self
            .shared_checked(self.get(&format!("/tv/{id}/season/{n}/credits")), &|v| {
                v["cast"].is_array()
            })
            .await
            .ok()?;
        let mut fields = json!({});
        super::detail::tmdb::people(&data, &mut fields);
        Some(fields)
    }
}

impl Source {
    pub(crate) async fn subject_staff(&self, id: &str) -> Option<Value> {
        if let Some(result) = self.remote(Action::Staff(id.into())).await {
            return result.ok().flatten();
        }
        if !self.direct_public() || self.name != "bangumi" || !valid_id("bangumi", id) {
            return None;
        }
        let data = self
            .shared_checked(
                self.get(&format!("/subjects/{id}/persons")),
                &Value::is_array,
            )
            .await
            .ok()?;
        let mut staff = json!({});
        for (key, roles) in [
            ("directors", &["导演", "总导演"][..]),
            ("studio", &["动画制作"][..]),
            ("writer", &["脚本"][..]),
        ] {
            let names = data
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| {
                    row["relation"]
                        .as_str()
                        .is_some_and(|role| roles.contains(&role))
                })
                .filter_map(|row| row["name"].as_str())
                .take(24)
                .collect::<Vec<_>>();
            if !names.is_empty() {
                staff[key] = json!(names.join("、"));
            }
        }
        Some(staff)
    }
}
