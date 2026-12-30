use super::series_job;
use crate::harvest::patch;
use crate::refresh::collection::{allow_episode_plot, allow_movie_plot, allow_wikidata_movie};
use crate::refresh::{Job, kind, policy, preview, scan, translation};
use chrono::{NaiveDate, Utc};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[test]
fn reuse_requires_consistent_identity_year_and_episode_group() {
    for (category, season, requested, expected) in [
        ("movie", "", "", "movie"),
        ("series", "", "", "tv"),
        ("documentary", "", "auto", "movie"),
        ("documentary", "2", "", "tv"),
        ("series", "", "movie", "movie"),
    ] {
        assert_eq!(kind(category, season, requested), expected);
    }
    for (category, provider, path, expected) in [
        ("movie", "auto", "ABC-123.mp4", "av"),
        ("movie", "auto", "ABC-123 [tmdbid=2].mp4", "auto"),
        ("movie", "auto", "Moon.mp4", "auto"),
        ("movie", "tmdb", "ABC-123.mp4", "tmdb"),
        ("series", "auto", "ABC-123.mp4", "auto"),
    ] {
        assert_eq!(scan::source(category, provider, path), expected);
    }
    let mut file = json!({"title":"Show","year":"2025","season":"2","episode":"4","path":"/series/show.mkv","problem":"","source":"auto"});
    let row = json!({"series":"Show","provider":"tmdb","external_id":"44","year":"2025","season":"2","episode":"1","problem":"","meta_group_id":"uk"});
    let remember = |file: &Value, row: &Value| scan::remember(file, std::slice::from_ref(row));
    let result = scan::remember(&file, &[row.clone(), row.clone()]);
    assert_eq!(result["attributes"]["_tmdbHint"], "44");
    assert_eq!(result["attributes"]["groupId"], "uk");
    for (key, v) in [
        ("provider", json!("local")),
        ("external_id", json!("")),
        ("held", json!(true)),
        ("problem", json!("bad")),
        ("episode", json!("")),
        ("year", json!("2024")),
        ("year", json!("")),
    ] {
        let mut r = row.clone();
        r[key] = v;
        assert!(remember(&file, &r).is_null());
    }
    for (key, v) in [
        ("provider", "tvmaze"),
        ("external_id", "1"),
        ("meta_group_id", "us"),
    ] {
        let mut r = row.clone();
        r[key] = json!(v);
        assert!(scan::remember(&file, &[row.clone(), r]).is_null());
    }
    let mut r = row.clone();
    r["year"] = json!("");
    for (date, ok) in [("2015", false), ("2025-01-01", true)] {
        r["meta_date"] = json!(date);
        assert_eq!(remember(&file, &r)["year"] == "2025", ok);
    }
    r["season"] = json!("3");
    assert!(remember(&file, &r)["attributes"]["groupId"].is_null());
    r["provider"] = json!("bangumi");
    assert!(remember(&file, &r).is_null());
    file["year"] = json!("");
    r["season"] = json!("2");
    r["meta_group_id"] = Value::Null;
    for source in ["bangumi", "tmdb", "local"] {
        file["source"] = json!(source);
        assert_eq!(remember(&file, &r).is_object(), source == "bangumi");
    }
    file["source"] = json!("auto");
    file["problem"] = json!("bad");
    assert!(!scan::candidates(&file).0);
    file["problem"] = json!("");
    file["path"] = json!("Show [bangumiid=2]");
    assert!(!scan::candidates(&file).0);
    file["path"] = json!("Show [tmdbid=44]");
    r["path"] = file["path"].clone();
    assert_eq!(
        scan::remember(&file, &[r.clone(), r.clone()]),
        json!({"series":"Show"})
    );
    for (key, v) in [
        ("episode", ""),
        ("year", "2000"),
        ("path", "Show [tmdbid=2]"),
        ("path", "unknown"),
    ] {
        let mut other = r.clone();
        other[key] = json!(v);
        assert!(remember(&file, &other).is_null());
    }
    let mut other = r.clone();
    other["series"] = json!("Other");
    assert!(scan::remember(&file, &[r, other]).is_null());
    file["episode"] = json!("");
    assert_eq!(scan::candidates(&file), (false, None));
}

