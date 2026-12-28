//! A season-specific page must link back to the same Wikidata season.
use super::episode::{table_summary, text};
use super::selector;
use crate::fields::usable;
use crate::fields::{chinese_text, string};
use crate::source::Source;
use crate::source::detail::wikidata::convert;
use crate::source::{
    Action,
    remote::{episode_fields, merge},
};
use chrono::NaiveDate;
use scraper::Html;
use serde_json::{Value, json};

pub(super) fn season_summary(
    page: &Value,
    item: &str,
    title: &str,
    fields: &Value,
    season: u32,
    episode: u32,
) -> Option<(String, Value)> {
    let revision = page["revid"].as_u64().filter(|n| *n > 0)?;
    if page["title"] != title
        || page["properties"]["wikibase_item"] != item
        || page["properties"].get("disambiguation").is_some()
        || page.get("redirect").is_some()
    {
        return None;
    }
    let html = page["text"].as_str().filter(|s| s.len() <= 512 * 1024)?;
    let doc = Html::parse_fragment(html);
    let tables_selector = selector("table.wikiepisodetable");
    let mut tables = doc.select(&tables_selector);
    let table = tables.next()?;
    if tables.next().is_some() {
        return None;
    }
    let (summary, source) = table_summary(table, fields, season, episode, revision, "zh")?;
    if !chinese_text(&summary)
        || table
            .select(&selector(".shortSummaryText"))
            .filter(|node| text(*node) == summary)
            .take(2)
            .count()
            != 1
    {
        return None;
    }
    Some((summary, source))
}

impl Source {
    pub async fn supplement_chinese_episode(
        &self,
        wiki: &Source,
        maze: &str,
        fields: &mut Value,
        season: &str,
        episode: &str,
    ) -> Option<()> {
        if let Some(result) = self
            .remote::<Option<Value>>(Action::Chinese {
                maze: maze.into(),
                locale: wiki.lang.clone(),
                season: season.into(),
                episode: episode.into(),
                fields: episode_fields(fields),
            })
            .await
        {
            merge(
                fields,
                &result.ok()??,
                &["episodeSummary", "_episodeSummarySource"],
            );
            return Some(());
        }

        let season = season.parse::<u32>().ok().filter(|n| *n > 0)?;
        let episode = episode.parse::<u32>().ok().filter(|n| *n > 0)?;
        let date = |k: &str| NaiveDate::parse_from_str(fields[k].as_str()?, "%Y-%m-%d").ok();
        let episode_title = fields["episodeTitle"].as_str()?;
        if self.name != "wikipedia"
            || self.lang != "zh"
            || fields["_tvmazeEpisode"] != true
            || !string(&fields["episodeSummary"]).is_empty()
            || !usable(episode_title)
            || !chinese_text(episode_title)
            || date("episodeAirDate")? < date("date")?
        {
            return None;
        }
        let (item, title) = wiki.chinese_season(maze, fields, season).await?;
        let data = self
            .shared(self.wikipedia_request().query(&[
                ("action", "parse"),
                ("page", &title),
                ("prop", "text|revid|properties"),
            ]))
            .await
            .ok()?;
        let (summary, mut source) =
            season_summary(&data["parse"], &item, &title, fields, season, episode)?;
        let localized = convert(&summary, &wiki.lang);
        if localized != summary {
            source["converted"] = json!(true);
        }
        fields["episodeSummary"] = json!(localized);
        fields["_episodeSummarySource"] = source;
        Some(())
    }
}
