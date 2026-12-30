//! One verified publisher per release. A filename prefix never selects a site.
use super::{Identifier, poster, request};
use crate::{
    collect::Source,
    fields::chinese_text,
    providers::{Failure, field_map, japanese, text},
};
use chrono::NaiveDate;
use reqwest::{Client, Url};
use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

mod portrait;

#[cfg(test)]
#[path = "../../../../tests/unit/providers/av/publishers/tests.rs"]
mod tests;

struct Studio {
    name: &'static str,
    host: &'static str,
    // The shared publisher CDN namespaces profile IDs per studio.
    cdn: Option<&'static str>,
}

fn studio(maker: &str) -> Option<Studio> {
    let (name, host, cdn) = match maker {
        "S1 NO.1 STYLE" => ("S1", "s1s1s1.com", Some("2")),
        "MOODYZ" => ("MOODYZ", "moodyz.com", Some("30")),
        "Idea Pocket" => ("Idea Pocket", "ideapocket.com", Some("4")),
        "MADONNA" => ("MADONNA", "madonna-av.com", Some("10")),
        "Attackers" => ("Attackers", "attackers.net", Some("15")),
        "PREMIUM" => ("PREMIUM", "premium-beauty.com", Some("8")),
        "Aircontrol" => ("Aircontrol", "www.i-dol.tv", None),
        _ => return None,
    };
    Some(Studio { name, host, cdn })
}

struct Release<'a> {
    number: String,
    title: &'a str,
    studio: Studio,
    cast: &'a Value,
}

impl Release<'_> {
    fn url(&self) -> Url {
        let number = if self.studio.cdn.is_none() {
            format!("{}/", self.number.to_ascii_lowercase())
        } else {
            self.number.clone()
        };
        Url::parse(&format!(
            "https://{}/works/detail/{number}",
            self.studio.host
        ))
        .unwrap()
    }
}

fn verified<'a>(code: &Identifier, entry: &'a Value) -> Option<Release<'a>> {
    let (prefix, digits) = code.formatted.split_once('-')?;
    if !(2..=8).contains(&prefix.len())
        || !prefix.bytes().all(|c| c.is_ascii_uppercase())
        || !(3..=5).contains(&digits.len())
        || !digits.bytes().all(|c| c.is_ascii_digit())
        // Digital and DVD entries can use the padded and compact product IDs respectively.
        || (entry["content_id"] != poster::content_id(&code.formatted).expect("validated DVD prefix and digits")
            && entry["content_id"] != code.compact)
        || entry["dvd_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && !code.matches(s))
    {
        return None;
    }
    let studio = studio(entry["maker_name_en"].as_str()?)?;
    let title = entry["title_ja"].as_str()?;
    (japanese(title) || chinese_text(title)).then(|| Release {
        number: format!("{prefix}{digits}"),
        title,
        studio,
        cast: &entry["actresses"],
    })
}

fn release<'a>(code: &Identifier, record: &'a Value) -> Option<Release<'a>> {
    let source = record["sources"]
        .as_array()?
        .iter()
        .find(|s| s["provider"] == "R18.dev" && s["status"] == "ok")?;
    verified(code, &source["data"]["combined_json"])
}

fn selector(css: &'static str) -> Selector {
    Selector::parse(css).expect("valid static publisher selector")
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let value = values.next()?;
    values.next().is_none().then_some(value)
}

fn one<'a>(node: ElementRef<'a>, css: &'static str) -> Option<ElementRef<'a>> {
    unique(node.select(&selector(css)))
}

fn normalized(value: &str) -> String {
    value.nfkc().filter(|c| c.is_alphanumeric()).collect()
}

fn matches_title(title: &str, release: &Release<'_>, names: &[String]) -> bool {
    let title = normalized(title);
    let original = normalized(release.title);
    if title.chars().count() < 8 {
        // Some short titles include the performer only in the catalogue.
        return title.chars().count() >= 5
            && names.len() == 1
            && release.cast.as_array().is_some_and(|cast| {
                cast.len() == 1
                    && cast[0]["name_kanji"] == names[0]
                    && original == format!("{title}{}", normalized(&names[0]))
            });
    }
    if original.starts_with(&title) {
        return true;
    }
    // A single black circle in a long catalogue title can mask one character.
    let masked: Vec<_> = release
        .title
        .nfkc()
        .filter(|c| c.is_alphanumeric() || *c == '●')
        .collect();
    let len = title.chars().count();
    len >= 24
        && masked.len() >= len
        && masked[..len].iter().filter(|c| **c == '●').count() == 1
        && title.chars().zip(masked).all(|(a, b)| a == b || b == '●')
}

struct Page<'a> {
    work: ElementRef<'a>,
    air: bool,
}

