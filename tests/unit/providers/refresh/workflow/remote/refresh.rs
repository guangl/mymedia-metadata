use super::{anime, client, fixture};
use crate::{
    providers::media::MediaProvider,
    refresh::{Host, Job, collection::collect, workflow::run},
    resolution::Choice,
};
use serde_json::{Value, json};

fn manual(p: &str, id: &str) -> Job {
    let mut job = Job::new("series", "Show", "zh-CN");
    job.provider = p.into();
    job.external_id = id.into();
    job.automatic = false;
    job
}

async fn exercise(h: &impl Host) {
    let mut j = manual("tmdb", "");
    j.series = "Error".into();
    assert!(collect(h, &j, &mut vec![]).await.is_err());
    j.series = "Found".into();
    assert_eq!(collect(h, &j, &mut vec![]).await.unwrap().unwrap().1, "42");
    j.external_id = "99".into();
    assert!(collect(h, &j, &mut vec![]).await.is_err());
    j.provider = "bad".into();
    assert!(collect(h, &j, &mut vec![]).await.is_err());
    j = anime();
    j.fields = json!({"bangumiId":"1"});
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    j.fields = json!({});
    j.path = "/show [bangumiid=1]/ep.mkv".into();
    j.root = "/".into();
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    j = anime();
    j.season = "2".into();
    assert_eq!(
        collect(h, &j, &mut vec![]).await.unwrap().unwrap().0,
        "tmdb"
    );
    j = anime();
    j.fields = json!({});
    j.series = "Found".into();
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    for id in ["1", "2"] {
        j = manual("tvmaze", id);
        j.automatic = true;
        j.episode = "1".into();
        j.season = "1".into();
        assert_eq!(
            collect(h, &j, &mut vec![]).await.unwrap().unwrap().0,
            "tvmaze"
        );
    }
    for (id, expected) in [
        ("Q1", "Previous"),
        ("Q2", "New plot"),
        ("Q3", "Linked plot"),
    ] {
        j = manual("wikidata", id);
        j.kind = "movie".into();
        j.automatic = true;
        j.year = "2025".into();
        j.fields = json!({"_automatic":true,"wikidata":id,"summary":"Previous","_summarySource":{"page":1}});
        let (_, _, fields) = collect(h, &j, &mut vec![]).await.unwrap().unwrap();
        assert_eq!(fields["summary"], expected, "{id}");
    }
    j = Job::new("movie", "Alias", "en");
    j.year = "2025".into();
    assert_eq!(
        collect(h, &j, &mut vec![]).await.unwrap().unwrap().0,
        "wikidata"
    );
    j = Job::new("movie", "Found", "en");
    assert_eq!(
        collect(h, &j, &mut vec![]).await.unwrap().unwrap().0,
        "tmdb"
    );
    j = manual("tmdb", "42");
    for id in ["1", "99"] {
        j.fields = json!({"bangumiId":id});
        assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    }
    j = manual("tvmaze", "");
    j.fields = json!({"_remember":{"provider":"tvmaze","id":"1"}});
    assert_eq!(collect(h, &j, &mut vec![]).await.unwrap().unwrap().1, "1");
    j = manual("bangumi", "1");
    j.automatic = true;
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    j = manual("av", "");
    j.kind = "movie".into();
    j.path = "ABC-123.mp4".into();
    j.automatic = true;
    let result = collect(h, &j, &mut vec![]).await;
    assert!(result.is_err() || result.unwrap().unwrap().0 == "av");
}

#[tokio::test]
async fn direct_and_embedded_requests_resolve_the_same_public_sources() {
    let f = fixture().await;
    exercise(&f).await;
    let c = client().await;
    exercise(&c).await;
}

