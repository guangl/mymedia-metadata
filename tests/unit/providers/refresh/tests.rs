use super::client::Client;
use super::mapping::{clear_previous_episode, lookup, parse};
use super::{
    Job, bangumi_hint,
    collection::{
        allow_episode_plot, allow_movie_plot, allow_wikidata_movie, allow_wikidata_series,
    },
    policy::{episode_interval, merge, refresh_days},
    policy::{save_title_evidence, verified_titles},
    scan, tmdb_hint,
    translation::{apply_translations, missing_fields, summary_sources, translation_inputs},
};
use crate::artwork::original_url;
use crate::mapping::episode::enrich;
use crate::matching::{combine, merge_link, missing};
use chrono::NaiveDate;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn check_title_evidence(job: &mut Job, source: &Value, expected: [bool; 2]) {
    let verified = verified_titles(job, source);
    save_title_evidence(&mut job.fields, verified);
    for (key, valid) in ["_verifiedTitle", "_verifiedOriginal"]
        .into_iter()
        .zip(expected)
    {
        if valid {
            assert_eq!(job.fields[key], true, "{key}");
        } else {
            assert!(job.fields.get(key).is_none(), "{key}");
        }
    }
}

#[test]
fn title_evidence_requires_the_active_provider_value_and_no_lock() {
    let mut job: Job = serde_json::from_value(series_job()).unwrap();
    job.provider = "tvmaze".into();
    job.locked = vec!["original".into()];
    job.fields = json!({
        "title":"我的私有片名","original":"Original",
        "_verifiedTitle":true,"_verifiedOriginal":true
    });
    let mut source = json!({"title":"Official Title","original":"Original","_pendingBangumi":true});
    merge(&mut job.fields, &source, &job.locked, false, &job.language);
    assert_eq!(job.fields["title"], "我的私有片名");
    check_title_evidence(&mut job, &source, [false, false]);
    job.locked.clear();
    check_title_evidence(&mut job, &source, [false, true]);
    job.fields["title"] = source["title"].clone();
    check_title_evidence(&mut job, &source, [true, true]);
    job.locked.push("title".into());
    check_title_evidence(&mut job, &source, [false, true]);
    job.locked.clear();
    check_title_evidence(
        &mut job,
        &json!({"title":42,"original":" "}),
        [false, false],
    );
    check_title_evidence(&mut job, &source, [true, true]);
    source["_mappingConflict"] = json!(true);
    check_title_evidence(&mut job, &source, [false, false]);
}

#[test]
fn translated_title_needs_matching_provenance_even_when_episode_translation_is_pending() {
    let mut job: Job = serde_json::from_value(series_job()).unwrap();
    job.provider = "tvmaze".into();
    let source =
        json!({"title":"Official Title","original":"Original","episodeSummary":"Episode plot."});
    merge(&mut job.fields, &source, &[], false, &job.language);
    let inputs = translation_inputs(&job.fields, &source, &[], &job.language);
    let translated = BTreeMap::from([("title".into(), "公开译名".into())]);
    assert!(apply_translations(
        &mut job.fields,
        &job.language,
        &inputs,
        &translated
    ));
    assert_eq!(job.fields["title"], "公开译名");
    check_title_evidence(&mut job, &source, [true, true]);
    let verified = job.fields.clone();
    for (key, changed) in [
        ("title", json!("手改译名")),
        ("_machine", json!({})),
        ("_machineSource", json!({"title":"Previous title"})),
        ("_machineTarget", json!({"title":"zh-TW"})),
    ] {
        job.fields = verified.clone();
        job.fields[key] = changed;
        check_title_evidence(&mut job, &source, [false, true]);
    }
    job.fields = verified;
    job.fields["original"] = json!("虚构原名");
    job.fields["_machine"]["original"] = json!("虚构原名");
    job.fields["_machineSource"]["original"] = source["original"].clone();
    job.fields["_machineTarget"]["original"] = json!("zh-CN");
    check_title_evidence(&mut job, &source, [true, false]);
    check_title_evidence(&mut job, &json!({}), [false, false]);
}

#[test]
fn private_or_non_provider_refresh_never_keeps_public_title_evidence() {
    let source = json!({"title":"Show","original":"Original"});
    let mut base = series_job();
    base["provider"] = json!("tvmaze");
    base["fields"] = json!({"title":"Show","original":"Original","_verifiedTitle":true,"_verifiedOriginal":true});
    for (key, value) in [
        ("provider", json!("av")),
        ("provider", json!("local")),
        ("public_translation", json!(false)),
    ] {
        let mut variant = base.clone();
        variant[key] = value;
        let mut job = serde_json::from_value(variant).unwrap();
        check_title_evidence(&mut job, &source, [false, false]);
    }
}

#[test]
fn complete_episodes_override_daily_rechecks_without_bangumi_id() {
    let fields = json!({"episodeTitle":"第一集","episodeSummary":"剧情","still":"local.jpg"});
    assert_eq!(episode_interval(&fields, 0, 1), 365);
    assert_eq!(episode_interval(&fields, 14, 1), 14);
    for key in ["episodeTitle", "episodeSummary", "still"] {
        let mut incomplete = fields.clone();
        incomplete[key] = json!("  ");
        assert_eq!(episode_interval(&incomplete, 0, 7), 7);
    }
}

