use super::{HTTP, Source, fail, first, string};
use crate::fields::valid_id;
use crate::fields::{anibt_series, complete_subject, normalized_title, number, usable, verified};
use crate::fields::{chinese_field, chinese_text};
use crate::source::Candidate;
use crate::source::Result;
use crate::source::{
    Action,
    remote::{merge, select},
};

use connectrpc::ConnectError;
use serde_json::{Value, json};

use std::time::Duration;

fn unique_match(hits: &[Candidate], title: &str, year: &str) -> Option<String> {
    let title = normalized_title(title);
    if title.is_empty() {
        return None;
    }
    let mut matches = hits.iter().filter(|hit| {
        (year.is_empty() || hit.year == year)
            && (normalized_title(&hit.title) == title || normalized_title(&hit.original) == title)
    });
    let first = matches.next()?;
    matches
        .all(|hit| hit.external_id == first.external_id)
        .then(|| first.external_id.clone())
}

impl Source {
    pub async fn anibt(&self, id: &str) -> Option<Value> {
        if let Some(result) = self.remote(Action::Anime { id: id.into() }).await {
            return result.ok().flatten();
        }

        if self.base != "https://api.bgm.tv/v0" || !valid_id("bangumi", id) {
            return None;
        }
        // Public endpoint. Never forward a provider token or personal RSS URL.
        let data = self
            .shared(HTTP.get(format!("https://anibt.net/api/seasons/anime?bgmId={id}")))
            .await
            .ok()?;
        anibt_series(&data, id)
    }

    pub async fn resolve(
        &self,
        existing: &str,
        title: &str,
        year: &str,
        anime: bool,
        unresolved: &mut Vec<Candidate>,
    ) -> Result<Option<String>> {
        if !existing.is_empty() {
            return Ok(Some(existing.to_owned()));
        }
        if self.name == "wikidata" {
            return Ok(None);
        }
        if let Some(result) = self
            .remote::<(Option<String>, Vec<Candidate>)>(Action::Identify {
                title: title.into(),
                year: year.into(),
                anime,
            })
            .await
        {
            let (id, hits) = result?;
            unresolved.extend(hits);
            return Ok(id);
        }
        let hits = self.candidates(title, year, anime).await?;
        let matched = unique_match(&hits, title, year);
        if matched.is_none() {
            unresolved.extend(hits);
        }
        Ok(matched)
    }

