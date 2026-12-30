use super::series_job;
use crate::refresh::fallback::{EPISODE, SEASON, WORK, fill};
use crate::refresh::{client::Client, preview};
use crate::tests::websites;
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
use axum::{
    Json, Router,
    http::{StatusCode, Uri},
    response::IntoResponse,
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
    direct: bool,
    siblings: Vec<Value>,
    recover_frame: bool,
    unavailable: &'static str,
    xml: Option<&'static str>,
    reverse: Vec<[u32; 2]>,
    dates: Vec<String>,
    chapters: usize,
    saved: Option<Value>,
    fail_related: bool,
    deny_second_wiki: bool,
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
        if provider == "tmdb" && !self.siblings.is_empty() {
            return Related {
                siblings: self.siblings.clone(),
                ..Default::default()
            };
        }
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
        if self.deny_second_wiki && name == "wikidata" && calls.iter().any(|v| v == "wikidata") {
            return Err(ConnectError::unavailable("second request"));
        }
        if self.deny_second_subject && name == "bangumi" && calls.iter().any(|v| v == "bangumi") {
            return Err(ConnectError::unavailable("second request"));
        }
        calls.push(name.to_owned());
        if self.unavailable == name {
            return Err(ConnectError::invalid_argument("not configured"));
        }
        if self.direct {
            return Source::configured_client(name, lang, kind, "fixture".into(), None);
        }
        if let Some(client) = &self.backend {
            return client.source(name, lang, kind);
        }
        Err(ConnectError::new(ErrorCode::Unavailable, "offline"))
    }
    fn attach(&self, src: Source) -> Source {
        if self.direct {
            return src;
        }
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
        (!self.art || self.recover_frame).then(|| "still".into())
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

fn supplement_sites() -> Router {
    Router::new().fallback(|uri: Uri| async move {
        let path = uri.path();
        let moved = |to: &str| (StatusCode::FOUND,[("location",to.to_owned())]).into_response();
        let claim = |v:Value| json!([{"mainsnak":{"datavalue":{"value":v}}}]);
        let data = match path {
            "/api.themoviedb.org/3/tv/43/season/1/credits" => json!({"cast":[]}),
            "/www.wikidata.org/wiki/Special:EntityData/Q43.json" => json!({"entities":{"Q43":{"id":"Q43","claims":{"P4983":claim(json!("43")),"P4529":claim(json!("55"))}}}}),
            "/api.tvmaze.com/shows/22" => json!({"id":22,"name":"Different","premiered":"2022-02-01","externals":{"imdb":"tt1234567"}}),
            "/thetvdb.com/dereferrer/series/78" => return moved("https://thetvdb.com/series/show-78"),
            "/thetvdb.com/series/show-78" => return r#"<div id="series_basic_info"><li><strong>TheTVDB.com Series ID</strong><span>78</span></li><li><strong>First Aired</strong><span>May 1, 2015</span></li></div>"#.into_response(),
            "/api.themoviedb.org/3/tv/42" => json!({"id":42,"name":"Series","external_ids":{"imdb_id":"tt1234567"}}),
            "/api.themoviedb.org/3/tv/42/season/1/credits" => json!({"cast":[{"id":7,"name":"Ann","character":"Claire"}],"crew":[{"job":"Writer","name":"Lin"},{"job":"Screenplay","name":"Lin"},{"job":"Director","name":"Sam"}]}),
            "/api.bgm.tv/v0/subjects/3/persons" => json!([{"relation":"动画制作","name":"New Studio"},{"relation":"导演","name":"Lin"},{"relation":"制片","name":"Ann"}]),
            "/www.wikidata.org/wiki/Special:EntityData/Q42.json" => json!({"entities":{"Q42":{"id":"Q42","labels":{"zh":{"value":"影集"}},"claims":{
                "P4983":claim(json!("42")),"P4947":claim(json!("42")),"P345":claim(json!("tt1234567")),
                "P1476":claim(json!({"text":"Origin"})),"P4529":claim(json!("55")),
                "P161":[{"mainsnak":{"datavalue":{"value":{"id":"Q1"}}}},{"mainsnak":{"datavalue":{"value":{"id":"Q2"}}}}],
                "P57":claim(json!({"id":"Q3"})), "P364":claim(json!({"id":"Q4"}))
            }}}}),
            "/www.wikidata.org/w/api.php" => json!({"entities":{"Q1":{"id":"Q1","labels":{"en":{"value":"Amy"}}},"Q2":{"id":"Q2","labels":{"zh":{"value":"李花"}}},"Q3":{"id":"Q3","labels":{"en":{"value":"Liu"}}},"Q4":{"id":"Q9"}}}),
            "/api.tvmaze.com/lookup/shows" => return moved("https://api.tvmaze.com/shows/21"),
            "/api.tvmaze.com/shows/21" => json!({"id":21,"name":"Show","externals":{"imdb":"tt1234567","thetvdb":77}}),
            "/api.tvmaze.com/shows/21/episodebynumber" => json!({"season":1,"number":2,"name":"Arrival","type":"regular","airdate":"2020-02-01","_links":{"show":{"href":"https://api.tvmaze.com/shows/21"}}}),
            "/thetvdb.com/dereferrer/series/77" => return moved("https://thetvdb.com/series/show-77"),
            "/thetvdb.com/series/show-77" => return r#"<div id="series_basic_info"><li><strong>TheTVDB.com Series ID</strong><span>77</span></li></div><a href="https://www.imdb.com/title/tt1234567/">IMDB</a><img src="https://artworks.thetvdb.com/banners/fanart/a.jpg">"#.into_response(),
            "/thetvdb.com/series/show-77/allseasons/official" => return r#"<li class="list-group-item"><h4><span class="episode-label">S01E02</span><a href="/series/show-77/episodes/123">Start</a></h4><ul><li>February 1, 2020</li></ul><div class="list-group-item-text"><p>Synopsis</p></div></li>"#.into_response(),
            "/movie.douban.com/subject/55/" => return r#"<div id="info">tt1234567</div><script type="application/ld+json">{"@type":"Movie","name":"影院","datePublished":"2020-01-01","url":"/subject/55/","description":"故事"}</script>"#.into_response(),
            _ => return StatusCode::NOT_FOUND.into_response()
        };
        Json(data).into_response()
    })
}

fn episode_job() -> Job {
    let mut job = Job::new("series", "Show", "zh-CN");
    job.season = "1".into();
    job.episode = "2".into();
    job
}

#[tokio::test]
async fn verified_sources_fill_only_missing_facts_and_keep_episode_evidence_local() {
    let host = Fixture {
        direct: true,
        ..Default::default()
    };
    websites(supplement_sites(), async {
        let mut j = episode_job();
        let mut data = json!({"wikidata":"Q42","title":"Original","imdb":"tt1234567"});
        fill(&host, &j, "tmdb", "42", &mut data, true).await;
        assert_eq!(data["title"], "Original");
        assert_eq!(data["actors"], "Ann");
        assert!(data["_credits"].is_array());
        assert_eq!(data["writer"], "Lin");
        assert_eq!(data["episodeTitle"], "Arrival");
        assert_eq!(data["episodeSummary"], "Synopsis");
        assert!(data["_tvdb"].is_null() && data["_tvmaze"].is_null());
        assert!(data["backdrop"].as_str().unwrap().ends_with("fanart/a.jpg"));
        let blocked = Fixture {
            direct: true,
            deny_second_wiki: true,
            ..Default::default()
        };
        let mut partial = json!({"wikidata":"Q42"});
        fill(
            &blocked,
            &Job::new("movie", "Film", "zh-CN"),
            "tmdb",
            "42",
            &mut partial,
            false,
        )
        .await;
        assert!(partial["summary"].is_null());
        let mut film = json!({"wikidata":"Q42"});
        fill(
            &host,
            &Job::new("movie", "Film", "zh-CN"),
            "tmdb",
            "42",
            &mut film,
            false,
        )
        .await;
        assert_eq!(film["actors"], "Amy、李花");
        assert_eq!(film["directors"], "Liu");
        assert_eq!(film["summary"], "故事");
        assert!(film["language"].is_null());
        j.identification = Some(json!({"verified":{"season":"1"}}));
        j.season = "8".into();
        for mut fields in [
            json!({"actors":"Retain","_tvdb":"77","imdb":"tt1234567"}),
            json!({"_credits":[1]}),
            json!({}),
        ] {
            let before = fields.clone();
            if before.as_object().unwrap().is_empty() {
                j.locked.push("actors".into());
            }
            fill(&host, &j, "tmdb", "42", &mut fields, false).await;
            assert_eq!(fields["writer"], "Lin");
            assert_eq!(fields["_credits"], before["_credits"]);
            assert!(fields["episodeTitle"].is_null());
        }
        j.locked.clear();
        j.kind = "anime".into();
        for (source, id) in [("bangumi", "3"), ("tmdb", "44")] {
            let mut data = json!({"bangumiId":"3"});
            fill(&host, &j, source, id, &mut data, false).await;
            assert_eq!(data["studio"], "New Studio");
            assert_eq!(data["directors"], "Lin");
        }
        let mut data = json!({"imdb":"tt1234567","_tvdb":"77"});
        fill(
            &Client::default(),
            &episode_job(),
            "tvmaze",
            "21",
            &mut data,
            false,
        )
        .await;
        assert_eq!(data["episodeSummary"], "Synopsis");
    })
    .await;
}

#[tokio::test]
async fn linked_seasons_require_matching_unlocked_series_and_identifiers() {
    let mut j = episode_job();
    j.kind = "anime".into();
    j.fields = json!({"_tmdbHint":"42","imdb":"tt1234567"});
    let good = json!({"series":"Show","year":"","locked":[],"fields":{"country":"Japan","imdb":"tt1234567","title":"wrong season"}});
    let mut siblings = vec![];
    for (k, v) in [
        ("series", json!("Other")),
        ("year", json!("2019")),
        ("locked", json!(["country"])),
        ("fields", json!({"country":"Wrong","imdb":"tt9999999"})),
    ] {
        let mut row = good.clone();
        row[k] = v;
        if k != "fields" {
            row["fields"]["country"] = json!("Wrong");
        }
        siblings.push(row);
    }
    siblings.push(json!({"series":"Show","year":"","locked":[],"fields":{"language":"Japanese"}}));
    siblings.push(good);
    let host = Fixture {
        siblings,
        ..Default::default()
    };
    let mut data = json!({});
    fill(&host, &j, "bangumi", "3", &mut data, false).await;
    assert_eq!(data, json!({"country":"Japan","language":"Japanese"}));
    j.locked = WORK
        .iter()
        .chain(SEASON)
        .chain(EPISODE)
        .map(|k| k.to_string())
        .collect();
    fill(&host, &j, "bangumi", "3", &mut data, true).await;
    assert_eq!(data, json!({"country":"Japan","language":"Japanese"}));
}

#[tokio::test]
async fn failed_artwork_does_not_displace_recovered_frames_or_locked_images() {
    let host = Fixture {
        art: true,
        recover_frame: true,
        unavailable: "tmdb",
        ..Default::default()
    };
    let mut j: Job = serde_json::from_value(series_job()).unwrap();
    let url = "https://static.tvmaze.com/uploads/images/large/missing.jpg";
    j.fields = json!({"still":url,"poster":url,"_remember":{"provider":"tmdb","id":"66584"}});
    run(&host, &host, &mut j, "").await;
    assert_eq!(j.fields["still"], "still");
    j.public_translation = false;
    j.fields["still"] = json!(url);
    run(&host, &host, &mut j, "").await;
    assert_eq!(j.fields["still"], url);
}

#[tokio::test]
async fn invalid_bindings_and_conflicts_do_not_start_supplemental_requests() {
    let host = Fixture::default();
    let mut j = episode_job();
    for (provider, id, fields, mut data) in [
        ("tmdb", "bad", json!({}), json!({})),
        ("other", "1", json!({}), json!({})),
        ("tmdb", "1", json!({}), json!({"_mappingConflict":true})),
        ("tmdb", "1", json!({}), json!({"_pendingBangumi":true})),
        ("tmdb", "1", json!({"mediaType":"movie"}), json!({})),
        (
            "tmdb",
            "1",
            json!({"date":"2016-01-01"}),
            json!({"date":"2019-02-01"}),
        ),
    ] {
        j.fields = fields;
        let before = data.clone();
        fill(&host, &j, provider, id, &mut data, true).await;
        assert_eq!(data, before);
    }
    assert!(host.calls.lock().unwrap().is_empty());
    for fields in [
        json!({"_mappedEpisode":true}),
        json!({"wikidata":"Q2"}),
        json!({"_tvdb":"77"}),
        Value::Null,
    ] {
        j.fields = json!({});
        let mut data = fields.clone();
        fill(&host, &j, "tmdb", "42", &mut data, false).await;
        assert!(data["_tvdb"].is_null());
    }
    for keys in [WORK.to_vec(), [WORK, SEASON].concat()] {
        j.locked = keys.iter().map(|s| s.to_string()).collect();
        let mut data = json!({});
        fill(&host, &j, "tmdb", "42", &mut data, false).await;
        assert_eq!(data, json!({}));
    }
    j.locked.clear();
    j.fields = json!({"groupId":"custom"});
    let mut data = json!({});
    fill(&host, &j, "tmdb", "42", &mut data, false).await;
    j.kind = "anime".into();
    j.fields = json!({});
    j.season = "0".into();
    fill(&host, &j, "tmdb", "42", &mut data, false).await;
    assert_eq!(data, json!({}));
    let private = Fixture {
        private: Some(true),
        ..Default::default()
    };
    j.provider = "av".into();
    assert_eq!(run(&private, &private, &mut j, "").await.days, -1);
    assert!(j.fields["still"].is_null());
}

#[tokio::test]
async fn supplemental_credits_respect_existing_rows_locks_and_provider_errors() {
    let host = Fixture {
        direct: true,
        ..Default::default()
    };
    websites(supplement_sites(), async {
        for (id, fields, locked) in [
            ("42", json!({"_credits":[1]}), false),
            ("42", json!({}), true),
            ("43", json!({}), false),
        ] {
            let mut j = episode_job();
            j.fields = fields;
            if locked {
                j.locked.push("poster".into());
            }
            let mut data = json!({});
            fill(&host, &j, "tmdb", id, &mut data, true).await;
            assert!(data["_credits"].is_null());
            if id == "42" {
                assert_eq!(data["actors"], "Ann");
            } else {
                assert!(data["actors"].is_null());
            }
        }
        let j = episode_job();
        for mut data in [
            json!({"imdb":"tt9999999"}),
            json!({"wikidata":"Q999","imdb":"tt9999999"}),
        ] {
            fill(&host, &j, "tmdb", "42", &mut data, true).await;
            assert!(data["title"].is_null());
        }
        for mut data in [
            json!({"_tvdb":"999"}),
            json!({"_tvdb":"78","date":"2022-01-01"}),
            json!({"_tvmaze":"22","imdb":"tt1234567","date":"2000"}),
        ] {
            fill(&host, &j, "tmdb", "99", &mut data, false).await;
            assert!(data["title"].is_null());
            assert!(data["_tvdb"].is_null());
        }
        let mut data = json!({"_tvmaze":"22","imdb":"tt1234567"});
        fill(&host, &j, "tmdb", "99", &mut data, false).await;
        assert_eq!(data["title"], "Different");
        assert!(data["episodeTitle"].is_null());
    })
    .await;
}

#[tokio::test]
async fn fallback_keeps_existing_episode_summaries_and_rejects_unrelated_dates() {
    let host = Fixture {
        direct: true,
        ..Default::default()
    };
    websites(supplement_sites(),async {
        for kind in ["series","anime"] {
            let mut job=episode_job();
            job.kind=kind.into();
            let mut data=json!({"imdb":"tt1234567","episodeAirDate":"2020-02-01","_tvdb":"77","wikidata":"Q42"});
            if kind=="series" {data["episodeSummary"]=json!("Kept");}
            fill(&host,&job,"tmdb","42",&mut data,false).await;
            assert_eq!(data["episodeSummary"],if kind=="series" {"Kept"} else {"Synopsis"});
        }
        let j=episode_job();
        let mut data=json!({"wikidata":"Q43"});
        fill(&host,&j,"tmdb","43",&mut data,false).await;
        assert!(data["imdb"].is_null());
        let mut movie=Job::new("movie","Film","zh-CN");
        movie.fields=json!({"mediaType":"movie"});
        let mut blank=json!({});
        fill(&host,&Job::new("series","Show","zh"),"tmdb","42",&mut blank,true).await;
        assert_eq!(blank,json!({}));
        fill(&host,&j,"tvmaze","21",&mut blank,false).await;
        assert_eq!(blank,json!({}));
        let mut data=json!({"wikidata":"Q42","date":"2017"});
        fill(&host,&movie,"tmdb","42",&mut data,true).await;
        assert_eq!(data["date"],"2017");
        assert!(data["summary"].is_null());
        movie.locked=["title","summary","directors","actors","genres","date"].map(str::to_owned).to_vec();
        let mut data=json!({"wikidata":"Q42"});
        fill(&host,&movie,"tmdb","42",&mut data,false).await;
        assert!(data["summary"].is_null());
        let mut j=episode_job();
        j.locked=WORK.iter().chain(SEASON).filter(|k|**k!="companies").map(|k|k.to_string()).collect();
        j.fields=json!({"imdb":"tt1234567","_tvdb":"77"});
        j.season="0".into();
        let mut data=json!({});
        fill(&host,&j,"tmdb","42",&mut data,false).await;
        assert_eq!(data,json!({}));
    }).await;
}