#[test]
fn never_infers_an_episode_plot_and_tracks_only_the_active_summary_source() {
    let mut fields = json!({"title":"Show","summary":"Series plot.","episodeTitle":"Episode"});
    assert!(!missing_fields(&fields, &[], true).contains(&"episodeSummary"));
    let source = json!({"episodeSummary":"Episode plot.",
        "_episodeSummarySource":{"url":"https://en.wikipedia.org/w/index.php?oldid=123#ep1"}});
    merge(&mut fields, &source, &[], false, "zh-CN");
    summary_sources(&mut fields, &source, &[]);
    assert_eq!(fields["_episodeSummarySource"]["translated"], false);
    let raw = translation_inputs(&fields, &source, &[], "zh-CN");
    let translated = BTreeMap::from([("episodeSummary".into(), "本集剧情。".into())]);
    assert!(!apply_translations(&mut fields, "zh-CN", &raw, &translated));
    summary_sources(&mut fields, &source, &[]);
    assert_eq!(fields["_episodeSummarySource"]["translated"], true);
    summary_sources(
        &mut fields,
        &json!({"episodeSummary":"Replacement pending."}),
        &[],
    );
    assert_eq!(
        fields["_episodeSummarySource"]["url"],
        source["_episodeSummarySource"]["url"]
    );
    let official = json!({"episodeSummary":"来源新增的官方中文简介。"});
    merge(&mut fields, &official, &[], false, "zh-CN");
    summary_sources(&mut fields, &official, &[]);
    assert_eq!(fields["episodeSummary"], official["episodeSummary"]);
    assert!(fields.get("_episodeSummarySource").is_none());
}

#[test]
fn japanese_fallback_needs_translation_even_with_a_still_and_a_chinese_locale_tag() {
    let source = json!({"episodeTitle":"仲間ができた", "episodeSummary":"村を守る",
        "still":"local.jpg","_episodeFallback":"ja","_zh":{"episodeTitle":true}});
    assert_eq!(episode_interval(&source, 0, 1), 1);
    assert_eq!(episode_interval(&source, 0, 30), 7);
    assert_eq!(episode_interval(&source, 14, 1), 14);
    let texts = translation_inputs(&source, &source, &["episodeSummary".into()], "zh-CN");
    assert_eq!(json!(texts), json!({"episodeTitle":"仲間ができた"}));
}

#[test]
fn refresh_schedule_and_locks() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
    let mut f = json!({"title":"自定","summary":"简介","status":"Ended","ended":"2026-11-14"});
    assert_eq!(refresh_days(&f, 0, today), 30);
    f["ended"] = json!("2026-11-15");
    assert_eq!(refresh_days(&f, 0, today), 7);
    f["status"] = json!("Returning Series");
    assert_eq!(refresh_days(&f, 0, today), 1);
    assert_eq!(refresh_days(&json!({}), 0, today), 1);
    assert_eq!(refresh_days(&f, 11, today), 11);
    merge(
        &mut f,
        &json!({"summary":"","title":"新值","rating":8.9}),
        &["title".into()],
        true,
        "zh-CN",
    );
    assert_eq!(f["title"], "自定");
    assert_eq!(f["summary"], "简介");
    assert_eq!(f["rating"], "8.9");
}

#[test]
fn prefers_original_poster_urls_on_known_hosts_only() {
    for (source, expected) in [
        (
            "https://image.tmdb.org/t/p/w500/a.jpg",
            "https://image.tmdb.org/t/p/original/a.jpg",
        ),
        (
            "https://lain.bgm.tv/r/400/pic/cover/l/12/a.jpg",
            "https://lain.bgm.tv/pic/cover/l/12/a.jpg",
        ),
        (
            "https://static.tvmaze.com/uploads/images/medium_portrait/1/a.jpg",
            "https://static.tvmaze.com/uploads/images/original_untouched/1/a.jpg",
        ),
    ] {
        assert_eq!(original_url(source).as_deref(), Some(expected));
    }
    for bad in [
        "https://other.test/t/p/w500/a.jpg",
        "https://image.tmdb.org@other.test/t/p/w500/a.jpg",
        "http://image.tmdb.org/t/p/w500/a.jpg",
        "https://lain.bgm.tv/arbitrary",
    ] {
        assert!(original_url(bad).is_none());
    }
}

#[test]
fn chinese_episode_text_beats_original_only_for_verified_broadcast_offsets() {
    let primary = json!({"original":"同じ作品","date":"2022-10-15","episodeAirDate":"2022-10-22",
        "episodeTitle":"文化节","episodeSummary":"千代さんが三徹して"});
    let mut other = json!({"original":"同じ作品","date":"2022-10-16","episodeAirDate":"2022-10-23",
        "episodeTitle":"文化祭","episodeSummary":"・千代熬了三个通宵","still":"wrong"});
    let mut combined = primary.clone();
    assert!(combine(&mut combined, &other, "tmdb", "zh-CN", true));
    assert_eq!(combined["episodeSummary"], other["episodeSummary"]);
    assert_eq!(combined["episodeTitle"], primary["episodeTitle"]);
    assert!(combined.get("still").is_none());
    let mut stored = primary.clone();
    merge(
        &mut stored,
        &combined,
        &["episodeSummary".into()],
        false,
        "zh-CN",
    );
    assert_eq!(stored, primary);
    merge(&mut stored, &combined, &[], false, "zh-CN");
    assert_eq!(stored, combined);
    merge(&mut stored, &primary, &[], true, "zh-CN");
    assert_eq!(stored, combined);
    for (lang, shift) in [("ja-JP", true), ("zh-CN", false)] {
        let mut fields = primary.clone();
        combine(&mut fields, &other, "tmdb", lang, shift);
        assert_eq!(fields, primary);
    }
    other["original"] = json!("別の作品");
    let mut fields = primary.clone();
    combine(&mut fields, &other, "tmdb", "zh-CN", true);
    assert_eq!(fields, primary);
    other["episodeAirDate"] = primary["episodeAirDate"].clone();
    combine(&mut fields, &other, "tmdb", "zh-CN", false);
    assert_eq!(fields["episodeSummary"], other["episodeSummary"]);
}

