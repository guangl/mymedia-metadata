//! Local-only adapter. Paths, previous fields and storage handles never enter RPC.
use super::{Identifier, collect, credits::actress_sources, filename::private_code, poster};
use crate::{api::Endpoint, transfer::Query};
use crate::{
    collect::make_lookup,
    fields::{chinese_text, string},
    providers::{japanese, media::MediaKind},
};
use reqwest::Client;
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub trait Library: Sync {
    fn peer(&self) -> Option<&Endpoint>;
    fn patch(&self, record: &Value) -> Value;
    fn cover_info(&self, url: &str) -> impl Future<Output = (usize, usize, bool)> + Send;
    fn import_cover(&self, bytes: Vec<u8>) -> impl Future<Output = Option<String>> + Send;
}

pub fn private_summary(
    language: &str,
    translated: Option<&str>,
    fields: &Value,
    old: &Value,
) -> Option<String> {
    let previous = string(&old["summary"]);
    let raw = string(&fields["description"]);
    if language.starts_with("zh")
        && let Some(text) = [translated.unwrap_or_default(), &previous, &raw]
            .into_iter()
            .find(|s| chinese_text(s))
    {
        return Some(text.to_owned());
    }
    [
        string(&fields["description_original"]),
        string(&fields["description_ja"]),
        raw,
        previous,
    ]
    .into_iter()
    .find(|s| japanese(s) || chinese_text(s))
}

fn enrich(record: &Value, data: &mut Value, language: &str, old: &Value) {
    let fields = &record["fields"];
    if let Some(sources) = actress_sources(record) {
        data["_actressSources"] = sources;
    }
    // Compare counts per source. Joining names across languages would double-count
    // aliases, and taking the first source can turn a partial cast into a solo.
    if let Some(n) = record["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|source| {
            source["fields"]["actresses"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<HashSet<_>>()
                .len()
        })
        .max()
        .filter(|n| *n > 0)
    {
        data["performerCount"] = json!(n);
    }
    if let Some(original) = [
        &fields["title_original"],
        &fields["title_ja"],
        &old["original"],
    ]
    .into_iter()
    .map(string)
    .find(|s| !s.is_empty())
    {
        data["original"] = json!(original);
        data["title"] = json!(original);
    }
    if language.starts_with("zh")
        && let Some(title) = localized(record, "title", |s| !s.is_empty())
    {
        data["title"] = json!(title);
    }
}

fn localized<'a>(record: &'a Value, key: &str, valid: impl Fn(&str) -> bool) -> Option<&'a str> {
    record["sources"].as_array()?.iter().find_map(|source| {
        source["data"]["chinese_metadata"][key]
            .as_str()
            .map(str::trim)
            .filter(|s| valid(s))
    })
}

pub async fn private_movie(
    client: &Client,
    library: &impl Library,
    path: &Path,
    old: &Value,
    language: &str,
) -> Result<Option<(String, String, Value)>, &'static str> {
    let Some(number) = private_code(path) else {
        return Ok(None);
    };
    movie_by_number(client, library, number, old, language).await
}

// The provider request only needs the number. Keep the original path and
// library state out of the source aggregation step.
pub(crate) async fn lookup_number(client: &Client, number: &str) -> Result<Value, &'static str> {
    let code = Identifier::parse(number).map_err(|_| "番号格式无效")?;
    let sources = collect(client, &code).await;
    make_lookup(MediaKind::Av, &code.formatted, None, sources)
        .map(|lookup| lookup.record)
        .or(Err("番号资料解析失败"))
}

async fn movie_by_number(
    client: &Client,
    library: &impl Library,
    number: String,
    old: &Value,
    language: &str,
) -> Result<Option<(String, String, Value)>, &'static str> {
    let record = match library.peer() {
        Some(peer) => peer.transfer(Query::Private(number.clone())).await?,
        None => lookup_number(client, &number).await?,
    };
    let mut data = library.patch(&record);
    enrich(&record, &mut data, language, old);
    let fields = &record["fields"];
    if language.starts_with("zh") || language.starts_with("ja") {
        let translated = localized(&record, "description", chinese_text);
        let summary = private_summary(language, translated, fields, old);
        data["summary"] = json!(summary);
    }
    let selected = poster::choose(
        client,
        library,
        &number,
        string(&data["poster"]),
        string(&fields["poster_url"]),
        string(&old["poster"]),
    )
    .await;
    data["poster"] = json!(selected);
    if string(&data["title"]).is_empty()
        && string(&data["summary"]).is_empty()
        && string(&data["actors"]).is_empty()
    {
        return Err("番号来源暂无有效资料");
    }
    Ok(Some(("av".into(), number, data)))
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/av/movie/tests.rs"]
mod tests;
