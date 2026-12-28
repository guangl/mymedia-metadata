//! Recover missing original copy only for a release verified by its publisher.
use super::request;
use crate::providers::text;
use crate::{av::Identifier, providers::japanese};
use reqwest::{Client, Url};
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

#[cfg(test)]
#[path = "../../../../tests/unit/providers/av/s1/tests.rs"]
mod tests;

struct Release<'a> {
    number: String,
    title: &'a str,
}

fn release<'a>(code: &Identifier, record: &'a Value) -> Option<Release<'a>> {
    let (prefix, digits) = code.formatted.split_once('-')?;
    if !(2..=8).contains(&prefix.len())
        || !prefix.bytes().all(|c| c.is_ascii_uppercase())
        || !(3..=5).contains(&digits.len())
        || !digits.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    // Require studio, title and exact content ID from one verified response.
    // A filename prefix alone must not trigger a request to a different site.
    let source = record["sources"]
        .as_array()?
        .iter()
        .find(|s| s["provider"] == "R18.dev" && s["status"] == "ok")?;
    let entry = &source["data"]["combined_json"];
    if entry["maker_name_en"] != "S1 NO.1 STYLE"
        || entry["content_id"] != format!("{}{digits:0>5}", prefix.to_ascii_lowercase())
    {
        return None;
    }
    let title = entry["title_ja"].as_str()?;
    japanese(title).then(|| Release {
        number: format!("{prefix}{digits}"),
        title,
    })
}

fn selector(css: &'static str) -> Selector {
    Selector::parse(css).expect("valid static publisher selector")
}

fn one<'a>(node: ElementRef<'a>, css: &'static str) -> Option<ElementRef<'a>> {
    let selector = selector(css);
    let mut matches = node.select(&selector);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn normalized(value: &str) -> String {
    value.nfkc().filter(|c| c.is_alphanumeric()).collect()
}

fn parse(body: &str, release: &Release<'_>) -> Option<String> {
    let doc = Html::parse_document(body);
    let work = one(doc.root_element(), "main .p-workPage")?;
    let title = normalized(&text(one(work, ":scope > h2.p-workPage__title")?));
    // The catalogue may append the cast to the publisher's original title.
    if title.chars().count() < 8 || !normalized(release.title).starts_with(&title) {
        return None;
    }
    let rows = selector(".p-workPage__table > .item");
    let mut numbers = work
        .select(&rows)
        .filter(|row| one(*row, ":scope > .th").is_some_and(|label| text(label) == "品番"));
    let row = numbers.next()?;
    if numbers.next().is_some() {
        return None;
    }
    let formats = selector(":scope > .td > .item > p");
    let mut dvd = row
        .select(&formats)
        .filter(|p| one(*p, ":scope > span").is_some_and(|label| text(label) == "DVD"));
    if text(dvd.next()?)
        .split_whitespace()
        .ne(["DVD", &release.number])
        || dvd.next().is_some()
    {
        return None;
    }
    let paragraph = one(work, ":scope > p.p-workPage__text")?;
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
        && normalized(&summary) != title)
        .then_some(summary)
}

pub async fn summary(client: &Client, code: &Identifier, record: &Value) -> Option<String> {
    let release = release(code, record)?;
    let url = Url::parse(&format!(
        "https://s1s1s1.com/works/detail/{}",
        release.number
    ))
    .expect("publisher URL uses only the verified alphanumeric number");
    let body = request(client, &url, "text/html").await.ok()?;
    let summary = parse(&body, &release)?;
    tracing::info!("已从发行方补全同一版本的日文简介");
    Some(summary)
}
