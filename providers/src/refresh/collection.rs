use super::{Collected, Host, Job, bangumi_hint, kind, mapping, set_batch};
use crate::{
    fields::{chinese_text, string, valid_id},
    resolution::Choice,
    source::{Result, Source},
};
use crate::{
    selection::Plan,
    source::{Candidate, Identification, Identify},
};
use connectrpc::{ConnectError, ErrorCode};
use serde_json::{Value, json};
use std::time::Duration;

fn unbound_public(job: &Job) -> bool {
    // A malformed or conflicting explicit tag must not become a title lookup.
    let path = job
        .path
        .strip_prefix(&job.root)
        .unwrap_or(&job.path)
        .to_ascii_lowercase();
    job.external_id.is_empty()
        && job.locked.is_empty()
        && job.identification.is_none()
        && !path.contains("[tmdbid=")
        && !path.contains("[bangumiid=")
        && ["groupId", "bangumiId", "wikidata", "imdb", "_tmdbHint"]
            .iter()
            .all(|key| string(&job.fields[*key]).is_empty())
        && job.fields["_remember"].is_null()
}

pub(super) fn allow_wikidata_movie(job: &Job) -> bool {
    job.automatic
        && job.provider == "auto"
        && matches!(job.kind.as_str(), "movie" | "documentary")
        && job.fields["mediaType"] != "tv"
        && !job.year.is_empty()
        && job.episode.is_empty()
        && job.season.is_empty()
        && unbound_public(job)
}

pub(super) fn allow_wikidata_series(job: &Job) -> bool {
    job.kind == "series"
        && job.public_translation
        && matches!(job.provider.as_str(), "auto" | "tvmaze")
        && job.fields["mediaType"] != "movie"
        && job.season.parse::<u32>().is_ok_and(|n| n > 0)
        && job.episode.parse::<u32>().is_ok_and(|n| n > 0)
        && unbound_public(job)
}

async fn wikidata_movie(host: &impl Host, job: &Job) -> Result<Option<Collected>> {
    let mut source = host.source("wikidata", &job.language, "movie".into())?;
    set_batch(&mut source, job);
    Ok(source
        .wikidata_movie(&job.series, &job.year)
        .await?
        .map(|(id, fields)| ("wikidata".into(), id, fields)))
}

fn original_summary(fields: &Value) -> &Value {
    if fields["_machine"]["summary"] == fields["summary"]
        && fields["_machineSource"]["summary"].is_string()
    {
        &fields["_machineSource"]["summary"]
    } else {
        &fields["summary"]
    }
}

pub(super) fn allow_movie_plot(job: &Job, id: &str, fields: &Value) -> bool {
    let established = job.provider == "wikidata"
        && job.external_id == id
        && job.fields["wikidata"] == id
        && job.fields["_automatic"] == true;
    job.automatic
        && matches!(job.kind.as_str(), "movie" | "documentary")
        && job.season.is_empty()
        && job.episode.is_empty()
        && !job.locked.iter().any(|key| key == "summary")
        && (established || allow_wikidata_movie(job))
        && fields["wikidata"] == id
        && fields["date"].as_str().and_then(|d| d.get(..4)) == Some(job.year.as_str())
        // A missing sitelink cannot justify reverting an existing verified plot.
        && (fields["_enwiki"].is_string() || established && job.fields["_summarySource"].is_object())
        && (string(&job.fields["summary"]).is_empty()
            || established
                && (job.fields["_summarySource"].is_object()
                    || original_summary(&job.fields) == &fields["summary"]))
}

fn chinese_series(fields: &Value) -> bool {
    matches!(
        fields["language"].as_str(),
        Some("Chinese" | "Mandarin" | "Cantonese")
    )
}

pub(super) fn allow_episode_plot(job: &Job, fields: &Value) -> bool {
    job.automatic
        && job.public_translation
        && job.kind == "series"
        && fields["_tvmazeEpisode"] == true
        && string(&fields["episodeSummary"]).is_empty()
        && string(&job.fields["groupId"]).is_empty()
        && (!chinese_series(fields) || job.locked.is_empty())
        && !job.locked.iter().any(|key| key == "episodeSummary")
        && (string(&job.fields["episodeSummary"]).is_empty()
            || job.fields["_episodeSummarySource"].is_object())
}