#[test]
fn only_use_unambiguous_tmdb_tags_below_library_root() {
    assert_eq!(
        tmdb_hint("/tv/Show [tmdbid=93256]/Season 1/E01.mkv", "/tv"),
        Some("93256")
    );
    assert_eq!(
        tmdb_hint("/movies/[TMDBID=42]/a [tmdbid=42].mp4", "/movies"),
        Some("42")
    );
    assert_eq!(tmdb_hint("/tv/[tmdbid=1]/[tmdbid=2]", "/tv"), None);
    assert_eq!(tmdb_hint("/tv/[tmdbid=0]", "/tv"), None);
    assert_eq!(tmdb_hint("/tv/[tmdbid=1]/a", "/tv/[tmdbid=1]"), None);
    assert_eq!(tmdb_hint("/tv2/[tmdbid=1]", "/tv"), None);
}

#[test]
fn episode_links_require_unambiguous_local_keys_and_valid_dates() {
    let mut link = json!({"library_id":"anime","tmdb":10,"season":2,"episode":13,"tmdb_season":0,"tmdb_episode":1,"bangumi":55,"bangumi_episode":1234,"air":"2023-03-29"});
    let read = |rows: serde_json::Value| parse(rows.to_string().as_bytes());
    assert!(
        read(json!([link]))
            .unwrap()
            .contains_key(&("anime".into(), 10, 2, 13))
    );
    let original = link.clone();
    let mut reviewed = link.clone();
    reviewed["bangumi_air"] = json!("2023-04-25");
    assert!(read(json!([reviewed])).is_some());
    reviewed["bangumi_air"] = json!("2023-04-31");
    assert!(read(json!([reviewed])).is_none());
    link["tmdb_episode"] = json!(2);
    assert!(read(json!([original, link])).is_none());
    link["library_id"] = json!("other");
    assert_eq!(read(json!([original, link])).unwrap().len(), 2);
    link["air"] = json!("2023-02-29");
    assert!(read(json!([link])).is_none());
}

#[test]
fn remapping_respects_manual_fields_and_drops_unrelated_episode_text() {
    let mut fields =
        json!({"title":"系列","episodeTitle":"人工标题","episodeSummary":"第一季","bangumiId":"1"});
    clear_previous_episode(&mut fields, &["episodeTitle".into()]);
    assert_eq!(fields["title"], "系列");
    assert_eq!(fields["episodeTitle"], "人工标题");
    assert!(fields["episodeSummary"].is_null() && fields["bangumiId"].is_null());
}
#[test]
fn keeps_a_chinese_title_when_the_incoming_title_has_kana() {
    let mut fields = json!({"episodeTitle":"中文标题"});
    merge(
        &mut fields,
        &json!({"episodeTitle":"スタート","_zh":{"episodeTitle":true}}),
        &[],
        true,
        "zh-CN",
    );
    assert_eq!(fields["episodeTitle"], "中文标题");
}

#[test]
fn prefers_chinese_across_sources_and_preserves_original_episode_names() {
    let mut f = json!({"episodeTitle":"星の夜","episodeSummary":"夜空下的约定"});
    enrich(
        &mut f,
        &json!({"name_cn":"星夜","name":"星の夜","desc":"彼らの約束"}),
        7,
        "zh-CN",
    );
    assert_eq!(f["episodeTitle"], "星夜");
    assert_eq!(f["episodeSummary"], "夜空下的约定");
    let mut empty = json!({});
    enrich(
        &mut empty,
        &json!({"name":"第13話","desc":"空を見上げる"}),
        7,
        "zh-CN",
    );
    assert_eq!(empty["episodeTitle"], "第13話");
    assert_eq!(empty["episodeSummary"], "空を見上げる");
    merge(
        &mut empty,
        &json!({"episodeTitle":"星空","episodeSummary":"仰望天空"}),
        &[],
        false,
        "zh-CN",
    );
    assert_eq!(empty["episodeTitle"], "星空");
    assert_eq!(empty["episodeSummary"], "仰望天空");
    merge(
        &mut empty,
        &json!({"episodeTitle":"第13話","episodeSummary":"空を見上げる"}),
        &[],
        true,
        "zh-CN",
    );
    assert_eq!(empty["episodeTitle"], "星空");
    assert_eq!(empty["episodeSummary"], "仰望天空");
}

#[test]
fn translates_only_unlocked_fallback_and_prefers_later_official_text() {
    let new = json!({"title":"Film","summary":"Original", "episodeTitle":"第2集","episodeSummary":"Other"});
    let mut old = new.clone();
    old["episodeSummary"] = json!("人工修改");
    let texts = translation_inputs(&old, &new, &["title".into()], "zh-CN");
    assert_eq!(json!(texts), json!({"summary":"Original"}));
    let mut old =
        json!({"title":"译名","summary":"机翻","_machine":{"title":"译名","summary":"机翻"}});
    let source = json!({"title":"官方名","summary":"官方简介"});
    merge(&mut old, &source, &["title".into()], false, "zh-CN");
    assert_eq!(old["summary"], "官方简介");
    assert_eq!(old["title"], "译名");
    assert_eq!(old["_machine"], json!({"title":"译名"}));
    assert!(translation_inputs(&source, &source, &[], "zh-CN").is_empty());
}

