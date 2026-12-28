use super::series_job;
use crate::refresh::preview;
use crate::{
    refresh::{
        Collected, Host, Job, Links, Preparation, Sidecar,
        chapters::Fact,
        prepare,
        translation::{allow_standby, reusable},
        workflow::{Image, Images, RefreshHost, Schedule, run},
    },
    resolution::Choice,
    source::{Candidate, Result, Source},
};
use chrono::NaiveDate;
use connectrpc::{ConnectError, ErrorCode};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Default)]
struct Fixture {
    links: Links,
    calls: Mutex<Vec<String>>,
}

impl Host for Fixture {
    fn source(&self, name: &str, _: &str, _: String) -> Result<Source> {
        self.calls.lock().unwrap().push(name.to_owned());
        Err(ConnectError::new(ErrorCode::Unavailable, "offline"))
    }
    fn attach(&self, _: Source) -> Source {
        panic!("unexpected external request")
    }
    async fn import_cover(&self, _: &str) -> Option<String> {
        Some("local-cover".into())
    }
    fn links(&self) -> &Links {
        &self.links
    }
    fn ai_enabled(&self, _: &str) -> bool {
        false
    }
    async fn sidecar(&self, _: &str) -> Sidecar {
        Sidecar::Missing
    }
    async fn reverse(&self, _: i32, _: i32, _: i32) -> Result<Vec<[u32; 2]>> {
        Ok(vec![])
    }
    async fn chapters(&self, _: &Job, _: i32, _: i32, _: i32) -> Result<Vec<Fact>> {
        Ok(vec![])
    }
    async fn air_dates(&self, _: &str, _: i32, _: u32) -> Result<Vec<String>> {
        Ok(vec![])
    }
    async fn prepared(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Value> {
        None
    }
    async fn private_movie(&self, _: &str, _: &Value, _: &str) -> Result<Option<Collected>> {
        Ok(Some((
            "av".into(),
            "ABC-123".into(),
            json!({"title":"Local","poster":"local-cover"}),
        )))
    }
    async fn suggest(&self, _: &Job, _: bool, _: Vec<(&str, Vec<Candidate>)>) -> Option<Choice> {
        panic!("AI disabled")
    }
    async fn complete_fields(&self, _: &Job, _: Value, _: &[&str]) -> Option<Value> {
        panic!("AI disabled")
    }
    async fn relations(&self, _: &Source, _: &str) -> Result<()> {
        Ok(())
    }
    async fn collection(&self, _: &Source, _: &Value) -> Result<()> {
        Ok(())
    }
    async fn guide(&self, _: &Source, _: &str, _: &str, _: &str, _: &Value) -> Result<()> {
        Ok(())
    }
}

impl Images for Fixture {
    async fn frame(&self, _: &Job, _: &str) -> String {
        "frame".into()
    }
    async fn episode_frame(&self, _: &Job) -> Option<String> {
        Some("still".into())
    }
    async fn local(&self, _: &Job, kind: Image) -> Option<String> {
        matches!(kind, Image::Poster).then(|| "local-cover".into())
    }
    async fn remote(&self, _: &str) -> Option<(usize, String)> {
        panic!("unexpected image download")
    }
    async fn width(&self, _: &str) -> usize {
        500
    }
    async fn size(&self, _: &str) -> (usize, usize) {
        (1200, 800)
    }
    fn is_poster(&self, url: &str) -> bool {
        url == "local-cover"
    }
}

impl RefreshHost for Fixture {
    type Permit = ();
    async fn translate(&self, _: &mut Job, _: &str, _: &Value) -> (Option<()>, bool) {
        (None, false)
    }
    fn today(&self) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()
    }
}

