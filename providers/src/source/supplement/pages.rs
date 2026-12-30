use super::{imdb_id, page, recent, redirect};
use crate::fields::{string, valid_id};
use crate::source::detail::wikidata::convert;
use chrono::NaiveDate;
use scraper::{ElementRef, Html, Selector};
use serde_json::{Map, Value, json};

fn select(css: &str) -> Selector {
    Selector::parse(css).expect("constant CSS selector")
}
fn text(el: ElementRef<'_>) -> String {
    el.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}
fn date(s: &str) -> Option<String> {
    NaiveDate::parse_from_str(s, "%B %e, %Y")
        .ok()
        .map(|d| d.to_string())
}
fn art(url: &str) -> bool {
    url.strip_prefix("https://artworks.thetvdb.com/banners/")
        .is_some_and(|path| {
            path.len() < 384
                && !path.contains("..")
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'-' | b'_'))
        })
}
fn show(html: &str, id: &str, lang: &str) -> Option<Value> {
    let doc = Html::parse_document(html);
    let mut data = json!({});
    for row in doc.select(&select("#series_basic_info li")) {
        let Some(label) = row.select(&select("strong")).next().map(text) else {
            continue;
        };
        let value = row
            .select(&select("span"))
            .map(text)
            .collect::<Vec<_>>()
            .join("、");
        match label.as_str() {
            "TheTVDB.com Series ID" => data["_id"] = json!(value),
            "First Aired" => data["date"] = json!(date(&value)),
            "Original Country" => data["country"] = json!(value),
            "Original Language" => data["language"] = json!(value),
            "Genres" => data["genres"] = json!(value),
            "Status" => data["status"] = json!(value),
            _ => (),
        }
    }
    if data["_id"] != id {
        return None;
    }
    for link in doc.select(&select("a[href]")) {
        if let Some(v) = link
            .attr("href")
            .expect("selected by href")
            .strip_prefix("https://www.imdb.com/title/")
        {
            let imdb = v.trim_end_matches('/');
            if imdb_id(imdb) {
                data["imdb"] = json!(imdb);
            }
        }
    }
    for tag in [
        if lang.starts_with("zh") {
            "zho"
        } else if lang.starts_with("ja") {
            "jpn"
        } else {
            "eng"
        },
        "eng",
        "jpn",
    ] {
        if let Some(el) = doc
            .select(&select(".change_translation_text"))
            .find(|el| el.attr("data-language") == Some(tag))
        {
            let title = el.attr("data-title").unwrap_or("").trim();
            let summary = el
                .select(&select("p"))
                .map(text)
                .collect::<Vec<_>>()
                .join("\n");
            for (key, value) in [("title", title), ("summary", summary.as_str())] {
                if string(&data[key]).is_empty() && !value.is_empty() {
                    data[key] = json!(if tag == "zho" {
                        convert(value, lang)
                    } else {
                        value.to_owned()
                    });
                }
            }
        }
    }
    for img in doc.select(&select("img")) {
        let Some(url) = img
            .attr("data-src")
            .or_else(|| img.attr("src"))
            .filter(|url| art(url))
        else {
            continue;
        };
        for (path, key) in [
            ("/posters/", "poster"),
            ("/fanart/", "backdrop"),
            ("/clearlogo/", "logo"),
        ] {
            if url.contains(path) && data[key].is_null() {
                data[key] = json!(url);
            }
        }
    }
    let mut actors = vec![];
    let mut roles = vec![];
    for el in doc.select(&select("#people-actor h3")).take(32) {
        if let Some(name) = el.text().map(str::trim).find(|s| !s.is_empty()) {
            actors.push(name);
        }
        if let Some(role) = el.select(&select("small")).next() {
            roles.push(text(role).trim_start_matches("as ").to_owned());
        }
    }
    data["actors"] = json!(actors.join("、"));
    data["characters"] = json!(roles.join("、"));
    Some(data)
}

