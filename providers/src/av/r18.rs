// Adapted for MyMedia from guangl/collect-metadata 4552833 (Apache-2.0).
use super::request;
use super::{names, poster, publishers};
use crate::av::Identifier;
use crate::collect::Source;
use crate::providers::{Failure, field_map};
use reqwest::{Client, Url};
use serde_json::Value;
use serde_json::json;

const NAME: &str = "R18.dev";

// The DVD endpoint can return a fuzzy hit (e.g. ABC-120 -> abc00012).
// Never use that hit to redirect the other providers to a different DVD.
pub(super) fn identifies(code: &Identifier, data: &Value) -> bool {
    let content = data["content_id"].as_str().unwrap_or_default();
    if let Some(dvd) = data["dvd_id"].as_str().filter(|s| !s.is_empty()) {
        return code.matches(dvd) || (!code.formatted.contains('-') && code.matches(content));
    }
    if code.matches(content) {
        return true;
    }
    let Some((prefix, digits)) = code.formatted.split_once('-') else {
        return false;
    };
    let normalized = content.to_ascii_uppercase();
    let body = normalized.trim_start_matches(|c: char| c.is_ascii_digit());
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && body.strip_prefix(prefix).is_some_and(|suffix| {
            suffix.len() >= digits.len()
                && suffix.trim_start_matches('0') == digits.trim_start_matches('0')
        })
}

pub(super) async fn lookup(client: &Client, code: &Identifier) -> Source {
    let endpoint = |kind: &str, value: &str| {
        Url::parse(&format!(
            "https://r18.dev/videos/vod/movies/detail/-/{kind}={value}/json"
        ))
        .unwrap()
    };
    let dvd_url = endpoint("dvd_id", &code.formatted);
    let dvd = fetch_json(client, &dvd_url).await.and_then(|data| {
        identifies(code, &data)
            .then_some(data)
            .ok_or(Failure::NotFound)
    });
    let content_id = match &dvd {
        Ok(data) => data["content_id"].as_str().filter(|value| {
            !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }),
        Err(_) => None,
    };
    let combined_url = endpoint("combined", content_id.unwrap_or(&code.compact));
    let combined = fetch_json(client, &combined_url).await.and_then(|data| {
        identifies(code, &data)
            .then_some(data)
            .ok_or(Failure::NotFound)
    });

    let (details, fallback) = match (&combined, &dvd) {
        (Ok(details), Ok(fallback)) => (details, fallback),
        (Ok(details), Err(_)) => (details, &Value::Null),
        (Err(_), Ok(fallback)) if content_id.is_some() => (&Value::Null, fallback),
        (Err(error @ (Failure::Unavailable(_) | Failure::Transient(_))), _) => {
            return Source::failure(NAME, &combined_url, error.clone());
        }
        (_, Err(error)) => return Source::failure(NAME, &dvd_url, error.clone()),
        _ => return Source::failure(NAME, &combined_url, Failure::format_changed()),
    };

    let fallback_names = |key: &str| names(fallback.get(key));
    let fallback_title = fallback["title"].clone();
    let fields = field_map([
        ("dvd_id", details["dvd_id"].clone()),
        (
            "content_id",
            value_or(&details["content_id"], &fallback["content_id"]),
        ),
        ("title_ja", details["title_ja"].clone()),
        ("title_en", value_or(&details["title_en"], &fallback_title)),
        (
            "release_date",
            value_or(&details["release_date"], &fallback["release_date"]),
        ),
        (
            "runtime_minutes",
            value_or(&details["runtime_mins"], &fallback["runtime_minutes"]),
        ),
        (
            "studio",
            value_or(&details["maker_name_en"], &fallback["maker"]["name"]),
        ),
        (
            "label",
            value_or(&details["label_name_en"], &fallback["label"]["name"]),
        ),
        (
            "series",
            value_or(&details["series_name_en"], &fallback["series"]["name"]),
        ),
        (
            "directors",
            value_or(
                &names(details.get("directors")),
                &json!(
                    fallback["director"]
                        .as_str()
                        .into_iter()
                        .collect::<Vec<_>>()
                ),
            ),
        ),
        (
            "actresses",
            value_or(
                &names(details.get("actresses")),
                &fallback_names("actresses"),
            ),
        ),
        ("actors", names(details.get("actors"))),
        (
            "genres",
            value_or(
                &names(details.get("categories")),
                &fallback_names("categories"),
            ),
        ),
        (
            "description",
            value_or(&details["comment_en"], &details["comment_ja"]),
        ),
        ("description_original", details["comment_ja"].clone()),
        (
            "cover_url",
            value_or(
                &details["jacket_full_url"],
                &fallback["images"]["jacket_image"],
            ),
        ),
        ("poster_url", details["jacket_thumb_url"].clone()),
        (
            "trailer_url",
            value_or(&details["sample_url"], &fallback["sample"]["high"]),
        ),
    ]);
    let has_details = combined.is_ok();
    let mut source = Source::found(
        NAME,
        if has_details { &combined_url } else { &dvd_url },
        fields,
        json!({"combined_json": details, "dvd_lookup_json": fallback}),
    );
    if let (Err(error), true) = (&combined, dvd.is_ok()) {
        source.status = "partial";
        source.note = Some(format!(
            "已取得番号查询资料。详细接口：{}",
            error.description()
        ));
    }
    source
}

