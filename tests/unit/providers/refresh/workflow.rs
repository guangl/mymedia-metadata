use super::series_job;
use crate::refresh::{client::Client, preview};
use crate::{
    refresh::{
        Collected, Host, Job, Links, Preparation, Related, Sidecar,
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

mod remote;

#[derive(Default)]
struct Fixture {
    links: Links,
    backend: Option<Client>,
    shared: bool,
    unavailable: &'static str,
    xml: Option<&'static str>,
    reverse: Vec<[u32; 2]>,
    dates: Vec<String>,
    chapters: usize,
    saved: Option<Value>,
    fail_related: bool,
    deny_second_subject: bool,
    empty_error: bool,
    fail_dates: bool,
    private_fields: Option<Value>,
    private: Option<bool>,
    choice: Option<Choice>,
    completion: Option<Value>,
    pending: bool,
    art: bool,
    size: Option<(usize, usize)>,
    calls: Mutex<Vec<String>>,
}

impl Host for Fixture {
    async fn related(&self, job: &Job, provider: &str, id: &str) -> Related {
        if !self.shared {
            return Related::default();
        }
        assert_eq!((provider, id, job.episode.as_str()), ("tmdb", "66584", "2"));
        Related {
            siblings: vec![
                json!({"season":"1","fields":{"title":"剧名","episodeSummary":"上集","still":"上集"}}),
            ],
            guide: json!({"episodeTitle":"本集"}),
        }
    }
    fn source(&self, name: &str, lang: &str, kind: String) -> Result<Source> {
        let mut calls = self.calls.lock().unwrap();
        if self.deny_second_subject && name == "bangumi" && calls.iter().any(|v| v == "bangumi") {
            return Err(ConnectError::unavailable("second request"));
        }
        calls.push(name.to_owned());
        if self.unavailable == name {
            return Err(ConnectError::invalid_argument("not configured"));
        }
        if let Some(client) = &self.backend {
            return client.source(name, lang, kind);
        }
        Err(ConnectError::new(ErrorCode::Unavailable, "offline"))
    }
    fn attach(&self, src: Source) -> Source {
        self.backend.as_ref().unwrap().attach(src)
    }
    async fn import_cover(&self, url: &str) -> Option<String> {
        (!url.ends_with("missing.jpg")).then(|| "local-cover".into())
    }
    fn links(&self) -> &Links {
        &self.links
    }
    fn ai_enabled(&self, _: &str) -> bool {
        self.choice.is_some() || self.completion.is_some()
    }
    async fn sidecar(&self, _: &str) -> Sidecar {
        match self.xml {
            None => Sidecar::Missing,
            Some("") => Sidecar::Unreadable,
            Some(s) => Sidecar::Xml(s.into()),
        }
    }
    async fn reverse(&self, _: i32, _: i32, _: i32) -> Result<Vec<[u32; 2]>> {
        if self.empty_error {
            let mut e = ConnectError::unavailable("error");
            e.message = None;
            return Err(e);
        }
        if self.fail_related {
            return Err(ConnectError::unavailable("reverse"));
        }
        Ok(self.reverse.clone())
    }
    async fn chapters(&self, _: &Job, _: i32, _: i32, _: i32) -> Result<Vec<Fact>> {
        if self.chapters > 2 {
            return Err(ConnectError::unavailable("chapters"));
        }
        Ok(remote::facts(self.chapters))
    }
    async fn air_dates(&self, _: &str, _: i32, _: u32) -> Result<Vec<String>> {
        if self.fail_dates {
            return Err(ConnectError::unavailable("dates"));
        }
        Ok(self.dates.clone())
    }
    async fn prepared(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Value> {
        self.saved.clone()
    }
    async fn private_movie(&self, _: &str, _: &Value, _: &str) -> Result<Option<Collected>> {
        if self.empty_error {
            let mut e = ConnectError::unavailable("error");
            e.message = None;
            return Err(e);
        }
        match self.private {
            Some(true) => return Err(ConnectError::unavailable("private")),
            Some(false) => return Ok(None),
            None => {}
        }
        Ok(Some((
            "av".into(),
            "ABC-123".into(),
            self.private_fields
                .clone()
                .unwrap_or_else(|| json!({"title":"Local","poster":"local-cover"})),
        )))
    }
    async fn suggest(&self, _: &Job, _: bool, _: Vec<(&str, Vec<Candidate>)>) -> Option<Choice> {
        self.choice.clone()
    }
    async fn complete_fields(&self, _: &Job, _: Value, _: &[&str]) -> Option<Value> {
        self.completion.clone()
    }
    async fn relations(&self, _: &Source, _: &str) -> Result<()> {
        if self.fail_related {
            return Err(ConnectError::unavailable("related"));
        }
        Ok(())
    }
    async fn collection(&self, _: &Source, _: &Value) -> Result<()> {
        if self.fail_related {
            return Err(ConnectError::unavailable("related"));
        }
        Ok(())
    }
    async fn guide(&self, _: &Source, _: &str, _: &str, _: &str, _: &Value) -> Result<()> {
        if self.fail_related {
            return Err(ConnectError::unavailable("related"));
        }
        Ok(())
    }
}

impl Images for Fixture {
    async fn frame(&self, _: &Job, _: &str) -> String {
        "frame".into()
    }
    async fn episode_frame(&self, _: &Job) -> Option<String> {
        (!self.art).then(|| "still".into())
    }
    async fn local(&self, _: &Job, kind: Image) -> Option<String> {
        if self.art {
            return matches!(kind, Image::Logo).then(|| "logo".into());
        }
        matches!(kind, Image::Poster).then(|| "local-cover".into())
    }
    async fn remote(&self, url: &str) -> Option<(usize, String)> {
        assert!(self.art);
        if url.ends_with("missing.jpg") {
            return None;
        }
        Some((
            if url.ends_with("big.jpg") {
                1500
            } else if url.ends_with("medium.jpg") {
                1000
            } else {
                400
            },
            "remote".into(),
        ))
    }
    async fn width(&self, path: &str) -> usize {
        match path {
            "wide-1440-q90-v1.webp" => 1500,
            "small-1440-q90-v1.webp" => 300,
            "local-cover" if self.art => 800,
            _ => 500,
        }
    }
    async fn size(&self, _: &str) -> (usize, usize) {
        self.size.unwrap_or((1200, 800))
    }
    fn is_poster(&self, url: &str) -> bool {
        url == "local-cover"
    }
}

impl RefreshHost for Fixture {
    type Permit = ();
    async fn translate(&self, _: &mut Job, _: &str, _: &Value) -> (Option<()>, bool) {
        (None, self.pending)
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

#[tokio::test]
async fn remembered_show_outage_keeps_retry_and_supplies_guide_and_local_still() {
    let fixture = Fixture {
        unavailable: "tmdb",
        shared: true,
        ..Fixture::default()
    };
    let mut job: Job = serde_json::from_value(series_job()).unwrap();
    job.fields = json!({"_remember":{"provider":"tmdb","id":"66584"}});
    job.episode = "2".into();
    let outcome = run(&fixture, &fixture, &mut job, "").await;
    assert_eq!(outcome.days, -1);
    assert!(outcome.id.is_empty());
    assert_eq!(job.provider, "auto");
    assert_eq!(job.fields["title"], "剧名");
    assert_eq!(job.fields["episodeTitle"], "本集");
    assert_eq!(job.fields["still"], "still");
    assert!(job.fields["episodeSummary"].is_null());
}

#[tokio::test]
async fn supplemental_images_are_readable_by_clients_without_external_url_support() {
    let fixture = Fixture {
        art: true,
        unavailable: "tmdb",
        ..Fixture::default()
    };
    let mut job: Job = serde_json::from_value(series_job()).unwrap();
    job.fields = json!({
        "_remember":{"provider":"tmdb","id":"66584"},
        "still":"https://static.tvmaze.com/uploads/images/large/missing.jpg",
        "logo":"https://artworks.thetvdb.com/banners/v4/series/1/clearlogo/abc.png",
        "seasonPoster":"https://lain.bgm.tv/pic/cover/l/aa/bb/123_a.jpg",
        "backdrop":"https://artworks.thetvdb.com/banners/fanart/original/1.jpg"
    });
    job.locked.push("backdrop".to_owned());
    run(&fixture, &fixture, &mut job, "").await;
    // Both the remote download and the fixture's frame extraction failed.
    assert_eq!(
        job.fields["still"],
        "https://static.tvmaze.com/uploads/images/large/missing.jpg"
    );
    job.fields["still"] = json!("https://static.tvmaze.com/uploads/images/large/ok.jpg");
    run(&fixture, &fixture, &mut job, "").await;
    assert_eq!(job.fields["still"], "remote");
    assert_eq!(job.fields["logo"], "remote");
    assert_eq!(job.fields["seasonPoster"], "remote");
    assert_eq!(
        job.fields["backdrop"],
        "https://artworks.thetvdb.com/banners/fanart/original/1.jpg"
    );
}
