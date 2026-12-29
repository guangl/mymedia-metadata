use super::{Query, Result, Source, fail, rows, tmdb_image};
use crate::fields::{first, listed_episode, string, tmdb_episode};
use crate::providers::media::{MediaProvider, tvmaze::plain_summary};
use serde_json::{Value, json};

impl Query {
    pub(super) async fn add_episode(
        &self,
        source: &Source,
        work: &Value,
        fields: &mut Value,
        s: u32,
        e: u32,
    ) -> Result<()> {
        let ep = match self.provider {
            MediaProvider::Tmdb if !self.group.is_empty() => {
                self.grouped(source, s, e, fields).await?
            }
            MediaProvider::Bangumi => source.bangumi_episode(&self.id, s, e).await?,
            _ => self.numbered(source, s, e).await?,
        };
        fields["episodeAirDate"] = json!(first(&ep, &["air_date", "airdate"]));
        fields["episodeTitle"] = json!(self.title(&ep));
        fields["episodeSummary"] = json!(first(&ep, &["overview", "desc", "summary"]));
        if self.provider == MediaProvider::Tmdb {
            tmdb_episode(&ep, fields, &self.language);
            fields["runtime"] = ep["runtime"].clone();
        } else if self.provider == MediaProvider::Tvmaze {
            fields["episodeSummary"] = json!(plain_summary(&string(&fields["episodeSummary"])));
            if string(&work["id"]) == self.id
                && ep["season"] == s
                && ep["number"] == e
                && ep["type"] == "regular"
                && ep["_links"]["show"]
                    .get("href")
                    .is_none_or(|url| url == &format!("https://api.tvmaze.com/shows/{}", self.id))
            {
                fields["_tvmazeEpisode"] = json!(true);
            }
        }
        fields["still"] = if fields["_tvmazeEpisode"] == true {
            json!(first(&ep["image"], &["original", "medium"]))
        } else {
            json!(tmdb_image(&ep["still_path"]))
        };
        Ok(())
    }

    async fn grouped(&self, source: &Source, s: u32, e: u32, fields: &mut Value) -> Result<Value> {
        if self.group.len() > 128
            || !self
                .group
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(fail());
        }
        let order = e.checked_sub(1).ok_or_else(fail)?;
        let data = source
            .shared_checked(
                source.get(&format!("/tv/episode_group/{}", self.group)),
                &|_| true,
            )
            .await?;
        let season = rows(&data["groups"])
            .find(|g| g["order"] == s)
            .ok_or_else(fail)?;
        let row = rows(&season["episodes"])
            .find(|v| v["order"] == order)
            .ok_or_else(fail)?;
        fields["_groups"] = data["groups"].clone();
        fields["seasonTitle"] = season["name"].clone();
        Ok(row.clone())
    }

    async fn numbered(&self, source: &Source, s: u32, e: u32) -> Result<Value> {
        let tmdb = self.provider == MediaProvider::Tmdb;
        let id = &self.id;
        if self.batch && s != 0 && e != 0 && (!tmdb || self.language == "zh-CN") {
            let path = if tmdb {
                format!("/tv/{id}/season/{s}")
            } else {
                format!("/shows/{id}/episodes?specials=1")
            };
            if let Ok(data) = source.shared_checked(source.get(&path), &|_| true).await
                && let Some(row) = listed_episode(&data, tmdb, id, s, e)
            {
                return Ok(row);
            }
        }
        let path = if tmdb {
            format!("/tv/{id}/season/{s}/episode/{e}?append_to_response=translations")
        } else {
            format!("/shows/{id}/episodebynumber?season={s}&number={e}")
        };
        let row = source
            .shared_checked(source.get(&path), &|v| {
                !tmdb
                    || (v.get("season_number").is_none_or(|n| n == s)
                        && v.get("episode_number").is_none_or(|n| n == e))
            })
            .await
            .map_err(|error| self.episode_error(error))?;
        Ok((*row).clone())
    }
}