impl<'a> Page<'a> {
    fn row(&self, key: &str) -> Option<ElementRef<'a>> {
        if self.air {
            let label = unique(
                self.work
                    .select(&selector(".works-info > dl > dt.works-info-def"))
                    .filter(|n| text(*n) == key),
            )?;
            return label
                .next_siblings()
                .find_map(ElementRef::wrap)
                .filter(|n| n.value().name() == "dd");
        }
        let row = unique(
            self.work
                .select(&selector(".p-workPage__table > .item"))
                .filter(|n| one(*n, ":scope > .th").is_some_and(|label| text(label) == key)),
        )?;
        one(row, ":scope > .td")
    }

    fn dvd(&self, key: &str) -> Option<String> {
        let elements = selector(if self.air {
            ":scope > .works-info-desc-tx"
        } else {
            ":scope > .item > p"
        });
        let value = unique(
            self.row(key)?
                .select(&elements)
                .filter(|n| one(*n, ":scope > span").is_some_and(|label| text(label) == "DVD")),
        )?;
        text(value).strip_prefix("DVD ").map(str::to_owned)
    }

    fn cast(&self) -> Option<ElementRef<'a>> {
        if self.air {
            one(self.work, ".works-info-main-actress")
        } else {
            self.row("女優")
        }
    }

    fn links(node: Option<ElementRef<'a>>) -> Vec<String> {
        node.into_iter()
            .flat_map(|n| n.select(&selector("a")).map(text).collect::<Vec<_>>())
            .filter(|v| !v.is_empty() && v.len() <= 200)
            .collect()
    }

    fn summary(&self, title: &str) -> Option<String> {
        let paragraph = one(
            self.work,
            if self.air {
                ":scope > .works-info-comment"
            } else {
                ":scope > p.p-workPage__text"
            },
        )?;
        if paragraph
            .select(&selector("a, script, style, template, [hidden]"))
            .next()
            .is_some()
        {
            return None;
        }
        let summary = text(paragraph);
        ((16..=4000).contains(&summary.chars().count())
            && japanese(&summary)
            && !summary.contains("://")
            && normalized(&summary) != normalized(title))
        .then_some(summary)
    }
}

fn parse(body: &str, release: &Release<'_>) -> Option<Source> {
    let doc = Html::parse_document(body);
    let air = release.studio.cdn.is_none();
    let work = one(
        doc.root_element(),
        if air {
            "section.works-detail-content .works-info-tx-content"
        } else {
            "main .p-workPage"
        },
    )?;
    let page = Page { work, air };
    let title = text(one(
        work,
        if air {
            ".works-info-main-ttl"
        } else {
            ":scope > h2.p-workPage__title"
        },
    )?);
    let names = Page::links(page.cast());
    if page.dvd("品番")? != release.number || !matches_title(&title, release, &names) {
        return None;
    }
    let date = page
        .row("発売日")
        .and_then(|n| NaiveDate::parse_from_str(&text(n), "%Y年%m月%d日").ok())
        .map(|d| d.to_string());
    let minutes = page
        .dvd("収録時間")
        .and_then(|s| s.strip_suffix('分')?.parse::<u32>().ok())
        .filter(|m| (1..=1440).contains(m));
    let director = page.row("監督").map(text).filter(|s| {
        !s.is_empty()
            && s.len() <= 200
            && !matches!(s.as_str(), "-" | "---" | "----" | "―" | "不明")
    });
    let summary = page.summary(&title);
    let fields = field_map([
        ("title_ja", json!(title)),
        ("release_date", json!(date)),
        ("runtime_minutes", json!(minutes)),
        ("description_original", json!(summary)),
        ("description", json!(summary)),
        ("directors", json!(director.into_iter().collect::<Vec<_>>())),
        ("actresses", json!(names)),
        ("genres", json!(Page::links(page.row("ジャンル")))),
        ("series", json!(page.row("シリーズ").map(text))),
        ("label", json!(page.row("レーベル").map(text))),
    ]);
    Some(Source::found(
        release.studio.name,
        &release.url(),
        fields,
        json!({"dvd":release.number}),
    ))
}

pub(super) async fn lookup(client: &Client, code: &Identifier, source: &Source) -> Option<Source> {
    if source.provider != "R18.dev" || source.status != "ok" {
        return None;
    }
    let release = verified(code, &source.data["combined_json"])?;
    let url = release.url();
    let result = request(client, &url, "text/html")
        .await
        .and_then(|html| parse(&html, &release).ok_or_else(Failure::format_changed));
    Some(result.unwrap_or_else(|e| Source::failure(release.studio.name, &url, e)))
}

pub async fn summary(client: &Client, code: &Identifier, record: &Value) -> Option<String> {
    let release = release(code, record)?;
    let body = request(client, &release.url(), "text/html").await.ok()?;
    let source = parse(&body, &release)?;
    let summary = source
        .fields
        .get("description_original")
        .and_then(Value::as_str)?;
    tracing::info!("已从发行方补全同一版本的日文简介");
    Some(summary.to_owned())
}

pub(super) use portrait::fallback;