#[test]
fn localizes_descriptions_and_lists_for_the_library_locale() {
    let source = json!({"title":"蓝色星球","summary":"海洋","original":"青い星","genres":"自然","actors":"张三","language":"ja","seasonTitle":"海洋篇","episodeTitle":"第2集","rating":"8","status":"已完结"});
    let texts = translation_inputs(&source, &source, &["summary".into()], "en-US");
    assert_eq!(
        json!(texts),
        json!({"title":"蓝色星球","genres":"自然","actors":"张三","seasonTitle":"海洋篇","episodeTitle":"第2集","status":"已完结"})
    );
    let mut cached = json!({"title":"Blue Planet","_machine":{"title":"Blue Planet"},"_machineSource":{"title":"蓝色星球"},"_machineTarget":{"title":"en-US"}});
    merge(&mut cached, &source, &[], false, "en-US");
    assert_eq!(cached["title"], "Blue Planet");
    assert!(!translation_inputs(&cached, &source, &[], "en-US").contains_key("title"));
    merge(
        &mut cached,
        &json!({"title":"The Blue Planet"}),
        &[],
        false,
        "en-US",
    );
    assert_eq!(cached["title"], "The Blue Planet");
}

#[test]
fn uses_an_explicit_traditional_label_but_still_translates_the_plot() {
    let mut source = json!({"title":"辛特爾","summary":"A journey.","_titleLocale":"zh-TW"});
    let inputs = translation_inputs(&source, &source, &[], "zh-TW");
    assert_eq!(json!(inputs), json!({"summary":"A journey."}));
    source["title"] = json!("Sintel");
    assert_eq!(
        translation_inputs(&source, &source, &[], "zh-TW")["title"],
        "Sintel"
    );
    source["title"] = json!("辛特尔");
    source["_titleLocale"] = json!("zh-CN");
    assert_eq!(
        translation_inputs(&source, &source, &[], "zh-TW")["title"],
        "辛特尔"
    );
}

#[test]
fn retries_untranslated_prose_instead_of_retranslating_a_previous_locale() {
    let source = json!({"title":"Sintel","summary":"New source","original":"Sintel",
        "episodeTitle":"First light","episodeSummary":"The rescue","actors":"Ada",
        "_zh":{"title":true,"summary":true}});
    let mut fields = source.clone();
    fields["title"] = json!("シンテル");
    fields["summary"] = json!("旧简介");
    fields["_machine"] = json!({"title":"シンテル","summary":"旧简介"});
    fields["_machineTarget"] = json!({"title":"ja-JP","summary":"zh-CN"});
    fields["_machineSource"] = json!({"title":"Sintel","summary":"Old source"});
    let texts = translation_inputs(&fields, &source, &[], "zh-CN");
    assert_eq!(texts["title"], "Sintel");
    assert_eq!(texts["summary"], "New source");
    assert!(!texts.contains_key("original"));
    let partial = BTreeMap::from([
        ("title".into(), "辛特尔".into()),
        ("summary".into(), "Still English".into()),
        ("episodeTitle".into(), "晨光".into()),
    ]);
    assert!(apply_translations(&mut fields, "zh-CN", &texts, &partial));
    assert_eq!(fields["title"], "辛特尔");
    assert_eq!(fields["_machineSource"]["title"], "Sintel");
    assert_eq!(fields["summary"], "旧简介");
    assert_eq!(fields["episodeSummary"], "The rescue");
    let outstanding = translation_inputs(&fields, &source, &[], "zh-CN");
    assert!(!outstanding.contains_key("title"));
    assert!(!outstanding.contains_key("episodeTitle"));
    let completed = BTreeMap::from([
        ("summary".into(), "新简介".into()),
        ("episodeSummary".into(), "营救".into()),
        ("actors".into(), "Ada".into()),
    ]);
    assert!(!apply_translations(
        &mut fields,
        "zh-CN",
        &outstanding,
        &completed
    ));
    assert_eq!(fields["_machineTarget"]["summary"], "zh-CN");
    assert_eq!(fields["episodeSummary"], "营救");
    assert_eq!(fields["actors"], "Ada");
}

#[test]
fn keeps_reviewed_english_until_an_updated_summary_is_translated() {
    let mut fields = json!({"summary":"A voyage", "_machine":{"summary":"A voyage"},
        "_machineSource":{"summary":"一次航行"}, "_machineTarget":{"summary":"en-GB"}});
    let new = json!({"summary":"一次环球航行"});
    merge(&mut fields, &new, &[], false, "en-GB");
    assert_eq!(fields["summary"], "A voyage");
    let inputs = translation_inputs(&fields, &new, &[], "en-GB");
    assert_eq!(inputs["summary"], "一次环球航行");
    assert!(apply_translations(
        &mut fields,
        "en-GB",
        &inputs,
        &BTreeMap::new()
    ));
    assert_eq!(fields["summary"], "A voyage");
    let english = BTreeMap::from([("summary".into(), "A voyage around the world".into())]);
    assert!(!apply_translations(&mut fields, "en-GB", &inputs, &english));
    assert_eq!(fields["summary"], "A voyage around the world");
    assert_eq!(fields["_machineSource"]["summary"], "一次环球航行");
    merge(
        &mut fields,
        &json!({"summary":"An official synopsis"}),
        &[],
        false,
        "en-GB",
    );
    assert_eq!(fields["summary"], "An official synopsis");
    assert!(fields["_machine"]["summary"].is_null());
}