#[tokio::test]
async fn local_and_private_refresh_never_require_a_public_backend() {
    let f = Fixture::default();
    let mut j: Job = serde_json::from_value(series_job()).unwrap();
    j.provider = "local".into();
    j.locked.push("poster".into());
    let outcome = run(&f, &f, &mut j, "previous").await;
    assert_eq!(outcome.thumbnail, "previous");
    assert_eq!(outcome.days, 0);
    j.locked.clear();
    j.provider = "av".into();
    j.kind = "movie".into();
    j.season.clear();
    j.episode.clear();
    j.automatic = false;
    let outcome = run(&f, &f, &mut j, "previous").await;
    assert!(!outcome.public_artwork);
    assert_eq!(outcome.id, "ABC-123");
    assert_eq!(outcome.thumbnail, "local-cover");
    assert_eq!(j.fields["backdrop"], "local-cover");
    let work = Preparation {
        library: "lib",
        language: "zh-CN",
        provider: "av",
        id: "ABC-123",
        kind: "av",
        automatic: true,
        chinese: true,
    };
    assert_eq!(prepare(&f, work).await.unwrap()["poster"], "local-cover");
    assert!(
        prepare(
            &f,
            Preparation {
                id: "XYZ-123",
                ..work
            }
        )
        .await
        .is_none()
    );
    assert!(f.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pinned_provider_failure_keeps_identity_and_clears_stale_evidence() {
    let f = Fixture::default();
    let mut j: Job = serde_json::from_value(series_job()).unwrap();
    j.kind = "movie".into();
    j.season.clear();
    j.episode.clear();
    j.provider = "tmdb".into();
    j.external_id = "42".into();
    j.automatic = false;
    j.fields = json!({"_verifiedTitle":true,"title":"original"});
    let outcome = run(&f, &f, &mut j, "previous").await;
    assert_eq!(*f.calls.lock().unwrap(), ["tmdb"]);
    assert_eq!((outcome.id.as_str(), outcome.days), ("42", -1));
    assert_eq!(j.fields["title"], "original");
    assert!(j.fields.get("_verifiedTitle").is_none());
}

#[test]
fn excludes_private_and_episode_fields_from_shared_translation() {
    let mut job: Job = serde_json::from_value(series_job()).unwrap();
    let mut fields = BTreeMap::from([("episodeTitle".to_owned(), "episode".to_owned())]);
    assert!(!job.share_translations("1", &fields));
    fields.insert("title".into(), "Title".into());
    assert!(job.share_translations("1", &fields));
    assert!(!job.share_translations("", &fields));
    assert!(!reusable("zh-CN", "seasonTitle", "第一季"));
    assert!(!reusable("zh-CN", "episodeSummary", "剧情"));
    job.provider = "av".into();
    assert!(!job.share_translations("1", &fields));
    assert!(!allow_standby(true, "av"));
    assert!(allow_standby(true, "tmdb"));
    assert!(!allow_standby(false, "tmdb"));
}

#[test]
fn manual_library_bindings_and_private_items_remain_restricted() {
    let mut job: Job = serde_json::from_value(series_job()).unwrap();
    job.configure("auto", false);
    assert!(job.automatic && job.public_translation);
    job.provider = "tmdb".into();
    job.configure("auto", false);
    assert!(!job.automatic);
    job.configure("auto", true);
    assert!(job.automatic);
    job.configure("tmdb", true);
    assert!(!job.automatic);
    job.configure("av", true);
    assert!(!job.public_translation);
    job.provider = "av".into();
    job.configure("auto", false);
    assert!(!job.public_translation);
    assert!(job.needs_probe(true));
    assert!(!job.needs_probe(false));
}

#[test]
fn projection_preserves_identity_and_checks_the_release_day_in_japan() {
    let now = "2026-01-01T15:00:00Z".parse().unwrap();
    let fields = json!({"title":"译名","date":"2026/01/02","poster":"remote","_titleLocale":"zh-CN","tags":"合集","performerCount":1});
    let mut row = json!({"kind":"series","title":"Original","year":2025});
    preview::apply_details(&mut row, &fields, now, |_| false);
    assert!(row.get("details").is_none());
    row["year"] = json!(2026);
    preview::apply_details(&mut row, &fields, now, |_| false);
    assert_eq!(row["originalTitle"], "Original");
    assert_eq!(row["title"], "译名");
    assert_eq!(row["details"]["solo"], false);
    assert_eq!(row["details"]["upcoming"], false);
    assert!(row["details"].get("poster").is_none());
    let show = json!({"kind":"av","releaseDate":"2026-01-03T00:00:00+09:00"});
    let view = preview::details(&show, &fields, now, |_| true);
    assert_eq!(view["upcoming"], true);
    assert_eq!(view["date"], "2026-01-03");
    assert_eq!(view["poster"], "remote");
}

#[test]
fn notification_suppresses_repeats_and_omits_retry_suffix() {
    let notice = |note: &str, failures, previous: &str, prior| {
        Schedule {
            note: note.into(),
            failures,
            days: None,
            seconds: 0,
            forced: false,
        }
        .notice(previous, prior)
    };
    assert!(notice("已采集", 0, "", 0).is_none());
    assert!(notice("未找到唯一匹配", 0, "未找到唯一匹配", 0).is_none());
    assert!(notice("采集失败", 2, "采集失败", 1).is_none());
    assert_eq!(notice("未找到唯一匹配", 0, "", 0).unwrap().0, "未匹配");
    assert_eq!(notice("已采集，映射异常", 0, "", 0).unwrap().0, "映射冲突");
    assert_eq!(
        notice("采集失败，次日重试", 1, "", 0),
        Some(("元数据采集失败", "采集失败".into()))
    );
    assert!(notice("采集失败", 2, "采集失败，重试中", 1).is_some());
}