#[tokio::test]
async fn ai_retries_only_safe_unbound_queries() {
    let mut f = fixture().await;
    let mut j = manual("tmdb", "");
    f.choice = Some(Choice::Match(MediaProvider::Bangumi, "1".into()));
    for (name, fields) in [
        ("", json!({})),
        ("a/b", json!({})),
        ("Show", json!({"groupId":"g"})),
        ("Show", json!({"_tmdbHint":"42"})),
        ("Show", json!({"bangumiId":"1"})),
        ("Show", json!({"_remember":{"provider":"tmdb","id":"bad"}})),
        ("Show", json!({"_remember":{"provider":"bangumi","id":"1"}})),
    ] {
        j.series = name.into();
        j.fields = fields;
        let result = collect(&f, &j, &mut vec![]).await.unwrap();
        assert_eq!(result.is_some(), j.fields["_remember"].is_object());
    }
    j.fields = json!({});
    let fields = collect(&f, &j, &mut vec![]).await.unwrap().unwrap().2;
    assert_eq!(fields["bangumiId"], "1");
    assert_eq!(fields["_aiMatch"], true);
    f.choice = Some(Choice::Search("Nothing".into()));
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_none());
    f.choice = Some(Choice::Search("Found".into()));
    assert_eq!(
        collect(&f, &j, &mut vec![]).await.unwrap().unwrap().0,
        "tmdb"
    );
    f.choice = None;
    f.completion = Some(json!({}));
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_none());
    j.provider = "wikidata".into();
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_none());
}

#[tokio::test]
async fn automatic_refresh_handles_unavailable_sources_and_cached_works() {
    let mut f = fixture().await;
    f.unavailable = "tmdb";
    let mut j = Job::new("movie", "Film", "en");
    let result = run(&f, &f, &mut j, "").await;
    assert_eq!(result.note, "已本地识别，未配置 TMDB");
    j.year = "2025".into();
    let result = collect(&f, &j, &mut vec![]).await.unwrap().unwrap();
    assert_eq!(result.0, "wikidata");
    j = anime();
    j.season = "2".into();
    assert!(
        collect(&f, &j, &mut vec![])
            .await
            .unwrap()
            .unwrap()
            .1
            .is_empty()
    );
    f.unavailable = "bangumi";
    j = manual("tmdb", "42");
    j.fields["bangumiId"] = json!("1");
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_some());
    j = anime();
    j.fields = json!({"bangumiId":"1"});
    j.series = "Found".into();
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_some());
    f.unavailable = "";
    f.fail_related = true;
    j = manual("tmdb", "42");
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_some());
    f.fail_related = false;
    f.saved = Some(json!({"title":"Stored"}));
    for (p, id) in [("tmdb", "42"), ("av", "")] {
        j = manual(p, id);
        j.kind = "movie".into();
        j.automatic = true;
        j.path = "ABC-123.mp4".into();
        assert_eq!(
            collect(&f, &j, &mut vec![]).await.unwrap().unwrap().2["title"],
            "Stored"
        );
        j.locked.push("title".into());
        assert_ne!(
            collect(&f, &j, &mut vec![]).await.unwrap().unwrap().2["title"],
            "Stored"
        );
        j.locked.clear();
        j.external_id = "42".into();
        j.force_refresh = true;
        assert_ne!(
            collect(&f, &j, &mut vec![]).await.unwrap().unwrap().2["title"],
            "Stored"
        );
    }
}

#[tokio::test]
async fn private_failures_preserve_locks_and_require_landscape_jackets() {
    let mut f = fixture().await;
    for (failed, art, lock, size) in [
        (false, false, "", (100, 100)),
        (true, false, "", (100, 0)),
        (false, true, "", (100, 1)),
        (false, false, "poster", (100, 1)),
        (false, false, "backdrop", (100, 1)),
    ] {
        f.art = art;
        f.size = Some(size);
        f.private = Some(failed);
        let mut j = manual("av", "");
        j.kind = "movie".into();
        j.locked.push(lock.into());
        let out = run(&f, &f, &mut j, "previous").await;
        assert_eq!(out.days, if failed { -1 } else { 0 });
        assert!(j.fields["backdrop"].is_null());
    }
    let mut j = manual("av", "");
    j.kind = "movie".into();
    j.fields = json!({"backdrop":"url","still":"local-cover"});
    run(&f, &f, &mut j, "").await;
    assert_eq!(j.fields["backdrop"], "url");
}