#[test]
fn refuses_wrong_script_and_markup_in_translated_descriptions() {
    for (language, expected) in [
        ("ja-JP", "旅の物語"),
        ("ko-KR", "구조 이야기"),
        ("ru-RU", "Путешествие"),
        ("th-TH", "การเดินทาง"),
        ("hi-IN", "यात्रा की कहानी"),
        ("fr-FR", "Le voyage"),
    ] {
        let mut fields = json!({"summary":"原始简介"});
        let inputs = translation_inputs(&fields, &fields, &[], language);
        let wrong_script = if language == "ko-KR" {
            "未翻译"
        } else {
            "미번역"
        };
        for invalid in ["<b>Invalid</b>", "https://example.org/", wrong_script] {
            let wrong = BTreeMap::from([("summary".into(), invalid.into())]);
            assert!(apply_translations(&mut fields, language, &inputs, &wrong));
            assert_eq!(fields["summary"], "原始简介");
        }
        let correct = BTreeMap::from([("summary".into(), expected.into())]);
        assert!(!apply_translations(
            &mut fields,
            language,
            &inputs,
            &correct
        ));
        assert_eq!(fields["summary"], expected);
    }
}

fn series_job() -> Value {
    json!({
        "id":"item","claim":"claim","library_id":"series","queued_ms":0,"revision":1,
        "path":"/media/爱情公寓 (2009) S01E01.mkv","root":"/media","fingerprint":"test",
        "kind":"series","language":"zh-CN","series":"爱情公寓","year":"2009",
        "season":"1","episode":"1","fields":{},"locked":[],"provider":"auto",
        "public_translation":true,"automatic":true,"external_id":"","force_refresh":false,"days":0,"thumbnail":""
    })
}

#[test]
fn private_locked_or_user_supplied_episode_plots_never_trigger_a_public_lookup() {
    let base = series_job();
    let fields = json!({"_tvmazeEpisode":true, "language":"Chinese"});
    let allowed =
        |value, source: &Value| allow_episode_plot(&serde_json::from_value(value).unwrap(), source);
    assert!(allowed(base.clone(), &fields));
    for (key, value) in [
        ("kind", json!("anime")),
        ("automatic", json!(false)),
        ("public_translation", json!(false)),
        ("locked", json!(["episodeSummary"])),
        ("locked", json!(["episodeTitle"])),
        ("fields", json!({"episodeSummary":"人工简介"})),
        ("fields", json!({"groupId":"different-order"})),
    ] {
        let mut variant = base.clone();
        variant[key] = value;
        assert!(!allowed(variant, &fields), "{key}");
    }
    assert!(!allowed(base.clone(), &json!({"_tvmazeEpisode":false})));
    assert!(!allowed(
        base,
        &json!({"_tvmazeEpisode":true,"episodeSummary":"已有来源"})
    ));
}

#[test]
fn only_an_unbound_public_regular_series_can_resolve_chinese_aliases() {
    let base = series_job();
    let allowed = |value| allow_wikidata_series(&serde_json::from_value(value).unwrap());
    assert!(allowed(base.clone()));
    let mut manual = base.clone();
    manual["provider"] = json!("tvmaze");
    manual["automatic"] = json!(false);
    assert!(allowed(manual));
    for (key, value) in [
        ("kind", json!("anime")),
        ("kind", json!("movie")),
        ("public_translation", json!(false)),
        ("provider", json!("tmdb")),
        ("season", json!("0")),
        ("episode", json!("")),
        ("external_id", json!("55")),
        ("path", json!("/media/名称 [tmdbid=invalid] S01E01.mkv")),
        ("fields", json!({"mediaType":"movie"})),
        ("fields", json!({"imdb":"tt1234567"})),
        (
            "fields",
            json!({"_remember":{"provider":"tvmaze","id":"55"}}),
        ),
        ("locked", json!(["title"])),
    ] {
        let mut variant = base.clone();
        variant[key] = value;
        assert!(!allowed(variant), "{key}");
    }
}

#[test]
fn only_an_automatic_unbound_public_movie_can_use_wikidata_fallback() {
    let movie = json!({
        "id":"item","claim":"claim","library_id":"movies","queued_ms":0,"revision":1,
        "path":"/media/Sintel (2010).mkv","root":"/media","fingerprint":"test",
        "kind":"movie","language":"zh-CN","series":"Sintel","year":"2010",
        "season":"","episode":"","fields":{},"locked":[],"provider":"auto",
        "automatic":true,"external_id":"","force_refresh":false,"days":0,"thumbnail":""
    });
    assert!(allow_wikidata_movie(
        &serde_json::from_value(movie.clone()).unwrap()
    ));
    let source = json!({"wikidata":"Q925587","date":"2010-09-27","_enwiki":"Sintel","summary":"2010 short film"});
    let mut job: Job = serde_json::from_value(movie.clone()).unwrap();
    assert!(allow_movie_plot(&job, "Q925587", &source));
    assert!(!allow_movie_plot(&job, "Q2", &source));
    job.fields["summary"] = json!("Existing custom summary.");
    assert!(!allow_movie_plot(&job, "Q925587", &source));
    job.provider = "wikidata".into();
    job.external_id = "Q925587".into();
    job.fields = json!({"_automatic":true,"wikidata":"Q925587","summary":"2010 年短片",
        "_machine":{"summary":"2010 年短片"},"_machineSource":{"summary":"2010 short film"}});
    assert!(allow_movie_plot(&job, "Q925587", &source));
    job.locked.push("summary".into());
    assert!(!allow_movie_plot(&job, "Q925587", &source));
    for (key, value) in [
        ("automatic", json!(false)),
        ("provider", json!("local")),
        ("provider", json!("tmdb")),
        ("kind", json!("series")),
        ("year", json!("")),
        ("external_id", json!("Q925587")),
        ("path", json!("/media/Sintel [tmdbid=44].mkv")),
        ("path", json!("/media/[TMDBID=17]/Sintel [tmdbid=44].mkv")),
        ("fields", json!({"_remember":{"provider":"tmdb","id":"42"}})),
        ("fields", json!({"bangumiId":"123"})),
        ("fields", json!({"imdb":"tt1234567"})),
        ("fields", json!({"wikidata":"Q925587"})),
        ("locked", json!(["title"])),
        ("identification", json!({"verified":{"id":42}})),
    ] {
        let mut changed = movie.clone();
        changed[key] = value;
        let job: Job = serde_json::from_value(changed).unwrap();
        assert!(!allow_wikidata_movie(&job), "{key}");
        assert!(!allow_movie_plot(&job, "Q925587", &source), "{key}");
    }
}

