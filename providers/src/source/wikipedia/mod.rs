//! Public Wikipedia fallbacks. Article links come only from verified providers.
use super::Source;

use reqwest::{RequestBuilder, header::USER_AGENT};
use scraper::Selector;
use serde_json::{Value, json};
use std::time::Duration;

mod chinese;
mod episode;
mod movie;
#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/wikipedia/tests.rs"]
mod tests;

fn selector(query: &'static str) -> Selector {
    Selector::parse(query).expect("valid static Wikipedia selector")
}

fn attribution(revision: u64, anchor: &str, language: &str) -> Value {
    json!({
        "url":format!("https://{language}.wikipedia.org/w/index.php?oldid={revision}#{anchor}"),
        "attribution":"Wikipedia contributors",
        "license":"CC BY-SA 4.0",
        "licenseUrl":"https://creativecommons.org/licenses/by-sa/4.0/",
        "translated":false
    })
}

impl Source {
    pub fn chinese_wikipedia() -> Self {
        Self::configured(
            "wikipedia",
            "zh",
            "tv".into(),
            "https://zh.wikipedia.org",
            String::new(),
        )
    }

    pub fn wikipedia() -> Self {
        Self::configured(
            "wikipedia",
            "en",
            "tv".into(),
            "https://en.wikipedia.org",
            String::new(),
        )
    }

    fn wikipedia_request(&self) -> RequestBuilder {
        self.get("/w/api.php")
            .header(
                USER_AGENT,
                "MyMedia/0.1 (https://github.com/guangl/my-media)",
            )
            .query(&[("formatversion", "2"), ("format", "json"), ("maxlag", "5")])
            .timeout(Duration::from_secs(3))
    }
}