#[test]
fn maintenance_requires_current_automatic_mapping_and_no_locks() {
    let mut row = json!({"kind":"anime","meta_automatic":true,"locks":0,"meta_group_id":"","provider":"tmdb","external_id":"44","mapped":"44","target_kind":"tv","air":"today"});
    for (key, v) in [
        ("kind", json!("movie")),
        ("meta_automatic", json!(false)),
        ("locks", json!(1)),
        ("meta_group_id", json!("us")),
        ("mapped", json!("55")),
        ("target_kind", json!("movie")),
    ] {
        let mut r = row.clone();
        r[key] = v;
        assert_eq!(scan::maintenance(&r, true, ""), None);
    }
    assert_eq!(scan::maintenance(&row, false, "").as_deref(), Some(""));
    assert_eq!(scan::maintenance(&row, true, "").as_deref(), Some("today"));
    row["external_id"] = json!("");
    assert_eq!(scan::maintenance(&row, true, ""), None);
    row["provider"] = json!("bangumi");
    row["path"] = json!("[tmdbid=44]");
    assert_eq!(scan::maintenance(&row, true, "new").as_deref(), Some("new"));
    row["path"] = json!("no tag");
    row["meta_tmdb_hint"] = json!("44");
    assert!(scan::maintenance(&row, true, "").is_some());
    scan::identification(&mut row);
    assert!(row["identification"].is_null());
    for n in [0, 1] {
        let mut r = json!({"identified":1,"bangumi_episode":n,"verified":1,"targets":[2]});
        scan::identification(&mut r);
        assert_eq!(r["identification"]["targets"], json!([n + 1]));
    }
    let mut j = Job::new("movie", "@ABC-123", "zh");
    assert!(scan::canonical_series(&j, "ABC-123").is_none());
    j.provider = "av".into();
    for id in ["", "x", "ABC-123"] {
        assert_eq!(scan::canonical_series(&j, id).is_some(), id == "ABC-123");
    }
    j.locked.push("series".into());
    assert!(scan::canonical_series(&j, "ABC-123").is_none());
    for (k, p, c, want) in [
        ("music", "", true, Some("local")),
        ("music", "auto", true, None),
        ("novel", "auto", false, None),
        ("movie", "", true, Some("auto")),
        ("movie", "tmdb", false, Some("tmdb")),
        ("movie", "bad", true, None),
    ] {
        assert_eq!(scan::library_source(k, p, c).ok(), want);
    }
}

#[test]
fn rescan_keeps_claim_only_for_probe_backfill() {
    let mut file = json!({"title":"new","year":"2022","fp":"new","problem":"","upgrade_from":"old","kind":"movie"});
    let mut old = json!({"prior_id":3,"prior_series":"edited","prior_locked":["series"],"active":true,"prior_fp":"new","prior_problem":"","probed":true});
    let prior = json!({"series":"remembered","year":"2002"});
    for (fp, keep, preserve) in [
        ("new", true, true),
        ("old", false, true),
        ("different", false, false),
        ("x:kind", false, false),
    ] {
        old["prior_fp"] = json!(fp);
        let r = scan::reconcile(&file, &old, &prior);
        assert_eq!((r.keep_claim, r.preserve), (keep, preserve));
        assert_eq!(r.series, "edited");
    }
    old["prior_fp"] = json!("new");
    old["prior_problem"] = json!("bad");
    assert!(!scan::reconcile(&file, &old, &prior).keep_claim);
    file["problem"] = json!("bad");
    assert!(!scan::reconcile(&file, &old, &prior).keep_claim);
    old["probed"] = json!(false);
    assert!(scan::reconcile(&file, &old, &prior).keep_claim);
    old["active"] = json!(false);
    assert!(!scan::reconcile(&file, &old, &prior).keep_claim);
    file["problem"] = json!("");
    file["kind"] = json!("comic");
    let r = scan::reconcile(&file, &Value::Null, &prior);
    assert!(!r.refresh);
    assert_eq!(r.series, "remembered");
}

