use super::{Host, kind};
use crate::{
    fields::{string, valid_id},
    matching,
    source::Source,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::time::timeout;
pub(super) async fn enrich(
    host: &impl Host,
    library: &str,
    language: &str,
    provider: &str,
    id: &str,
    fields: &mut Value,
    force: bool,
) {
    let load = |name, key: String| async move {
        if !valid_id(name, &key) {
            return None;
        }
        timeout(Duration::from_secs(8), async {
            let mut src = host.source(name, language, "movie".into()).ok()?;
            src.batch = Some((library.to_owned(), Instant::now()));
            src.refresh = Some(force);
            src.detail(&key, "", "", "").await.ok()
        })
        .await
        .ok()
        .flatten()
    };
    matching::enrich(language, provider, id, fields, load).await;
}

#[derive(Clone, Copy)]
pub struct Preparation<'a> {
    pub library: &'a str,
    pub language: &'a str,
    pub provider: &'a str,
    pub id: &'a str,
    pub kind: &'a str,
    pub automatic: bool,
    pub chinese: bool,
}
pub async fn prepare(host: &impl Host, w: Preparation<'_>) -> Option<Value> {
    let mut data = if w.kind == "av" {
        let (_, id, fields) = host
            .private_movie(&format!("{}.mp4", w.id), &json!({}), w.language)
            .await
            .ok()??;
        if id != w.id {
            return None;
        }
        fields
    } else {
        let mut src = host
            .source(w.provider, w.language, kind(w.kind, "", ""))
            .ok()?;
        src.batch = Some((w.library.to_owned(), Instant::now()));
        src.detail(w.id, "", "", "").await.ok()?
    };
    if string(&data["title"]).is_empty() && string(&data["original"]).is_empty() {
        return None;
    }
    if w.provider == "tvmaze"
        && w.kind == "series"
        && w.chinese
        && let Ok(Some(title)) = tokio::time::timeout(
            Duration::from_secs(5),
            host.attach(Source::series_wikidata(w.language))
                .series_title(w.id, &data),
        )
        .await
    {
        if string(&data["original"]).is_empty() {
            data["original"] = data["title"].clone();
        }
        data["title"] = json!(title);
        data["_titleLocale"] = json!(w.language);
    }
    if w.kind == "movie" && w.automatic {
        enrich(
            host, w.library, w.language, w.provider, w.id, &mut data, false,
        )
        .await;
    }

    if let Some(url) = data["poster"].as_str()
        && let Some(poster) = host.import_cover(url).await
    {
        if w.kind == "movie"
            && let Some(small) = crate::artwork::preview(url)
        {
            data["_preview"] = json!(small);
        }
        data["poster"] = json!(poster);
    }
    Some(data)
}

pub fn preparation_key(lib: &str, lang: &str, provider: &str, id: &str) -> String {
    // Earlier private candidates had only a merged, localized cast string.
    let namespace = match provider {
        "av" => "work-av3",
        "series:tvmaze" => "work-series-v2",
        "wikidata" | "tmdb" => "work-linked-v1",
        _ => "work",
    };
    format!("{namespace}:{lib}:{lang}:{provider}:{id}")
}

impl Preparation<'_> {
    pub fn cache_provider(&self) -> String {
        // TMDB film and TV identifiers occupy different namespaces. A fixed source
        // must never read a candidate prepared under an automatic library policy.
        match (self.kind, self.automatic) {
            ("movie", false) | ("series", _) => format!("{}:{}", self.kind, self.provider),
            _ => self.provider.to_owned(),
        }
    }
    pub fn cacheable(&self, data: &Value, local_poster: bool) -> bool {
        !(self.kind == "movie" && self.automatic && (matching::missing(data) || !local_poster))
    }
}