pub(super) async fn episode_plot(host: &impl Host, job: &Job, id: &str, fields: &mut Value) {
    if chinese_series(fields) && fields["episodeTitle"].as_str().is_some_and(chinese_text) {
        let mut wiki = host.attach(Source::series_wikidata(&job.language));
        let mut source = host.attach(Source::chinese_wikipedia());
        set_batch(&mut wiki, job);
        set_batch(&mut source, job);
        let _ = tokio::time::timeout(
            Duration::from_secs(8),
            source.supplement_chinese_episode(&wiki, id, fields, &job.season, &job.episode),
        )
        .await;
    } else {
        let mut source = host.attach(Source::wikipedia());
        set_batch(&mut source, job);
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            source.supplement_episode_summary(fields, &job.season, &job.episode),
        )
        .await;
    }
}

pub async fn collect(
    host: &impl Host,
    job: &Job,
    covers: &mut Vec<String>,
) -> Result<Option<Collected>> {
    let mut result = identify(host, job, covers).await?;
    if job.automatic
        && matches!(job.kind.as_str(), "movie" | "documentary")
        && job.episode.is_empty()
        && job.season.is_empty()
        && let Some((provider, id, fields)) = &mut result
        && fields["mediaType"] != "tv"
    {
        super::movie::enrich(
            host,
            &job.library_id,
            &job.language,
            provider,
            id,
            fields,
            job.force_refresh,
        )
        .await;
    }
    if let Some((provider, id, fields)) = &mut result
        && provider == "wikidata"
        && fields["_linkedPlot"] != true
        && allow_movie_plot(job, id, fields)
    {
        let mut source = host.attach(Source::wikipedia());
        set_batch(&mut source, job);
        if !matches!(
            tokio::time::timeout(
                Duration::from_secs(5),
                source.supplement_movie_summary(fields),
            )
            .await,
            Ok(Some(()))
        ) && job.fields["_summarySource"].is_object()
        {
            // Do not downgrade an earlier synopsis to a year/genre label on outage.
            fields["summary"] = original_summary(&job.fields).clone();
            fields["_summarySource"] = job.fields["_summarySource"].clone();
        }
    } else if let Some((provider, id, fields)) = &mut result
        && provider == "tvmaze"
        && allow_episode_plot(job, fields)
    {
        episode_plot(host, job, id, fields).await;
    }
    Ok(result)
}

async fn identify(
    host: &impl Host,
    job: &Job,
    covers: &mut Vec<String>,
) -> Result<Option<Collected>> {
    let mut unresolved = Vec::new();
    let result = collect_native(host, job, covers, &mut unresolved).await?;
    if result.is_some()
        || unresolved.is_empty()
        || !job.external_id.is_empty()
        || job.series.trim().is_empty()
        || job.series.contains(['/', '\\'])
        || job.tmdb_hint().is_some()
        || !string(&job.fields["groupId"]).is_empty()
        || !string(&job.fields["bangumiId"]).is_empty()
        || !host.ai_enabled(&job.library_id)
    {
        return Ok(result);
    }
    let movie = kind(&job.kind, &job.season, &string(&job.fields["mediaType"])) == "movie";
    let providers: Vec<_> = unresolved.iter().map(|(name, _)| *name).collect();
    let Some(choice) = host.suggest(job, movie, unresolved).await else {
        return Ok(None);
    };
    let (names, title, id) = match choice {
        Choice::Match(name, id) => (vec![name.code()], job.series.clone(), id),
        Choice::Search(title) => (providers, title, String::new()),
    };
    for name in names {
        if let Some((provider, id, mut fields)) =
            collect_one(host, job, name, &id, &title, &mut Vec::new()).await?
        {
            if provider == "bangumi" {
                fields["bangumiId"] = json!(id);
            }
            fields["_aiMatch"] = json!(true);
            return Ok(Some((provider, id, fields)));
        }
    }
    Ok(None)
}

async fn private_work(host: &impl Host, job: &Job) -> Result<Option<Collected>> {
    if job.automatic
        && job.external_id.is_empty()
        && job.locked.is_empty()
        && let Some(id) = std::path::Path::new(&job.path)
            .file_stem()
            .and_then(|p| p.to_str())
            .and_then(crate::av::filename::private_flat_number)
        && let Some(data) = host
            .prepared(&job.library_id, &job.language, "av", &id)
            .await
    {
        return Ok(Some(("av".into(), id, data)));
    }
    host.private_movie(&job.path, &job.fields, &job.language)
        .await
}