#[test]
fn reviewed_episode_rejects_changed_targets_and_preserves_manual_choices() {
    let links = super::Links::default();
    let target = json!({"type":"tv","id":10,"season":0,"episode":1});
    let identity = json!({"targets":[target],"verified":target,"air":"2020-02-03",
                          "bangumi":42,"bangumi_episode":555});
    let mut job: Job = serde_json::from_value(json!({
        "id":"item","claim":"claim","library_id":"anime","queued_ms":0,"revision":1,
        "path":"/media/Show/S02E13.mp4","root":"/media","fingerprint":"test",
        "kind":"anime","language":"zh-CN","series":"Show","year":"2020",
        "season":"2","episode":"13","fields":{"_tmdbHint":"10"},"locked":[],
        "provider":"tmdb","automatic":true,"external_id":"10","force_refresh":false,
        "days":1,"thumbnail":"","identification":identity
    }))
    .unwrap();
    assert_eq!(
        lookup(&job, &|| &links).unwrap().unwrap().identity(),
        json!({"bid":555,"air":"2020-02-03","target":target})
    );
    for (field, value) in [
        ("targets", json!([])),
        ("targets", json!([target, target])),
        ("targets", json!([{"type":"movie","id":10}])),
        (
            "verified",
            json!({"type":"tv","id":10,"season":1,"episode":1}),
        ),
        ("air", json!("2020-02-31")),
        ("bangumi_episode", json!(null)),
    ] {
        let mut changed = identity.clone();
        changed[field] = value;
        job.identification = Some(changed);
        assert!(lookup(&job, &|| &links).is_err(), "{field}");
    }
    job.identification = Some(identity);
    job.fields["bangumiId"] = json!("41");
    job.provider = "bangumi".into();
    job.external_id = "41".into();
    assert!(lookup(&job, &|| &links).unwrap().is_some());
    job.locked.push("bangumiId".into());
    assert!(lookup(&job, &|| &links).unwrap().is_none());
    job.locked.clear();
    job.automatic = false;
    assert!(lookup(&job, &|| &links).unwrap().is_none());
    job.external_id = "42".into();
    job.fields["bangumiId"] = json!("42");
    assert!(lookup(&job, &|| &links).unwrap().is_some());
    job.fields["groupId"] = json!("custom");
    assert!(lookup(&job, &|| &links).unwrap().is_none());
}

#[test]
fn subscription_id_is_unambiguous_and_library_relative() {
    let libraries = [(&1, "anime", "auto"), (&2, "movie", "tmdb")];
    assert_eq!(
        super::preview::for_library("movie", "tmdb", "42", libraries.into_iter()),
        Some((&2, false))
    );
    assert!(super::preview::for_library("movie", "tmdb", "bad", libraries.into_iter()).is_none());
    assert!(super::preview::for_library("av", "av", "bad", libraries.into_iter()).is_none());
    assert!(
        super::preview::upcoming_credit("av", "AB-1", "id", &json!({"upcoming":true})).is_some()
    );
    assert!(
        super::preview::upcoming_credit("movie", "42", "id", &json!({"upcoming":true})).is_none()
    );
    assert_eq!(
        crate::mapping::Feed::Anime.schedule(true),
        ("Bangumi", true, Some(1), None)
    );
    assert_eq!(
        crate::mapping::Feed::Ratings.schedule(false),
        ("IMDb", false, None, None)
    );
    assert_eq!(
        bangumi_hint("/tv/A S01E14 [bangumiid=675448].mkv", "/tv"),
        Some("675448")
    );
    assert_eq!(bangumi_hint("/tv/[bangumiid=1]/[bangumiid=2]", "/tv"), None);
    assert_eq!(bangumi_hint("/tv/[bangumiid=0]", "/tv"), None);
    assert_eq!(
        bangumi_hint("/tv/[bangumiid=1]/A", "/tv/[bangumiid=1]"),
        None
    );
}