#[test]
fn preview_respects_identity_locale_and_later_disc_release() {
    let now = "2026-01-01T00:00:00Z"
        .parse::<chrono::DateTime<Utc>>()
        .unwrap();
    let poster = |s: &str| s == "poster";
    let fields = json!({"title":"标题","summary":"字".repeat(2000),"performerCount":1,"date":"2026-03-02","poster":"poster","_titleLocale":"zh"});
    let view = preview::view(&fields, now, poster);
    assert_eq!(view["solo"], true);
    assert_eq!(view["summary"].as_str().unwrap().chars().count(), 1800);
    for mut r in [
        json!({"kind":"movie"}),
        json!({"kind":"series","title":"Original","originalTitle":"known","year":2026}),
    ] {
        preview::apply_details(&mut r, &fields, now, poster);
        if r["kind"] == "movie" {
            assert_eq!(r["image"], "poster")
        } else {
            assert_eq!(r["originalTitle"], "known");
            assert_eq!(r["title"], "标题");
        }
    }
    for f in [
        json!({}),
        json!({"title":"no locale"}),
        json!({"title":"a".repeat(301),"_titleLocale":"en"}),
    ] {
        let mut r = json!({"kind":"series","year":2020,"title":"old"});
        preview::apply_details(&mut r, &f, now, poster);
        assert_eq!(r["title"], "old");
        r["kind"] = json!("movie");
        preview::apply_details(&mut r, &f, now, poster);
        assert!(r["image"].is_null());
    }
    for show in [
        json!({"kind":"series"}),
        json!({"kind":"av"}),
        json!({"kind":"av","releaseDate":"2026-02-01"}),
    ] {
        assert_eq!(
            preview::details(&show, &fields, now, poster)["date"],
            "2026-03-02"
        );
    }
    let show = json!({"kind":"av","releaseDate":"2025-02-01"});
    assert_eq!(
        preview::details(&show, &json!({"date":"2025-03-01"}), now, poster)["date"],
        "2025-02-01"
    );
    for (kind, p, id, want) in [
        ("av", "av", "ABC-123", Some((&1, true))),
        ("av", "av", "bad", None),
        ("series", "tmdb", "1", Some((&3, false))),
        ("series", "tmdb", "bad", None),
    ] {
        assert_eq!(
            preview::for_library(
                kind,
                p,
                id,
                [
                    (&1, "movie", "auto"),
                    (&2, "series", "tvmaze"),
                    (&3, "series", "tmdb")
                ]
                .into_iter()
            ),
            want
        );
    }
}

#[test]
fn numbered_posters_keep_only_confirmed_actresses_alongside_the_full_cast() {
    let record = json!({"fields":{
        "actresses":[" 甲 ", "乙", "", "甲"], "actors":["丙"], "other_cast":["丁"]
    }});
    let keys = ["actresses", "actors", "other_cast"];
    let source = patch(&record, "", "", &keys);
    assert_eq!(source["actors"], "甲、乙、丙、丁");
    assert_eq!(source["actresses"], "甲、乙");

    let mut job = Job::new("movie", "ABC-123", "zh-CN");
    job.fields = json!({"actors":"原名单"});
    policy::merge_response(&mut job, "av".into(), "ABC-123", &source, true);
    assert_eq!(job.fields["actresses"], "甲、乙");
    assert_eq!(job.fields["actors"], "原名单");

    let unknown = patch(&json!({"fields":{"actors":["丙"]}}), "", "", &keys);
    assert!(unknown.get("actresses").is_none());
}

#[test]
fn mapped_episode_and_private_summary_replacement_respect_locks() {
    let mut j: Job = serde_json::from_value(series_job()).unwrap();
    let new = json!({"_mappedEpisode":true,"_aiMatch":true,"_inferredChapter":true,"aliases":"alias","episodeAirDate":"2022-01-01"});
    for p in ["tmdb", "tmdb", "bangumi"] {
        j.provider = p.into();
        policy::merge_response(&mut j, p.into(), "45", &new, false);
        assert_eq!(j.fields["_aiMatch"]["provider"], p);
        assert_eq!(j.fields["_sourceAliases"], "alias");
    }
    assert_eq!(j.fields["_inferredChapter"], true);
    for (lang, locked, remove) in [
        ("ja", false, true),
        ("zh", true, false),
        ("en", false, false),
    ] {
        j.language = lang.into();
        j.fields["summary"] = json!("JAV Database");
        j.locked = if locked {
            vec!["summary".into()]
        } else {
            vec![]
        };
        policy::merge_response(
            &mut j,
            "av".into(),
            "ABC-123",
            &json!({"_identification":1}),
            true,
        );
        assert_eq!(j.fields["summary"].is_null(), remove);
        assert!(j.fields.get("_inferredChapter").is_none());
    }
    policy::save_title_evidence(&mut Value::Null.clone(), [false, false]);
    let mut f = json!({"summary":"old","still":"/images/posters/1","episodeTitle":"第2集","episodeSummary":"abc","_automatic":true,"wikidata":"Q1"});
    for still in ["bad", "https://image.tmdb.org/t/p/w500/a.jpg", "other"] {
        policy::merge(
            &mut f,
            &json!({"_credits":[1],"_setId":"2","_setMovie":true,"wikidata":"Q2","summary":"new","still":still,"episodeTitle":"第3集","episodeSummary":"こんにちは"}),
            &[],
            false,
            "zh-CN",
        );
    }
    assert_eq!(f["_credits"], json!([1]));
    assert_eq!(f["_setId"], "2");
    assert_eq!(f["episodeSummary"], "こんにちは");
    assert_eq!(f["still"], "https://image.tmdb.org/t/p/w500/a.jpg");
    policy::merge(
        &mut f,
        &json!({"summary":"attributed","_summarySource":{}}),
        &[],
        false,
        "zh-CN",
    );
    assert_eq!(f["summary"], "attributed");
}

