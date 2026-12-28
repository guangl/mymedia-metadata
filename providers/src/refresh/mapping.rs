use super::{Host, Job, Sidecar, chapters};
use crate::{fields::string, mapping::episode, source::Result as LookupResult};
use chrono::NaiveDate;
use connectrpc::ConnectError;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    library_id: String,
    season: u32,
    episode: u32,
    tmdb: u32,
    tmdb_season: u32,
    tmdb_episode: u32,
    bangumi: u32,
    bangumi_episode: u32,
    #[serde(deserialize_with = "date")]
    air: NaiveDate,
    #[serde(default, deserialize_with = "reviewed_date")]
    bangumi_air: Option<NaiveDate>,
}

fn reviewed_date<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<NaiveDate>, D::Error> {
    date(d).map(Some)
}

fn date<'de, D: serde::Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
    String::deserialize(d)?
        .parse()
        .map_err(serde::de::Error::custom)
}

type LinkMap = HashMap<(String, u32, u32, u32), Link>;

pub(super) fn parse(bytes: &[u8]) -> Option<LinkMap> {
    let mut links = LinkMap::new();
    for row in serde_json::from_slice::<Vec<Link>>(bytes).ok()? {
        let key = (row.library_id.clone(), row.tmdb, row.season, row.episode);
        if row.library_id.is_empty()
            || [
                row.tmdb,
                row.episode,
                row.tmdb_episode,
                row.bangumi,
                row.bangumi_episode,
            ]
            .contains(&0)
            || links.insert(key, row).is_some()
        {
            return None;
        }
    }
    Some(links)
}

#[derive(Default)]
pub struct Links(LinkMap);
impl Links {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        parse(bytes).map(Self)
    }
}
// A file identity takes precedence over a season-wide rule. Never silently
// fall through to a different episode if a reviewed upstream link disappears.
pub(super) fn lookup<'a>(
    job: &Job,
    links: impl FnOnce() -> &'a Links,
) -> LookupResult<Option<Link>> {
    if job.kind != "anime"
        || job.fields["mediaType"] == "movie"
        || !string(&job.fields["groupId"]).is_empty()
    {
        return Ok(None);
    }
    let (Some(tmdb), Ok(season), Ok(episode)) = (
        job.tmdb_hint().and_then(|id| id.parse::<u32>().ok()),
        job.season.parse(),
        job.episode.parse(),
    ) else {
        return Ok(None);
    };
    if !job.automatic && !matches!(job.provider.as_str(), "tmdb" | "bangumi") {
        return Ok(None);
    }
    if job.provider == "tmdb" && job.external_id != tmdb.to_string() {
        return Ok(None);
    }
    let link = if let Some(data) = &job.identification {
        let target = episode::reviewed_target(data, tmdb).ok_or_else(|| {
            ConnectError::failed_precondition(
                "已核对的 Bangumi 分集不再唯一对应当前 TMDB 作品，请复核映射",
            )
        })?;
        serde_json::from_value(
            json!({"library_id":job.library_id,"tmdb":tmdb,"season":season,"episode":episode,
            "tmdb_season":target["season"],"tmdb_episode":target["episode"],"air":data["air"],
            "bangumi":data["bangumi"],"bangumi_episode":data["bangumi_episode"]}),
        )
        .map_err(|_| ConnectError::failed_precondition("分集映射缺少编号或日期"))?
    } else if let Some(local) = links()
        .0
        .get(&(job.library_id.clone(), tmdb, season, episode))
    {
        local.clone()
    } else {
        return Ok(None);
    };
    let subject = string(&job.fields["bangumiId"]);
    let matches_provider = match job.provider.as_str() {
        "auto" => job.automatic,
        "tmdb" => job.external_id == tmdb.to_string(),
        "bangumi" => {
            job.external_id == link.bangumi.to_string()
                || (job.automatic && subject == job.external_id)
        }
        _ => false,
    };
    let matches_subject = subject.is_empty()
        || subject == link.bangumi.to_string()
        || (job.automatic && !job.locked.iter().any(|k| k == "bangumiId"));
    Ok((matches_provider && matches_subject).then_some(link))
}