#[test]
fn linked_plot_replaces_only_the_original_film_label() {
    let label = json!({"title":"超辉夜姬！","original":"超かぐや姫!","date":"2026-01-22",
        "summary":"2026年日本动画电影","_brief":true,"wikidata":"Q136708889","_automatic":true});
    let tmdb = json!({"_movieId":"1575337","original":"超かぐや姫！","date":"2026-01-01",
        "summary":"少女在月光下遇见了来自另一世界的朋友。","poster":"cover","directors":"导演"});
    let mut fields = label.clone();
    assert!(missing(&fields));
    assert!(merge_link(&mut fields, &tmdb, "tmdb", "1575337", "zh-CN"));
    assert!(!missing(&fields));
    assert_eq!(fields["summary"], tmdb["summary"]);
    assert_eq!(fields["date"], label["date"]);
    assert_eq!(fields["directors"], tmdb["directors"]);
    let mut old = label.clone();
    merge(&mut old, &fields, &["summary".into()], true, "zh-CN");
    assert_eq!(old["summary"], label["summary"]);
    merge(&mut old, &fields, &[], false, "zh-CN");
    assert_eq!(old["summary"], tmdb["summary"]);
    old["summary"] = json!("用户撰写的简介");
    merge(&mut old, &fields, &[], false, "zh-CN");
    assert_eq!(old["summary"], "用户撰写的简介");
}

mod rules;
mod workflow;

#[test]
fn prior_source_requires_one_identity_and_one_season_group() {
    let mut file = json!({"title":"Show","year":"2025","season":"2","episode":"4","path":"/series/show.mkv","problem":"","source":"auto"});
    let first = json!({"series":"Show","provider":"tmdb","external_id":"44","year":"2025","season":"2","episode":"1","problem":"","meta_group_id":"uk"});
    let mut other = first.clone();
    assert_eq!(
        scan::remember(&file, std::slice::from_ref(&first))["attributes"]["_remember"]["id"],
        "44"
    );
    other["meta_group_id"] = json!("us");
    assert!(scan::remember(&file, &[first.clone(), other.clone()]).is_null());
    other["meta_group_id"] = json!("uk");
    other["external_id"] = json!("45");
    assert!(scan::remember(&file, &[first.clone(), other]).is_null());
    file["path"] = json!("/series/[TMDBid=45]/show.mkv");
    assert!(!scan::candidates(&file).0);
    assert_eq!(
        scan::source("movie", "auto", "/movie/[tmdbid=45]/ABC-123.mp4"),
        "auto"
    );
    assert_eq!(scan::source("movie", "auto", "/movie/ABC-123.mp4"), "av");
}

#[test]
fn maintenance_rejects_conflicts_and_prefers_explicit_air_date() {
    let mut v = json!({"kind":"anime","meta_automatic":true,"locks":0,"provider":"tmdb","external_id":"5",
        "target_kind":"tv","mapped":"5","air":"2025-01-01"});
    assert_eq!(
        scan::maintenance(&v, true, "").as_deref(),
        Some("2025-01-01")
    );
    assert_eq!(
        scan::maintenance(&v, true, "2025-02-01").as_deref(),
        Some("2025-02-01")
    );
    v["mapped"] = json!("7");
    assert!(scan::maintenance(&v, true, "").is_none());
    v["locks"] = json!(1);
    assert!(scan::maintenance(&v, false, "").is_none());
}

#[test]
fn publication_uses_short_retry_then_daily_backoff() {
    let short = super::workflow::schedule("失败".into(), -1, 0, 1, 90, true);
    assert_eq!(
        (short.days, short.seconds, short.failures, short.forced),
        (Some(0), 90, 1, true)
    );
    let daily = super::workflow::schedule("失败".into(), -1, 1, 1, 90, false);
    assert_eq!((daily.days, daily.seconds), (Some(1), 0));
    let disabled = super::workflow::schedule("失败".into(), -1, 1, 0, 90, false);
    assert!(disabled.days.is_none());
    let completed = super::workflow::schedule("完成".into(), 7, 1, 1, 90, true);
    assert_eq!(
        (completed.days, completed.failures, completed.forced),
        (Some(7), 0, false)
    );
}

#[test]
fn preserves_locked_names_and_distinguishes_probe_backfill_from_replacement() {
    assert_eq!(scan::library_source("movie", "", true), Ok("auto"));
    assert_eq!(scan::library_source("comic", "", true), Ok("local"));
    assert!(scan::library_source("novel", "tmdb", true).is_err());
    assert!(scan::library_source("music", "auto", false).is_err());
    assert!(scan::library_source("movie", "unknown", false).is_err());
    assert_eq!(
        scan::library_source("anime", "bangumi", false),
        Ok("bangumi")
    );
    let mut file = json!({"kind":"movie","fp":"a:0","title":"New","problem":"","year":"2025","season":"2","episode":"3"});
    let mut old = json!({"prior_id":"1","prior_fp":"a:0","prior_problem":"","active":true,"probed":false,
            "prior_locked":["series"],"prior_series":"Manual","prior_year":"2024","prior_season":"1","prior_episode":"9"});
    let previous = json!({});
    let backfill = scan::reconcile(&file, &old, &previous);
    assert!(backfill.keep_claim && backfill.preserve && backfill.refresh);
    assert_eq!(backfill.episode, "9");
    file["fp"] = json!("b:0");
    assert!(!scan::reconcile(&file, &old, &previous).preserve);
    file["upgrade_from"] = json!("a:0");
    let replacement = scan::reconcile(&file, &old, &previous);
    assert!(replacement.preserve && !replacement.keep_claim);
    old["prior_fp"] = json!("a:kind");
    let fresh = scan::reconcile(&file, &old, &previous);
    assert_eq!(fresh.series, "Manual");
    assert_eq!(fresh.season, "2");
    assert_eq!(fresh.episode, "3");
    assert_eq!(fresh.year, "2025");
    file["kind"] = json!("music");
    assert!(!scan::reconcile(&file, &json!({}), &previous).refresh);
}