#[test]
fn fallback_and_refresh_intervals_distinguish_partial_episodes() {
    let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let mut j = Job::new("anime", "Show", "zh-CN");
    j.fields = json!({"title":"作品","summary":"内容","_machineSource":{"status":"Released"},"date":"2025-01-01","episodeSummary":"内容","still":"url"});
    for (date, days) in [
        ("2027-01-01", 1),
        ("bad", 1),
        ("2026-01-01", 7),
        ("2025-01-01", 30),
    ] {
        j.fields["date"] = json!(date);
        assert_eq!(policy::refresh_days(&j.fields, 0, today), days);
    }
    let empty = json!({});
    assert_eq!(
        policy::finish(&mut j, &empty, false, true, today),
        ("已采集，部分资料待翻译", 30)
    );
    j.episode = "1".into();
    for (title, expected) in [
        ("こんにちは", json!("ja")),
        ("这是一段保留ア名字的中文剧情介绍", json!("zh")),
        ("한국어あ", Value::Null),
        ("第1集", Value::Null),
        ("标题", Value::Null),
    ] {
        j.fields["episodeTitle"] = json!(title);
        let (_, days) = policy::finish(&mut j, &empty, false, false, today);
        assert_eq!(j.fields["_episodeFallback"], expected, "{title}");
        if title == "第1集" {
            assert_eq!(days, 7);
        }
    }
    for (key, message, days) in [
        ("_mappingConflict", "已采集，分集资料待自动复查", 7),
        ("_pendingBangumi", "已采集，分集资料待补全", 1),
    ] {
        let new = json!({(key):true});
        assert!(!policy::complete(&new));
        assert_eq!(
            policy::finish(&mut j, &new, false, false, today),
            (message, days)
        );
    }
    j.fields["episodeTitle"] = Value::Null;
    assert_eq!(policy::finish(&mut j, &empty, true, false, today).1, 1);
    j.locked.push("episodeTitle".into());
    j.language = "en".into();
    assert_eq!(policy::finish(&mut j, &empty, false, false, today).1, 30);
    j.days = 9;
    j.provider = "av".into();
    let new = json!({"poster":"/images/posters/latest"});
    j.locked.push("poster".into());
    assert_eq!(policy::finish(&mut j, &new, true, false, today).1, 9);
    assert!(j.fields["poster"].is_null());
    j.locked.clear();
    policy::finish(&mut j, &new, true, false, today);
    assert_eq!(j.fields["poster"], new["poster"]);
}

#[test]
fn translations_require_verified_original_target_and_shareable_keys() {
    let mut j = Job::new("series", "Title", "zh-CN");
    j.provider = "tmdb".into();
    assert!(j.tmdb_hint().is_none());
    let source = json!({"title":"New","_titleLocale":"zh-CN","actors":"Name"});
    j.fields = json!({"title":"Foreign","actors":"Actor","_machine":{"title":"Foreign","actors":"Actor"},"_machineSource":{"title":"New"},"_machineTarget":{"title":"zh-CN","actors":"zh-CN"}});
    assert_eq!(policy::verified_titles(&j, &source), [false, false]);
    let inputs = translation::translation_inputs(&j.fields, &source, &[], &j.language);
    assert_eq!(inputs["title"], "New");
    policy::merge(&mut j.fields, &source, &[], false, &j.language);
    for lang in ["en", "es3", "English"] {
        let f =
            json!({"language":lang,"episodeTitle":"第2集","summary":"名","_zh":{"summary":true}});
        let inputs = translation::translation_inputs(&f, &f, &[], &j.language);
        assert_eq!(inputs.contains_key("language"), lang != "en");
        assert!(!inputs.contains_key("summary"));
    }
    let mut f = json!({"title":"中文作品","summary":"text","_summarySource":{},"_machine":{"title":"中文作品"},"_machineTarget":{"title":"zh-CN"},"_machineSource":{"title":"Old"}});
    for lang in ["zh-CN", "en"] {
        let inputs = translation::translation_inputs(&f, &json!({}), &[], lang);
        assert_eq!(inputs.contains_key("title"), lang == "en");
    }
    f["_machineSource"] = json!({});
    assert!(translation::translation_inputs(&f, &json!({}), &[], "en").is_empty());
    let locked = ["summary".into()];
    assert_eq!(
        translation::missing_fields(&f, &locked, false),
        ["genres", "tags"]
    );
    for key in ["", "text"] {
        f["summary"] = json!(key);
        translation::summary_sources(&mut f, &json!({"summary":"text"}), &locked);
        assert!(f["_summarySource"].is_object());
        translation::summary_sources(&mut f, &json!({"summary":"text"}), &[]);
    }
    assert!(f.get("_summarySource").is_none());
    let originals = BTreeMap::from([("title".into(), "中文作品".into())]);
    for _ in 0..2 {
        assert!(!translation::apply_translations(
            &mut j.fields,
            "zh-CN",
            &originals,
            &originals
        ));
    }
    assert!(!j.share_translations("", &originals));
    assert!(j.share_translations("12", &originals));
    j.provider = "av".into();
    assert!(!j.share_translations("12", &originals));
}