async fn collect_native<'a>(
    host: &impl Host,
    job: &'a Job,
    covers: &mut Vec<String>,
    unresolved: &mut Vec<(&'a str, Vec<Candidate>)>,
) -> Result<Option<Collected>> {
    if job.kind == "movie" && job.provider == "av" {
        return private_work(host, job).await;
    }
    if let Some(link) = mapping::lookup(job, &|| host.links())? {
        let verified = job.automatic
            && job
                .identification
                .as_ref()
                .is_some_and(|i| !i["verified"].is_null());
        return link.collect(host, job, verified).await.map(Some);
    }
    if let Some(link) = mapping::discover(host, job).await? {
        let (provider, id, mut fields) = link.collect(host, job, true).await?;
        fields["_identification"] = link.identity();
        return Ok(Some((provider, id, fields)));
    }
    if job.external_id.is_empty()
        && let (Some(provider), Some(id)) = (
            job.fields["_remember"]["provider"].as_str(),
            job.fields["_remember"]["id"].as_str(),
        )
        && (job.provider == "auto" || job.provider == provider)
        && valid_id(provider, id)
    {
        return collect_one(host, job, provider, id, &job.series, &mut Vec::new()).await;
    }
    // An established Wikidata film uses its verified links, never a second
    // fuzzy title search that could add artwork from a different film.
    if !job.automatic
        || (job.provider == "wikidata"
            && !job.external_id.is_empty()
            && matches!(job.kind.as_str(), "movie" | "documentary")
            && job.season.is_empty()
            && job.episode.is_empty())
    {
        let mut hits = Vec::new();
        let result = collect_one(
            host,
            job,
            &job.provider,
            &job.external_id,
            &job.series,
            &mut hits,
        )
        .await?;
        if matches!(job.provider.as_str(), "tmdb" | "bangumi" | "tvmaze") {
            unresolved.push((&job.provider, hits));
        }
        return Ok(result);
    }
    collect_automatic(host, job, covers, unresolved).await
}

async fn collect_automatic<'a>(
    host: &impl Host,
    job: &'a Job,
    covers: &mut Vec<String>,
    unresolved: &mut Vec<(&'a str, Vec<Candidate>)>,
) -> Result<Option<Collected>> {
    let subject = if job.kind == "anime"
        && job.tmdb_hint().is_none()
        && job.fields["mediaType"] != "movie"
        && string(&job.fields["groupId"]).is_empty()
        && !job.locked.iter().any(|key| key == "bangumiId")
    {
        job.fields["bangumiId"]
            .as_str()
            .filter(|id| valid_id("bangumi", id))
            .or_else(|| bangumi_hint(&job.path, &job.root))
    } else {
        None
    };
    let anibt = if let Some(id) = subject
        && let Ok(mut source) = host.source("bangumi", &job.language, "tv".into())
    {
        set_batch(&mut source, job);
        source.anibt(id).await
    } else {
        None
    };
    // A title search for a sequel often returns Bangumi's first season.
    // An explicit series tag alone is not evidence of an episode crosswalk.
    if job.kind == "anime"
        && job.provider == "auto"
        && job.fields["mediaType"] != "movie"
        && job.season.parse::<u32>().is_ok_and(|s| s > 1)
        && string(&job.fields["groupId"]).is_empty()
        && string(&job.fields["bangumiId"]).is_empty()
        && let Some(id) = job.tmdb_hint()
    {
        match collect_one(host, job, "tmdb", id, &job.series, &mut Vec::new()).await {
            Err(e) if e.code == ErrorCode::InvalidArgument => {
                return Ok(Some(("auto".into(), String::new(), json!({}))));
            }
            result => return result,
        }
    }
    let plan = Plan {
        tv: kind(&job.kind, &job.season, &string(&job.fields["mediaType"])) == "tv",
        provider: &job.provider,
        external_id: &job.external_id,
        anime: job.kind == "anime",
        first_season: job.season == "1",
        language: &job.language,
        series: &job.series,
        subject,
        mapped: string(&job.fields["bangumiId"]),
        grouped: !string(&job.fields["groupId"]).is_empty(),
        tmdb_hint: job.tmdb_hint(),
        allow_movie_alias: allow_wikidata_movie(job),
    };
    plan.collect(
        anibt.as_ref(),
        covers,
        unresolved,
        |name, existing, title| async move {
            let mut hits = Vec::new();
            let result = collect_one(host, job, name, &existing, &title, &mut hits).await;
            (result, hits)
        },
        || wikidata_movie(host, job),
    )
    .await
}