fn value_or(preferred: &Value, fallback: &Value) -> Value {
    if preferred.is_null()
        || preferred.as_array().is_some_and(Vec::is_empty)
        || preferred
            .as_str()
            .is_some_and(|text| text.trim().is_empty())
    {
        fallback.clone()
    } else {
        preferred.clone()
    }
}

// Resolve only the verified actress row, never the first cast member or an arbitrary URL.
fn portrait_url(details: &Value, id: i64) -> Option<String> {
    let mut matches = details["actresses"]
        .as_array()?
        .iter()
        .filter(|row| row["id"].as_i64() == Some(id));
    let file = matches.next()?["image_url"].as_str()?;
    let stem = file.strip_suffix(".jpg")?;
    if id <= 0
        || matches.next().is_some()
        || stem.is_empty()
        || stem.len() > 100
        || matches!(stem, "nowprinting" | "noimage" | "unknown")
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(format!("https://pics.dmm.co.jp/mono/actjpgs/{file}"))
}

pub async fn actress_portrait(client: &Client, number: &str, id: i64) -> Option<Vec<u8>> {
    let code = Identifier::parse(number).ok()?;
    let details = if let Some(content) = poster::content_id(&code.formatted) {
        let url = Url::parse(&format!(
            "https://r18.dev/videos/vod/movies/detail/-/combined={content}/json"
        ))
        .expect("fixed host and alphanumeric content ID");
        match fetch_json(client, &url).await {
            Ok(value) if identifies(&code, &value) => value,
            Err(Failure::Transient(_) | Failure::Unavailable(_)) => return None,
            _ => lookup(client, &code).await.data["combined_json"].take(),
        }
    } else {
        lookup(client, &code).await.data["combined_json"].take()
    };
    if let Some(url) = portrait_url(&details, id)
        && let Some((_, bytes)) = poster::private_poster(client, &url).await
        && valid_portrait(&bytes)
    {
        return Some(bytes);
    }
    publishers::fallback(client, &code, &details, id)
        .await
        .filter(|b| valid_portrait(b))
}

fn valid_portrait(bytes: &[u8]) -> bool {
    imagesize::blob_size(bytes).is_ok_and(|s| {
        s.width >= 64
            && s.height >= 64
            && s.width <= s.height
            && s.height <= s.width.saturating_mul(3)
    })
}

async fn fetch_json(client: &Client, url: &Url) -> Result<Value, Failure> {
    let body = request(client, url, "application/json, text/html").await?;
    let data = serde_json::from_str::<Value>(&body).map_err(|_| Failure::format_changed())?;
    if data.is_null() {
        return Err(Failure::NotFound);
    }
    if data["content_id"].as_str().is_none() {
        return Err(Failure::format_changed());
    }
    Ok(data)
}

#[cfg(test)]
#[path = "../../../tests/unit/providers/av/r18/tests.rs"]
mod tests;