// Only use the reverse index for already resolved TMDB coordinates. Multiple
// Bangumi hits, split episodes and unverifiable dates are not evidence.
pub(super) async fn supplement(host: &impl Host, job: &Job, id: &str, fields: &mut Value) {
    let (Ok(show), Ok(season), Ok(episode), Ok(air)) = (
        id.parse::<i32>(),
        job.season.parse::<i32>(),
        job.episode.parse::<i32>(),
        string(&fields["episodeAirDate"]).parse::<NaiveDate>(),
    ) else {
        return;
    };
    let (subject, bid, inferred) = match reverse(host, show, season, episode).await {
        Ok(Some([subject, bid])) => (subject, bid, false),
        Ok(None) if season > 0 && episode > 0 => {
            let Ok(facts) = host
                .chapters(job, show, season, chapters::MAX_SUBJECTS)
                .await
            else {
                tracing::warn!("番剧篇章查询失败");
                return;
            };
            let rows = chapters::infer(facts, season, episode);
            let &[[subject, bid]] = rows.as_slice() else {
                if rows.len() > 1 {
                    fields["_mappingConflict"] = json!(true);
                }
                return;
            };
            (subject, bid, true)
        }
        Ok(None) => return,
        Err(e) => {
            fields[if e.code == connectrpc::ErrorCode::FailedPrecondition {
                "_mappingConflict"
            } else {
                "_pendingBangumi"
            }] = json!(true);
            return;
        }
    };
    if !string(&job.fields["bangumiId"]).is_empty()
        && string(&job.fields["bangumiId"]).parse::<u32>() != Ok(subject)
    {
        fields["_mappingConflict"] = json!(true);
        return;
    }
    if let Ok(mut src) = host.source("bangumi", &job.language, "tv".into()) {
        super::set_batch(&mut src, job);
        let ep = match src.linked_episode(subject, bid, air, None).await {
            Ok(ep) => ep,
            Err(e) => {
                if e.code != connectrpc::ErrorCode::FailedPrecondition {
                    fields["_pendingBangumi"] = json!(true);
                } else {
                    fields["_mappingConflict"] = json!(true);
                }
                return;
            }
        };
        episode::enrich(fields, &ep, subject, &job.language);
        if inferred {
            fields["_inferredChapter"] = json!(true);
        } else if job.locked.is_empty() {
            fields["_identification"] = json!({"bid":bid,"air":air.to_string(),"target":{"type":"tv","id":show,"season":season,"episode":episode}});
        }
    }
}

// Text from a different episode must not win language fallback on rematch.
pub(super) fn clear_previous_episode(fields: &mut Value, locks: &[String]) {
    let Some(fields) = fields.as_object_mut() else {
        return;
    };
    if !locks.iter().any(|key| key == "episodeSummary") {
        fields.remove("_episodeSummarySource");
    }
    for key in [
        "_episodeFallback",
        "episodeTitle",
        "episodeSummary",
        "episodeAirDate",
        "still",
        "bangumiId",
        "bangumiScore",
        "bangumiVotes",
        "seasonTitle",
        "seasonPoster",
        "_inferredChapter",
    ] {
        if !locks.iter().any(|lock| lock == key) {
            fields.remove(key);
        }
    }
}

impl Link {
    pub(super) async fn collect(
        &self,
        host: &impl Host,
        job: &Job,
        independently_verified: bool,
    ) -> LookupResult<(String, String, Value)> {
        let id = self.tmdb.to_string();
        let subject = self.bangumi.to_string();
        let mut src = host.source("tmdb", &job.language, "tv".into())?;
        super::set_batch(&mut src, job);
        let mut fields = src
            .detail(
                &id,
                &self.tmdb_season.to_string(),
                &self.tmdb_episode.to_string(),
                "",
            )
            .await
            .map_err(|e| {
                ConnectError::new(
                    e.code,
                    format!("TMDB 映射分集读取失败，{}", e.message.unwrap_or_default()),
                )
            })?;
        if string(&fields["episodeAirDate"]) != self.air.to_string() {
            return Err(ConnectError::failed_precondition(
                "TMDB 映射分集播出日期不符，请核对分集映射",
            ));
        }
        if host
            .guide(&src, &id, &self.tmdb_season.to_string(), "", &fields)
            .await
            .is_err()
        {
            tracing::warn!("无法更新映射分集表");
        }
        if self.bangumi_episode > 0 && (job.provider == "bangumi" || job.automatic) {
            let extra = async {
                let mut bgm = host.source("bangumi", &job.language, "tv".into())?;
                super::set_batch(&mut bgm, job);
                let ep = bgm
                    .linked_episode(
                        self.bangumi,
                        self.bangumi_episode,
                        self.bangumi_air.unwrap_or(self.air),
                        (independently_verified && self.tmdb_season > 0)
                            .then_some(self.tmdb_episode),
                    )
                    .await?;
                if !episode::matches_reviewed_date(&ep, self.bangumi_air) {
                    return Err(ConnectError::failed_precondition(
                        "Bangumi 播出日期与已核对的日期不符",
                    ));
                }
                Ok(ep)
            }
            .await;
            match extra {
                Ok(ep) => episode::enrich(&mut fields, &ep, self.bangumi, &job.language),
                Err(e)
                    if job.automatic
                        && e.code == connectrpc::ErrorCode::FailedPrecondition
                        && independently_verified =>
                {
                    fields["_mappingConflict"] = json!(true);
                }
                Err(e)
                    if (job.provider == "bangumi" && !job.automatic)
                        || e.code == connectrpc::ErrorCode::FailedPrecondition =>
                {
                    return Err(ConnectError::new(
                        e.code,
                        format!(
                            "Bangumi 映射分集读取失败，{}",
                            e.message.unwrap_or_default()
                        ),
                    ));
                }
                Err(e) => {
                    fields["_pendingBangumi"] = json!(true);
                    tracing::warn!(code=?e.code, "Bangumi 分集暂不可用，保留 TMDB 资料并安排补查");
                }
            }
        }
        if job.provider == "bangumi" && !job.automatic {
            let mut src = host.source("bangumi", &job.language, "tv".into())?;
            super::set_batch(&mut src, job);
            let mut primary = src.detail(&subject, "", "", "").await?;
            episode::apply_to_subject(&mut primary, &mut fields);
            return Ok(("bangumi".into(), subject, primary));
        }
        fields["_mappedEpisode"] = json!(true);
        Ok(("tmdb".into(), id, fields))
    }
}

