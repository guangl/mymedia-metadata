//! One refresh, including artwork precedence, translation and follow-up scheduling.
use super::{
    Host, Job, collect, fallback,
    policy::{self, episode_interval},
    translation::{self, complete},
};
use crate::{artwork::original_url, fields::string};
use chrono::NaiveDate;
use serde_json::{Value, json};

pub enum Image {
    Poster,
    Backdrop,
    Logo,
    Still,
}
pub trait Images: Sync {
    fn frame(&self, job: &Job, previous: &str) -> impl Future<Output = String> + Send;
    fn episode_frame(&self, job: &Job) -> impl Future<Output = Option<String>> + Send;
    fn local(&self, job: &Job, kind: Image) -> impl Future<Output = Option<String>> + Send;
    fn remote(&self, url: &str) -> impl Future<Output = Option<(usize, String)>> + Send;
    fn width(&self, url: &str) -> impl Future<Output = usize> + Send;
    fn size(&self, url: &str) -> impl Future<Output = (usize, usize)> + Send;
    fn is_poster(&self, url: &str) -> bool;
}

pub trait RefreshHost: Host {
    type Permit: Send;
    fn translate(
        &self,
        job: &mut Job,
        id: &str,
        source: &Value,
    ) -> impl Future<Output = (Option<Self::Permit>, bool)> + Send;
    fn today(&self) -> NaiveDate;
}
pub struct Outcome<P> {
    pub id: String,
    pub note: String,
    pub days: i32,
    pub thumbnail: String,
    pub identification: Value,
    pub public_artwork: bool,
    /// Keep sibling translations serialized until publication.
    pub translation_permit: Option<P>,
}

/// Resolve and merge a work before optional localization, images and publication.
/// Keep raw evidence separate from user-edited and previously accepted fields.
pub(super) async fn acquire(
    host: &impl Host,
    j: &mut Job,
    covers: &mut Vec<String>,
) -> crate::source::Result<Option<super::Collected>> {
    let Some((provider, id, mut new)) = collect(host, j, covers).await? else {
        return Ok(None);
    };
    if !id.is_empty() {
        let numbered = j.provider == "av";
        fallback::fill(host, j, &provider, &id, &mut new, false).await;
        policy::merge_response(j, provider.clone(), &id, &new, numbered);
        complete(host, j, &new).await;
    }
    Ok(Some((provider, id, new)))
}