async fn collect_one(
    host: &impl Host,
    job: &Job,
    provider: &str,
    existing: &str,
    title: &str,
    hits: &mut Vec<Candidate>,
) -> Result<Option<Collected>> {
    let label = match provider {
        "tmdb" => "TMDB",
        "bangumi" => "Bangumi",
        "tvmaze" => "TVmaze",
        "wikidata" => "Wikidata",
        _ => "元数据来源",
    };
    // Only provider errors constructed locally are safe for the catalog.
    let context = |stage: &str, error: ConnectError| {
        let reason = error.message.as_deref().unwrap_or("来源不可用");
        ConnectError::new(error.code, format!("{label} {stage}失败，{reason}"))
    };
    let mut src = host
        .source(
            provider,
            &job.language,
            kind(&job.kind, &job.season, &string(&job.fields["mediaType"])),
        )
        .map_err(|e| context("读取配置", e))?;
    set_batch(&mut src, job);
    let group = string(&job.fields["groupId"]);
    let (id, mut fields) = if existing.is_empty() {
        let query = Identify {
            title: title.into(),
            year: job.year.clone(),
            anime: job.kind == "anime",
            season: job.season.clone(),
            episode: job.episode.clone(),
            group: group.clone(),
            allow_movie_alias: title == job.series && allow_wikidata_movie(job),
            allow_series_alias: title == job.series && allow_wikidata_series(job),
        };
        match src
            .identify(query)
            .await
            .map_err(|e| context("搜索与读取详情", e))?
        {
            Identification::Unresolved(rows) => {
                hits.extend(rows);
                return Ok(None);
            }
            Identification::Work {
                provider: resolved,
                id,
                fields,
            } if resolved != provider => return Ok(Some((resolved, id, fields))),
            Identification::Work { id, fields, .. } => (id, fields),
        }
    } else {
        let fields = bound_detail(host, job, &src, existing, &group)
            .await
            .map_err(|e| context("读取详情", e))?;
        (existing.to_owned(), fields)
    };
    save_related(host, job, &src, &id, &mut fields).await;
    Ok(Some((provider.to_owned(), id, fields)))
}

async fn bound_detail(
    host: &impl Host,
    job: &Job,
    src: &Source,
    id: &str,
    group: &str,
) -> Result<Value> {
    if job.automatic
        && !job.force_refresh
        && job.episode.is_empty()
        && job.locked.is_empty()
        && job.kind == "movie"
        && let Some(fields) = host
            .prepared(&job.library_id, &job.language, &src.name, id)
            .await
    {
        return Ok(fields);
    }
    src.detail(id, &job.season, &job.episode, group).await
}

async fn save_related(host: &impl Host, job: &Job, src: &Source, id: &str, fields: &mut Value) {
    let mapped = string(&job.fields["bangumiId"]);
    let relations = if !job.automatic && src.name != "bangumi" && valid_id("bangumi", &mapped) {
        match host.source("bangumi", &job.language, "tv".into()) {
            Ok(mut secondary) => {
                set_batch(&mut secondary, job);
                if secondary
                    .supplement(&mapped, &job.season, &job.episode, fields)
                    .await
                    .is_err()
                {
                    tracing::warn!("Bangumi 补充资料不可用或分集不唯一，保留主来源资料");
                }
                host.relations(&secondary, &mapped).await
            }
            Err(error) => Err(error),
        }
    } else {
        host.relations(src, id).await
    };
    if relations.is_err() {
        tracing::warn!("关联作品刷新失败，保留上次记录");
    }
    if host.collection(src, fields).await.is_err() {
        tracing::warn!("合集刷新失败，保留已有资料");
    }
    if host
        .guide(
            src,
            id,
            &job.season,
            &string(&job.fields["groupId"]),
            fields,
        )
        .await
        .is_err()
    {
        tracing::warn!(provider=%src.name,"无法更新分集表，保留上次核对数据");
    }
    if job.kind == "anime"
        && job.automatic
        && src.name == "tmdb"
        && string(&job.fields["groupId"]).is_empty()
        && !job.locked.iter().any(|s| s == "bangumiId")
    {
        mapping::supplement(host, job, id, fields).await;
    }
}