fn episodes(html: &str, slug: &str) -> Option<Value> {
    let doc = Html::parse_document(html);
    let mut rows = Map::new();
    let prefix = format!("/series/{slug}/episodes/");
    for row in doc.select(&select("li.list-group-item")).take(10000) {
        let Some(label) = row.select(&select(".episode-label")).next().map(text) else {
            continue;
        };
        let Some(link) = row.select(&select("h4 a")).next() else {
            continue;
        };
        if !link.attr("href").is_some_and(|href| {
            href.strip_prefix(&prefix)
                .is_some_and(|n| valid_id("tvdb", n))
        }) {
            continue;
        }
        if rows.get(&label).is_some() {
            rows.insert(label, Value::Null);
            continue;
        }
        let air = row.select(&select("ul li")).find_map(|el| date(&text(el)));
        let summary = row
            .select(&select(".list-group-item-text p"))
            .map(text)
            .collect::<Vec<_>>()
            .join("\n");
        let still = row
            .select(&select("img"))
            .filter_map(|img| img.attr("data-src").or_else(|| img.attr("src")))
            .find(|url| art(url));
        rows.insert(label,json!({"episodeTitle":text(link),"episodeSummary":summary,"episodeAirDate":air,"still":still}));
    }
    (!rows.is_empty()).then_some(Value::Object(rows))
}

pub(crate) async fn tvdb(
    id: &str,
    imdb: &str,
    lang: &str,
    coord: Option<(&str, &str)>,
) -> Option<Value> {
    if !valid_id("tvdb", id) {
        return None;
    }
    let url = format!("https://thetvdb.com/dereferrer/series/{id}");
    let mut data = recent(&format!("{url}/{lang}"), async {
        let slug = redirect(&url, "https://thetvdb.com/series/").await?;
        let mut result = show(
            &page(&format!("https://thetvdb.com/series/{slug}")).await?,
            id,
            lang,
        )?;
        result["_slug"] = json!(slug);
        Some(result)
    })
    .await?;
    if !imdb.is_empty() && !data["imdb"].is_null() && data["imdb"] != imdb {
        return None;
    }
    if let Some((s, e)) = coord {
        let slug = data["_slug"]
            .as_str()
            .expect("cached show includes its validated slug");
        let all = format!("https://thetvdb.com/series/{slug}/allseasons/official");
        if let Some(rows) = recent(&all, async { episodes(&page(&all).await?, slug) }).await {
            let key = format!(
                "S{:02}E{:02}",
                s.parse::<u32>().ok()?,
                e.parse::<u32>().ok()?
            );
            if let Some(ep) = rows[&key].as_object() {
                for (key, value) in ep {
                    data[key] = value.clone();
                }
            }
        }
    }
    Some(data)
}

fn subject(html: &str, id: &str, imdb: &str, movie: bool) -> Option<Value> {
    let doc = Html::parse_document(html);
    if !doc
        .select(&select("#info"))
        .any(|el| el.text().any(|s| s.trim() == imdb))
    {
        return None;
    }
    let v: Value = doc
        .select(&select("script[type='application/ld+json']"))
        .filter_map(|el| serde_json::from_str::<Value>(&el.inner_html()).ok())
        .find(|v| {
            v["@type"] == if movie { "Movie" } else { "TVSeries" }
                && v["url"].as_str().is_some_and(|url| {
                    url.trim_start_matches("https://movie.douban.com") == format!("/subject/{id}/")
                })
        })?;
    let names = |key: &str| {
        v[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["name"].as_str().or(v.as_str()))
            .take(32)
            .collect::<Vec<_>>()
            .join("、")
    };
    Some(
        json!({"title":v["name"],"summary":v["description"],"genres":names("genre"),
        "actors":names("actor"),"directors":names("director"),"date":v["datePublished"],"imdb":imdb}),
    )
}

pub(crate) async fn douban(id: &str, imdb: &str, movie: bool) -> Option<Value> {
    if !valid_id("douban", id) || !imdb_id(imdb) {
        return None;
    }
    let url = format!("https://movie.douban.com/subject/{id}/");
    recent(&format!("{url}{imdb}/{movie}"), async {
        subject(&page(&url).await?, id, imdb, movie)
    })
    .await
}

#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/supplement/pages/tests.rs"]
mod tests;