#[tokio::test]
async fn standalone_refuses_invalid_or_private_source_before_network_access() {
    let client = Client::default();
    for (kind, title, lang, provider, id) in [
        ("movie", "Moon", "en", "av", ""),
        ("other", "Moon", "en", "auto", ""),
        ("movie", "", "en", "tmdb", ""),
        ("series", "Moon", " ", "auto", ""),
        ("movie", "Moon", "zh", "auto", "13"),
        ("movie", "Moon", "zh", "tmdb", "bad"),
    ] {
        let mut job = Job::new(kind, title, lang);
        job.provider = provider.into();
        job.external_id = id.into();
        assert!(client.lookup(job).await.is_err());
    }
    let mut job = Job::new("anime", "Moon", "en");
    job.fields = json!([]);
    assert!(client.lookup(job).await.is_err());
}

#[tokio::test]
async fn standalone_fixture() {
    let Ok(title) = std::env::var("MYMEDIA_LOOKUP_TEST") else {
        return;
    };
    let mut job = Job::new("movie", &title, "zh-TW");
    job.year = "2010".into();
    if title == "MissingKey" {
        assert!(
            Client::default()
                .lookup(Job::new("movie", "No year", "zh-TW"))
                .await
                .is_err()
        );
        job.series = "Moon".into();
    }
    let mut client = Client::default();
    if let Ok(retries) = std::env::var("MYMEDIA_LOOKUP_RETRIES") {
        client.retries = retries.parse().unwrap();
    }
    let answer = client.lookup(job).await;
    if title == "MissingKey" {
        assert_eq!(answer.unwrap().unwrap().1, "Q15");
    } else if title == "Moon" {
        let (_, _, fields) = answer.unwrap().unwrap();
        assert_eq!(fields["summary"], "少女踏上了穿越星空尋找月亮的旅程。");
    } else if title != "Down" {
        assert!(answer.is_err());
    }
}

#[test]
fn incomplete_credits_and_labels_stay_pending_until_every_reply_is_usable() {
    let source = json!({"title":"电影","actors":"青空みらい","actresses":"青空みらい",
        "companies":"スタジオ","directors":"未翻訳の監督","genres":"剧情、デビュー作品",
        "original":"原文の題名", "language":"ja"});
    let locks = ["directors".to_owned()];
    let mut fields = source.clone();
    let inputs = translation_inputs(&fields, &source, &locks, "zh-CN");
    assert_eq!(inputs.len(), 4);
    let partial = BTreeMap::from([
        ("actors".into(), "青空みらい".into()),
        ("companies".into(), "第一工作室".into()),
        (
            "genres".into(),
            "剧情、初次登场、青春成长、青春校园、ア".into(),
        ),
    ]);
    assert!(apply_translations(&mut fields, "zh-CN", &inputs, &partial));
    assert_eq!(fields["companies"], "第一工作室");
    assert_eq!(fields["actors"], "青空みらい");
    assert_eq!(fields["genres"], source["genres"]);
    let missing = translation_inputs(&fields, &json!({}), &locks, "zh-CN");
    assert_eq!(missing.len(), 3);
    let good = BTreeMap::from([
        ("actors".into(), "青空未来".into()),
        ("actresses".into(), "青空未来".into()),
        ("genres".into(), "剧情、出道作品".into()),
    ]);
    assert!(!apply_translations(&mut fields, "zh-CN", &missing, &good));
    assert!(translation_inputs(&fields, &source, &locks, "zh-CN").is_empty());
    assert_eq!(fields["directors"], source["directors"]);
    assert_eq!(fields["original"], source["original"]);
    assert_eq!(fields["_machineSource"]["actors"], source["actors"]);
}

#[test]
fn failed_single_field_retries_without_overwriting_a_later_edit() {
    for key in [
        "actors",
        "directors",
        "companies",
        "genres",
        "tags",
        "status",
    ] {
        let mut fields = json!({key:"みらい"});
        let inputs = translation_inputs(&fields, &fields, &[], "zh-CN");
        assert!(apply_translations(
            &mut fields,
            "zh-CN",
            &inputs,
            &BTreeMap::new()
        ));
        assert_eq!(
            translation_inputs(&fields, &json!({}), &[], "zh-CN"),
            inputs
        );
        fields[key] = json!("编辑后的值");
        assert!(translation_inputs(&fields, &json!({key:"みらい"}), &[], "zh-CN").is_empty());
    }
}

#[test]
fn canonical_brand_names_survive_the_next_refresh_but_kana_in_cached_labels_do_not() {
    let source = json!({"companies":"スタジオ", "tags":"获奖电影、ファン"});
    let mut fields = source.clone();
    let inputs = translation_inputs(&fields, &source, &[], "zh-CN");
    let reply = BTreeMap::from([
        ("companies".into(), "Studio A".into()),
        ("tags".into(), "获奖电影、影迷".into()),
    ]);
    assert!(!apply_translations(&mut fields, "zh-CN", &inputs, &reply));
    fields["tags"] = json!("获奖电影、影迷、ア");
    fields["_machine"]["tags"] = fields["tags"].clone();
    let remaining = translation_inputs(&fields, &source, &[], "zh-CN");
    assert_eq!(json!(remaining), json!({"tags":"获奖电影、ファン"}));
    assert_eq!(fields["companies"], "Studio A");
}