async fn reverse(
    host: &impl Host,
    show: i32,
    season: i32,
    episode: i32,
) -> LookupResult<Option<[u32; 2]>> {
    let hits = host.reverse(show, season, episode).await?;
    match hits.as_slice() {
        [] => Ok(None),
        [hit] => Ok(Some(*hit)),
        _ => Err(ConnectError::failed_precondition(
            "分集映射冲突，TMDB 分集对应多个 Bangumi 条目",
        )),
    }
}

// Older libraries may lack a sidecar. Require agreement between the existing
// subject, a single reverse match and the series guide before changing source.
async fn from_subject(
    host: &impl Host,
    job: &Job,
    show: i32,
    season: u32,
    episode: u32,
) -> LookupResult<Option<Link>> {
    if job.provider != "bangumi" || season != 1 || episode == 0 {
        return Ok(None);
    }
    let Ok(day) = NaiveDate::parse_from_str(&string(&job.fields["episodeAirDate"]), "%Y-%m-%d")
    else {
        return Ok(None);
    };
    let Some([bangumi, bangumi_episode]) = reverse(host, show, 1, episode as i32).await? else {
        return Ok(None);
    };
    if job.external_id != bangumi.to_string() {
        return Ok(None);
    }
    let dates = host.air_dates(&job.language, show, episode).await?;
    let [row] = dates.as_slice() else {
        return Ok(None);
    };
    let Ok(air) = row.parse::<NaiveDate>() else {
        return Ok(None);
    };
    if (day - air).num_days().abs() > 1 {
        return Ok(None);
    }
    Ok(Some(Link {
        library_id: job.library_id.clone(),
        season,
        episode,
        tmdb: show as u32,
        tmdb_season: season,
        tmdb_episode: episode,
        bangumi,
        bangumi_episode,
        bangumi_air: None,
        air,
    }))
}

pub(super) async fn discover(host: &impl Host, job: &Job) -> LookupResult<Option<Link>> {
    if job.kind != "anime"
        || !job.automatic
        || !job.locked.is_empty()
        || job.identification.is_some()
        || job.fields["mediaType"] == "movie"
        || !string(&job.fields["groupId"]).is_empty()
    {
        return Ok(None);
    }
    let (Some(show), Ok(season), Ok(episode)) = (
        job.tmdb_hint().and_then(|id| id.parse::<i32>().ok()),
        job.season.parse(),
        job.episode.parse(),
    ) else {
        return Ok(None);
    };
    let xml = match host.sidecar(&job.path).await {
        Sidecar::Missing => return from_subject(host, job, show, season, episode).await,
        Sidecar::Unreadable => return Ok(None),
        Sidecar::Xml(xml) => xml,
    };
    let Some(tvdb) = episode::sidecar(&xml) else {
        return from_subject(host, job, show, season, episode).await;
    };
    let Ok(mut src) = host.source("tmdb", &job.language, "tv".into()) else {
        return Ok(None);
    };
    super::set_batch(&mut src, job);
    let found = src.find_episode(tvdb).await?;
    let Some(found) = episode::discover(&found, show).map_err(ConnectError::failed_precondition)?
    else {
        return Ok(None);
    };
    let [bangumi, bangumi_episode] = reverse(host, show, found.season, found.episode)
        .await?
        .unwrap_or([0, 0]);
    Ok(Some(Link {
        library_id: job.library_id.clone(),
        season,
        episode,
        tmdb: show as u32,
        tmdb_season: found.season as u32,
        tmdb_episode: found.episode as u32,
        bangumi,
        bangumi_episode,
        bangumi_air: None,
        air: found.air,
    }))
}
impl Link {
    pub(super) fn identity(&self) -> Value {
        json!({"bid":self.bangumi_episode,"air":self.air.to_string(),"target":{"id":self.tmdb,"season":self.tmdb_season,"episode":self.tmdb_episode,"type":"tv"}})
    }
}