#[test]
fn invalid_machine_text_can_be_replaced_and_mixed_kana_still_needs_translation() {
    let mut f = json!({"title":"Foreign","_machine":{"title":"Foreign"},"_machineTarget":{"title":"zh-CN"}});
    let raw = json!({"title":"这是包含ア名字的一段中文剧情介绍","_zh":{"title":true}});
    policy::merge(&mut f, &raw, &[], false, "zh-CN");
    assert_eq!(f["title"], raw["title"]);
    assert_eq!(
        translation::translation_inputs(&f, &raw, &[], "zh-CN")["title"],
        raw["title"]
    );
}

#[test]
fn movie_plot_requires_release_year_and_unambiguous_link_evidence() {
    let mut j = Job::new("movie", "Show", "zh-CN");
    j.year = "2025".into();
    let mut source = json!({"date":"2025-01-01","wikidata":"Q1","summary":"brief"});
    assert!(!allow_movie_plot(&j, "Q1", &source));
    j.path = "[bangumiid=123]".into();
    assert!(!allow_wikidata_movie(&j));
    j.path.clear();
    j.fields["mediaType"] = json!("tv");
    assert!(!allow_wikidata_movie(&j));
    j.fields = json!({});
    for (s, e) in [("1", ""), ("", "2")] {
        j.season = s.into();
        j.episode = e.into();
        assert!(!allow_wikidata_movie(&j));
        assert!(!allow_movie_plot(&j, "Q1", &source));
    }
    j.season.clear();
    j.episode.clear();
    j.provider = "wikidata".into();
    assert!(!allow_movie_plot(&j, "Q1", &source));
    j.external_id = "Q1".into();
    assert!(!allow_movie_plot(&j, "Q1", &source));
    j.fields =
        json!({"_automatic":true,"wikidata":"Q1","summary":"brief","_machine":{"summary":"brief"}});
    assert!(!allow_movie_plot(&j, "Q1", &source));
    source["_enwiki"] = json!("Show");
    assert!(allow_movie_plot(&j, "Q1", &source));
    source["date"] = json!("2023");
    assert!(!allow_movie_plot(&j, "Q1", &source));
    source["date"] = json!("2025");
    source["_enwiki"] = Value::Null;
    j.fields["_summarySource"] = json!({});
    assert!(allow_movie_plot(&j, "Q1", &source));
    j.kind = "series".into();
    j.locked.push("episodeSummary".into());
    assert!(!allow_episode_plot(&j, &json!({"_tvmazeEpisode":true})));
    let mut fields = Value::Null;
    translation::summary_sources(&mut fields, &source, &[]);
    assert!(fields.is_null());
}

#[test]
fn retry_keeps_the_original_source_and_rejects_numbered_placeholders() {
    assert!(!translation::acceptable("zh-CN", "第2集"));
    assert!(!translation::acceptable_field("zh-CN", "companies", "かな"));
    let mut fields =
        json!({"actors":"123","_machine":{"actors":"123"},"_machineSource":{"actors":"old"}});
    assert!(translation::apply_translations(
        &mut fields,
        "zh-CN",
        &BTreeMap::from([("actors".into(), "123".into())]),
        &BTreeMap::new()
    ));
    assert_eq!(fields["_machineSource"]["actors"], "old");
}