#[tokio::test]
async fn publication_compares_previous_local_and_remote_cover_widths() {
    let mut f = fixture().await;
    for (id, prior, expected) in [
        ("1", "", "remote"),
        ("1", "wide-1440-q90-v1.webp", "wide-1440-q90-v1.webp"),
        ("94", "frame", "local-cover"),
        ("95", "small-1440-q90-v1.webp", "frame"),
        ("96", "", "frame"),
    ] {
        let mut j = manual("tmdb", id);
        j.episode = "1".into();
        let out = run(&f, &f, &mut j, prior).await;
        assert_eq!(out.thumbnail, expected);
        assert_eq!(j.fields["logo"], "logo");
    }
    let mut j = manual("tmdb", "");
    assert_eq!(run(&f, &f, &mut j, "").await.note, "未找到唯一匹配");
    f.pending = true;
    for days in [0, 6] {
        let mut j = manual("tmdb", "42");
        j.kind = "movie".into();
        j.days = days;
        let out = run(&f, &f, &mut j, "").await;
        assert_eq!(out.days, 1);
        assert_eq!(out.note, "已采集，部分资料待翻译");
    }
    for p in ["local", "tmdb"] {
        let mut j = manual(p, "42");
        j.kind = "movie".into();
        j.fields["gallery"] = json!("pictures");
        j.fields["backdrop"] = Value::Null;
        run(&f, &f, &mut j, "").await;
        assert!(j.fields["still"].is_null());
    }
}

async fn check_binding_guards(h: &impl Host) {
    for (key, value) in [
        ("mediaType", "movie"),
        ("groupId", "g"),
        ("bangumiId", "2"),
        ("", ""),
    ] {
        let mut j = anime();
        j.season = "2".into();
        j.fields = json!({});
        j.series = "Found".into();
        if !key.is_empty() {
            j.fields[key] = json!(value);
        }
        assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    }
    for lock in ["title", "bangumiId"] {
        let mut j = anime();
        j.fields = json!({});
        j.series = "Found".into();
        j.locked.push(lock.into());
        assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    }
    let mut j = anime();
    j.automatic = false;
    j.provider = "tmdb".into();
    j.external_id = "42".into();
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    j.automatic = true;
    j.fields["groupId"] = json!("g");
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    j = manual("tvmaze", "3");
    j.automatic = true;
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
    j = manual("tmdb", "");
    j.automatic = true;
    j.external_id = "42".into();
    j.kind = "anime".into();
    assert!(collect(h, &j, &mut vec![]).await.unwrap().is_some());
}

#[tokio::test]
async fn sequel_search_and_existing_identifiers_do_not_override_locks() {
    let mut f = fixture().await;
    check_binding_guards(&f).await;
    check_binding_guards(&client().await).await;
    let mut j = anime();
    j.fields["_tmdbHint"] = json!("99");
    j.season = "2".into();
    assert!(collect(&f, &j, &mut vec![]).await.is_err());
    j = manual("tmdb", "");
    j.automatic = true;
    j.external_id = "42".into();
    j.kind = "movie".into();
    j.fields = json!({"_remember":{"provider":"tmdb","id":"42"}});
    for (season, episode) in [("1", "1"), ("1", "")] {
        j.season = season.into();
        j.episode = episode.into();
        assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_some());
    }
    j = Job::new("movie", "Title", "en");
    j.fields = json!({"_remember":{"provider":"tmdb","id":"1"}});
    assert_eq!(collect(&f, &j, &mut vec![]).await.unwrap().unwrap().1, "1");
    j.provider = "av".into();
    j.path = "unknown.mkv".into();
    assert_eq!(collect(&f, &j, &mut vec![]).await.unwrap().unwrap().0, "av");
    for (id, season, episode) in [("", "", ""), ("Q1", "1", ""), ("Q1", "", "1")] {
        j = manual("wikidata", id);
        j.automatic = true;
        j.kind = "movie".into();
        j.season = season.into();
        j.episode = episode.into();
        let work = collect(&f, &j, &mut vec![]).await.unwrap();
        assert_eq!(work.is_some(), !id.is_empty());
    }
    f.choice = Some(Choice::Match(MediaProvider::Tmdb, "99".into()));
    assert!(collect(&f, &manual("tmdb", ""), &mut vec![]).await.is_err());
    let mut j = manual("tmdb", "89");
    assert_eq!(run(&f, &f, &mut j, "").await.thumbnail, "remote");
}

#[tokio::test]
async fn lookup_failures_do_not_trigger_unsafe_fallbacks() {
    let mut f = fixture().await;
    let mut j = Job::new("series", "Unknown", "en");
    j.external_id = "1".into();
    f.choice = Some(Choice::Search("Found".into()));
    assert!(collect(&f, &j, &mut vec![]).await.unwrap().is_none());
    j = Job::new("movie", "Denied", "en");
    j.year = "2025".into();
    f.unavailable = "tmdb";
    assert!(collect(&f, &j, &mut vec![]).await.is_err());
    f.backend = None;
    assert!(collect(&f, &j, &mut vec![]).await.is_err());
}