pub async fn run<H: RefreshHost>(
    host: &H,
    images: &impl Images,
    j: &mut Job,
    previous: &str,
) -> Outcome<H::Permit> {
    let numbered = j.provider == "av";
    let thumbnail = if numbered || j.locked.iter().any(|k| k == "poster") {
        previous.to_owned()
    } else {
        images.frame(j, previous).await
    };
    let mut covers = Vec::new();
    let mut identification = Value::Null;
    let failure_note;
    let mut translation_permit = None;
    let mut translation_pending = false;
    let mut collected = false;
    let (id, note, days) = if j.provider == "local" {
        (String::new(), "等待指定来源", 0)
    } else {
        match acquire(host, j, &mut covers).await {
            Ok(Some((_, id, _))) if id.is_empty() => (id, "已本地识别，未配置 TMDB", 1),
            Ok(Some((_, id, new))) => {
                identification = new["_identification"].clone();
                collected = policy::complete(&new);
                covers.push(string(&new["poster"]));
                (translation_permit, translation_pending) = host.translate(j, &id, &new).await;
                let (note, days) =
                    policy::finish(j, &new, numbered, translation_pending, host.today());
                (id, note, days)
            }
            Ok(None) if numbered => (String::new(), "未识别到番号", 0),
            Ok(None) => (String::new(), "未找到唯一匹配", 1),
            Err(_) if numbered => (j.external_id.clone(), "番号来源暂无有效资料", -1),
            Err(error) => {
                failure_note = error.message.unwrap_or_else(|| "元数据来源不可用".into());
                (j.external_id.clone(), failure_note.as_str(), -1)
            }
        }
    };
    if !numbered
        && j.provider != "local"
        && (days < 0 || id.is_empty())
        && let Some((name, key)) = fallback::binding(j)
    {
        let mut extra = json!({});
        fallback::fill(host, j, &name, &key, &mut extra, true).await;
        if extra.as_object().is_some_and(|v| !v.is_empty()) {
            policy::merge(&mut j.fields, &extra, &j.locked, false, &j.language);
            (translation_permit, _) = host.translate(j, &key, &extra).await;
            translation::summary_sources(&mut j.fields, &extra, &j.locked);
        }
    }
    // Never carry proof across a failed refresh or an inconclusive match.
    if id.is_empty() || days < 0 {
        policy::save_title_evidence(&mut j.fields, [false; 2]);
    }
    let mut unavailable_still = None;
    // Apple displays local images and TMDB proxy paths. Import other verified
    // artwork before deciding whether a frame is still necessary.
    if !numbered && j.provider != "local" && j.automatic && j.public_translation {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(12), async {
            for key in [
                "still",
                "poster",
                "seasonPoster",
                "logo",
                "backdrop",
                "landscape",
            ] {
                let current = string(&j.fields[key]);
                if j.locked.iter().any(|k| k == key)
                    || current.starts_with(crate::artwork::TMDB_BASE)
                    || original_url(&current).is_none()
                {
                    continue;
                }
                if let Some((_, path)) = images.remote(&current).await {
                    j.fields[key] = json!(path);
                } else if key == "still" {
                    unavailable_still = Some(j.fields[key].take());
                }
            }
        })
        .await;
    }
    // Keep private artwork local and never take a shared root's poster.
    if numbered
        && string(&j.fields["poster"]).is_empty()
        && !j.locked.iter().any(|key| key == "poster")
        && let Some(url) = images.local(j, Image::Poster).await
    {
        j.fields["poster"] = json!(url);
    }
    let thumbnail = best(images, j, previous, thumbnail, covers).await;
    for key in ["backdrop", "logo", "still"] {
        if numbered && key == "logo" {
            continue;
        }
        let current = string(&j.fields[key]);
        if j.locked.iter().any(|field| field == key)
            || (!current.is_empty() && !images.is_poster(&current))
        {
            continue;
        }
        let image = images
            .local(
                j,
                match key {
                    "backdrop" => Image::Backdrop,
                    "logo" => Image::Logo,
                    _ => Image::Still,
                },
            )
            .await;
        if let Some(url) = image {
            j.fields[key] = json!(url);
        } else if key == "still"
            && current.is_empty()
            && (days >= 0 || (!j.episode.is_empty() && !numbered))
            && (!j.episode.is_empty()
                || j.kind == "movie"
                    && j.provider != "local"
                    && string(&j.fields["gallery"]).is_empty())
            && let Some(url) = images.episode_frame(j).await
        {
            j.fields[key] = json!(url);
        }
    }
    if let Some(still) = unavailable_still
        && j.fields["still"].is_null()
    {
        j.fields["still"] = still;
    }
    // Only a full local jacket can double as the private backdrop.
    if numbered
        && string(&j.fields["backdrop"]).is_empty()
        && !j.locked.iter().any(|field| field == "backdrop")
    {
        let poster = string(&j.fields["poster"]);
        if images.is_poster(&poster) {
            let (width, height) = images.size(&poster).await;
            if width > height && height > 0 {
                j.fields["backdrop"] = json!(poster);
            }
        }
    }
    // Local frame extraction can supply the last missing field.
    let days = if translation_pending {
        1
    } else if collected && !j.episode.is_empty() {
        episode_interval(&j.fields, j.days, days)
    } else {
        days
    };

    Outcome {
        id,
        note: note.to_owned(),
        days,
        thumbnail,
        identification,
        public_artwork: !numbered,
        translation_permit,
    }
}
async fn best(
    images: &impl Images,
    job: &Job,
    previous_thumbnail: &str,
    mut local: String,
    mut covers: Vec<String>,
) -> String {
    if job.provider == "av" {
        return job.fields["poster"]
            .as_str()
            .filter(|s| images.is_poster(s))
            .map_or(local, str::to_owned);
    }
    if job.locked.iter().any(|key| key == "poster") {
        return previous_thumbnail.to_owned();
    }
    let mut width = images.width(&local).await;
    if previous_thumbnail != local && previous_thumbnail.ends_with("-1440-q90-v1.webp") {
        let previous = images.width(previous_thumbnail).await;
        if previous > width {
            width = previous;
            local = previous_thumbnail.to_owned();
        }
    }
    if width >= 1440 {
        return local;
    }
    if let Some(current) = job.fields["poster"].as_str() {
        covers.push(current.to_owned());
    }
    let mut tried = Vec::new();
    for path in covers.iter().filter(|s| images.is_poster(s)) {
        let size = images.width(path).await;
        if size > width {
            width = size;
            local = path.clone();
        }
    }
    for url in covers.iter().filter_map(|s| original_url(s)) {
        if tried.contains(&url) {
            continue;
        }
        if let Some((remote_width, image)) = images.remote(&url).await
            && remote_width > width
        {
            width = remote_width;
            local = image;
            if width >= 1440 {
                break;
            }
        }
        tried.push(url);
    }
    local
}

pub struct Schedule {
    pub note: String,
    pub failures: i32,
    pub days: Option<i32>,
    pub seconds: i32,
    pub forced: bool,
}

/// Apply the latest worker limits at publication, after the lookup completes.
pub fn schedule(
    mut note: String,
    days: i32,
    prior_failures: i32,
    retries: i32,
    delay: i32,
    forced: bool,
) -> Schedule {
    let failed = days < 0;
    let (days, seconds) = if !failed {
        ((days > 0).then_some(days), 0)
    } else if retries == 0 {
        (None, 0)
    } else if prior_failures >= retries {
        note.push_str("，次日自动重试");
        (Some(1), 0)
    } else {
        note.push_str("，稍后重试");
        (Some(0), delay)
    };
    Schedule {
        note,
        failures: if failed {
            prior_failures.saturating_add(1)
        } else {
            0
        },
        days,
        seconds,
        forced: forced && failed,
    }
}

pub const NOTICE_CATEGORIES: &[&str] = &["未匹配", "映射冲突", "元数据采集失败"];
impl Schedule {
    pub fn notice(&self, previous: &str, failures: i32) -> Option<(&'static str, String)> {
        let note = &self.note;
        let failed = self.failures > 0 && (failures == 0 || previous.starts_with("采集失败，"));
        let changed = note != previous
            && (note == "未找到唯一匹配" || (note.starts_with("已采集") && note.contains("映射")));
        if !failed && !changed {
            return None;
        }
        let category = if note == "未找到唯一匹配" {
            NOTICE_CATEGORIES[0]
        } else if note.contains("映射") {
            NOTICE_CATEGORIES[1]
        } else {
            NOTICE_CATEGORIES[2]
        };
        let message = note
            .split("，次日")
            .next()
            .unwrap_or_default()
            .chars()
            .take(240)
            .collect();
        Some((category, message))
    }
}
