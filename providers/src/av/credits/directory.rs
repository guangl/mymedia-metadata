//! Fetch the public roster as a whole. Never include library or title data in requests.
use super::{CreditNames, Evidence, valid};
#[cfg(test)]
use crate::av::tests::request;
use crate::fields::chinese_text;
#[cfg(not(test))]
use crate::providers::request;
use ferrous_opencc::{OpenCC, config::BuiltinConfig};
use reqwest::{Client, Url};
use scraper::{Html, Selector};
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};
use tokio::time::{Duration, sleep};

impl CreditNames {
    pub fn with_directory(mut self, directory: &Self) -> Self {
        for (alias, name) in &directory.aliases {
            self.aliases
                .entry(alias.clone())
                .or_insert_with(|| name.clone());
        }
        self
    }

    pub async fn directory(client: &Client) -> Option<Self> {
        let (zh, ja) = pages(client).await?;
        roster(&zh, &ja)
    }
}

async fn pages(client: &Client) -> Option<(String, String)> {
    let zh = Url::parse("https://aduo.com.tw/talents?lang=zh-TW").expect("static directory URL");
    let ja = Url::parse("https://aduo.com.tw/talents?lang=ja").expect("static directory URL");
    tokio::try_join!(
        request(client, &zh, "text/html"),
        request(client, &ja, "text/html")
    )
    .ok()
}

fn cards(html: &str) -> BTreeMap<String, String> {
    let selector = Selector::parse("a.creator-wall-link[title][href]").unwrap();
    Html::parse_document(html)
        .select(&selector)
        .filter_map(|card| {
            let path = card
                .attr("href")
                .expect("selected by href")
                .strip_prefix("/talent?slug=")?;
            let name = card.attr("title").expect("selected by title").trim();
            (!path.is_empty() && valid(name)).then(|| (path.to_owned(), name.to_owned()))
        })
        .collect()
}

pub(super) fn roster(zh: &str, ja: &str) -> Option<CreditNames> {
    let mut result = CreditNames::default();
    let original = cards(ja);
    for (slug, name) in cards(zh) {
        if let Some(raw) = original.get(&slug)
            && chinese_text(&name)
            && !name.contains(['<', '>', '&'])
        {
            let simplified = simplify(&name);
            for alias in [raw, &name, &simplified] {
                result.insert(false, alias, &simplified);
            }
        }
    }
    (!result.aliases.is_empty()).then_some(result)
}

pub(super) fn simplify(text: &str) -> String {
    static SIMPLIFIED: LazyLock<OpenCC> =
        LazyLock::new(|| OpenCC::from_config(BuiltinConfig::T2s).expect("embedded T2S"));
    SIMPLIFIED.convert(text)
}

impl Evidence {
    /// All downloads use fixed public categories, never names from the library.
    pub async fn discover(client: &Client) -> (Self, bool) {
        let mut found = Self::default();
        let mut complete = false;
        if let Some((zh, ja)) = pages(client).await {
            let original = cards(&ja);
            for (slug, name) in cards(&zh) {
                if let Some(raw) = original.get(&slug)
                    && chinese_text(&name)
                {
                    found.add(
                        false,
                        raw,
                        &name,
                        &format!("https://aduo.com.tw/talent?slug={slug}"),
                    );
                    complete = true;
                }
            }
        }
        let mut wiki = Self::default();
        for category in ["監督", "男優", "女優"] {
            if wiki.category(client, category).await.is_none() {
                complete = false;
                break;
            }
            sleep(Duration::from_secs(2)).await;
        }
        found.supplement(wiki);
        (found, complete)
    }

    async fn category(&mut self, client: &Client, category: &str) -> Option<()> {
        let mut continuation = Value::Null;
        for _ in 0..30 {
            let mut url =
                Url::parse("https://ja.wikipedia.org/w/api.php").expect("static directory URL");
            url.query_pairs_mut().extend_pairs([
                ("action", "query"),
                ("generator", "categorymembers"),
                ("gcmtitle", &format!("Category:日本のAV{category}")),
                ("gcmnamespace", "0"),
                ("gcmlimit", "500"),
                ("prop", "langlinks"),
                ("lllang", "zh"),
                ("lllimit", "500"),
                ("format", "json"),
                ("formatversion", "2"),
            ]);
            if let Some(params) = continuation.as_object() {
                for param in ["continue", "gcmcontinue", "llcontinue"] {
                    if let Some(value) = params.get(param) {
                        url.query_pairs_mut().append_pair(param, value.as_str()?);
                    }
                }
                sleep(Duration::from_secs(2)).await;
            }
            let response = request(client, &url, "application/json").await.ok()?;
            let mut page: Value = serde_json::from_str(&response).ok()?;
            self.read_page(category == "監督", &page)?;
            continuation = page["continue"].take();
            if continuation.is_null() {
                return Some(());
            }
        }
        None
    }

    pub(super) fn read_page(&mut self, director: bool, page: &Value) -> Option<()> {
        for person in page["query"]["pages"].as_array()? {
            let link = &person["langlinks"][0];
            if link["lang"] != "zh" || person["ns"] != 0 {
                continue;
            }
            let (Some(id), Some(raw), Some(name)) = (
                person["pageid"].as_u64(),
                person["title"].as_str(),
                link["title"].as_str(),
            ) else {
                continue;
            };
            let raw = raw
                .strip_suffix(if director {
                    " (AV監督)"
                } else {
                    " (AV男優)"
                })
                .or_else(|| (!director).then(|| raw.strip_suffix(" (AV女優)")).flatten())
                .unwrap_or(raw);
            let name = name.split(" (").next().unwrap_or_default();
            self.add(
                director,
                raw,
                name,
                &format!("https://ja.wikipedia.org/?curid={id}"),
            );
        }
        Some(())
    }
}