    // Season-relative numbers may restart on a later page. Never infer a
    // page from an episode number or accept a partial catalogue as unique.
    pub(super) async fn visit_episodes(
        &self,
        id: &str,
        special: bool,
        visit: &mut (dyn FnMut(u64, &Value) -> Result<()> + Send),
    ) -> Result<()> {
        let kind = u8::from(special);
        for offset in (0..10000_u64).step_by(100) {
            let page = match self
                .episode_document(
                    &format!("?subject_id={id}&type={kind}&limit=100&offset={offset}"),
                    Duration::from_secs(8),
                )
                .await
            {
                Ok(page) => page,
                Err(error)
                    if Self::transient(&error)
                        && offset == 0
                        && !special
                        && self.name == "bangumi"
                        && valid_id("bangumi", id) =>
                {
                    // Stay on the configured origin, including loopback fixtures.
                    // The public legacy endpoint takes no account credentials.
                    let base = self.base.strip_suffix("/v0").unwrap_or(&self.base);
                    let request = HTTP
                        .get(format!("{base}/subject/{id}?responseGroup=large"))
                        .timeout(Duration::from_secs(5));
                    let subject = self
                        .shared_checked(request, &|data| {
                            string(&data["id"]) == id && data["type"] == 2
                        })
                        .await?;
                    let rows = complete_subject(&subject, id).ok_or(error)?;
                    for (i, ep) in rows.into_iter().enumerate() {
                        visit(i as u64 + 1, ep)?;
                    }
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            let data = page["data"].as_array().ok_or_else(fail)?;
            for ep in data {
                if ep.get("type").is_none_or(|t| *t == kind)
                    && ep.get("subject_id").is_none_or(|v| string(v) == id)
                    && let Some(index) = number(ep, special)
                {
                    visit(index, ep)?;
                }
            }
            let end = offset + data.len() as u64;
            if page["total"]
                .as_u64()
                .map_or(data.len() < 100, |total| end >= total)
            {
                return Ok(());
            }
            if data.len() != 100 {
                return Err(fail());
            }
        }
        Err(fail())
    }

    pub(super) async fn bangumi_episode(
        &self,
        id: &str,
        season: u32,
        episode: u32,
    ) -> Result<Value> {
        let mut hit = None;
        let mut record = |index, ep: &Value| {
            if index == u64::from(episode) {
                if hit.is_some() {
                    return Err(ConnectError::failed_precondition(
                        "分集编号重复，无法唯一匹配",
                    ));
                }
                hit = Some(ep.clone());
            }
            Ok(())
        };
        let scan = self.visit_episodes(id, season == 0, &mut record);
        tokio::time::timeout(Duration::from_secs(24), scan)
            .await
            .map_err(|_| ConnectError::deadline_exceeded("分集列表响应超时"))??;
        hit.ok_or_else(|| {
            ConnectError::not_found(format!("分集表中没有第 {episode} 集，请核对条目和集号"))
        })
    }

    pub async fn supplement(
        &self,
        id: &str,
        season: &str,
        episode: &str,
        fields: &mut Value,
    ) -> Result<()> {
        let keys = [
            "title",
            "summary",
            "tags",
            "episodeAirDate",
            "episodeSummary",
            "episodeTitle",
            "bangumiScore",
            "bangumiVotes",
        ];
        if let Some(result) = self
            .remote::<Value>(Action::Supplement {
                id: id.into(),
                season: season.into(),
                episode: episode.into(),
                fields: select(fields, &keys),
            })
            .await
        {
            merge(fields, &result?, &keys);
            return Ok(());
        }

        if self.name != "bangumi" || !valid_id("bangumi", id) {
            return Err(fail());
        }
        let subject = self.shared(self.get(&format!("/subjects/{id}"))).await?;
        if subject.get("id").is_some_and(|v| string(v) != id) {
            return Err(fail());
        }
        fields["bangumiScore"] = subject["rating"]["score"].clone();
        fields["bangumiVotes"] = subject["rating"]["total"].clone();
        if !matches!(self.lang.as_str(), "zh" | "zh-CN" | "zh-Hans") {
            return Ok(());
        }
        for (key, value) in [
            ("title", string(&subject["name_cn"])),
            ("summary", string(&subject["summary"])),
            ("tags", crate::source::detail::names(&subject["tags"])),
        ] {
            if !value.is_empty()
                && (string(&fields[key]).is_empty()
                    || (key != "tags" && !chinese_field(fields, key) && chinese_text(&value)))
            {
                fields[key] = json!(value);
            }
        }
        if let (Ok(s), Ok(e)) = (season.parse::<u32>(), episode.parse::<u32>())
            && s > 0
            && e > 0
            && (!chinese_field(fields, "episodeSummary") || !chinese_field(fields, "episodeTitle"))
        {
            let ep = self.bangumi_episode(id, s, e).await?;
            if verified(fields, &ep, s) {
                let summary = first(&ep, &["desc", "summary"]);
                if string(&fields["episodeSummary"]).is_empty()
                    || (!chinese_field(fields, "episodeSummary") && chinese_text(&summary))
                {
                    fields["episodeSummary"] = json!(summary);
                }
                if !chinese_field(fields, "episodeTitle") && usable(&string(&ep["name_cn"])) {
                    fields["episodeTitle"] = ep["name_cn"].clone();
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/providers/source/collector/tests.rs"]
mod tests;
