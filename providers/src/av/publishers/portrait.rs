//! Match a profile only via an exact credit on the verified DVD page.
use super::{Page, Release, one, parse, request, selector, text, unique, verified};
use crate::av::{Identifier, poster};
use reqwest::{Client, Url};
use scraper::Html;
use serde_json::Value;

fn digits(id: &str) -> bool {
    (1..=12).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn profile(body: &str, release: &Release<'_>, name: &str) -> Option<String> {
    parse(body, release)?;
    let doc = Html::parse_document(body);
    if release.studio.cdn.is_none() {
        let link = unique(
            doc.select(&selector(
                "section.works-detail-content .works-info-main-actress a",
            ))
            .filter(|n| text(*n) == name),
        )?;
        let id = link
            .attr("href")?
            .strip_prefix("/idol/detail/")?
            .strip_suffix('/')?;
        if !digits(id) {
            return None;
        }
        let path = format!("/contents/idol/{id}/{id}-s.jpg");
        unique(
            doc.select(&selector(
                "section.works-detail-content img.works-info-profile-img",
            ))
            .filter(|img| img.attr("alt") == Some(name) && img.attr("src") == Some(&path)),
        )?;
        return Some(format!("https://www.i-dol.tv{path}"));
    }
    let work = one(doc.root_element(), "main .p-workPage").expect("already verified by parse");
    let page = Page { work, air: false };
    let link = unique(
        page.cast()?
            .select(&selector("a"))
            .filter(|n| text(*n) == name),
    )?;
    let id = link
        .attr("href")?
        .strip_prefix(&format!("https://{}/actress/detail/", release.studio.host))?;
    digits(id).then(|| id.to_owned())
}

pub(super) fn image(body: &str, namespace: &str, id: &str, name: &str) -> Option<String> {
    let doc = Html::parse_document(body);
    let main = unique(
        doc.select(&selector("main section"))
            .filter(|n| one(*n, ".p-profile__imgArea").is_some()),
    )?;
    if text(one(main, ".p-profile__title h2.top")?) != name {
        return None;
    }
    let prefix = format!("https://cdn.up-timely.com/image/{namespace}/actress_main/{id}/");
    let images = selector(".p-profile__imgArea img[data-src]");
    main.select(&images).find_map(|img| {
        let url = img.attr("data-src").expect("selected by data-src");
        let stem = url.strip_prefix(&prefix)?.strip_suffix(".jpg")?;
        ((8..=120).contains(&stem.len()) && stem.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then(|| url.to_owned())
    })
}

pub(in crate::av) async fn fallback(
    client: &Client,
    code: &Identifier,
    entry: &Value,
    id: i64,
) -> Option<Vec<u8>> {
    let release = verified(code, entry)?;
    let cast = release.cast.as_array()?;
    let actor = unique(cast.iter().filter(|row| row["id"].as_i64() == Some(id)))?;
    let name = actor["name_kanji"].as_str()?.trim();
    if id <= 0
        || name.is_empty()
        || cast.iter().filter(|row| row["name_kanji"] == name).count() != 1
    {
        return None;
    }
    let body = request(client, &release.url(), "text/html").await.ok()?;
    let target = profile(&body, &release, name)?;
    let address = if let Some(namespace) = release.studio.cdn {
        let url = Url::parse(&format!(
            "https://{}/actress/detail/{target}",
            release.studio.host
        ))
        .expect("fixed studio host and numeric profile ID");
        let html = request(client, &url, "text/html").await.ok()?;
        image(&html, namespace, &target, name)?
    } else {
        target
    };
    poster::download(
        client,
        Url::parse(&address).expect("verified publisher image URL"),
    )
    .await
    .map(|(_, bytes)| bytes)
}
