use super::{combine, enrich, merge_link, missing, shifted_episode};
use serde_json::{Value, json};
use std::future::ready;

#[test]
fn combines_independent_fields_only_for_consistent_works() {
    let mut fields = json!({"title":"标题","voices":"声优","imdb":"tt1","date":"2025-03-01"});
    assert!(combine(
        &mut fields,
        &json!({"title":"其他","voices":"配音","summary":"简介"}),
        "bangumi",
        "zh-CN",
        false
    ));
    assert_eq!(fields["title"], "标题");
    assert_eq!(fields["voices"], "配音");
    assert_eq!(fields["summary"], "简介");
    assert!(!combine(
        &mut fields,
        &json!({"imdb":"tt2","poster":"错误"}),
        "tvmaze",
        "zh-CN",
        false
    ));
    assert!(!combine(
        &mut fields,
        &json!({"date":"2026-03-01","poster":"错误"}),
        "tmdb",
        "zh-CN",
        false
    ));
    assert!(fields.get("poster").is_none());
}

#[test]
fn conflicting_episode_dates_do_not_mix_synopses() {
    let mut fields = json!({"episodeAirDate":"2020-01-01"});
    assert!(combine(
        &mut fields,
        &json!({"episodeAirDate":"2021-01-01","episodeSummary":"错误","actors":"演员"}),
        "tvmaze",
        "zh-CN",
        false
    ));
    assert_eq!(fields["episodeAirDate"], "2020-01-01");
    assert!(fields.get("episodeSummary").is_none());
    assert_eq!(fields["actors"], "演员");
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
fn aligns_unpadded_episode_dates_without_accepting_invalid_dates() {
    for (a, b, matched) in [
        ("2011-1-8", "2011-01-08", true),
        ("2011-01-08", "2011-1-8", true),
        ("2011-1-8", "2011-01-09", false),
        ("2011-02-30", "2011-02-30", false),
    ] {
        let mut primary = json!({"episodeAirDate":a});
        let other = json!({"episodeAirDate":b,"episodeSummary":"分集简介"});
        combine(&mut primary, &other, "tmdb", "zh-CN", false);
        assert_eq!(primary.get("episodeSummary").is_some(), matched);
    }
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
}

#[test]
fn linked_movie_rejects_conflicts_before_merging_any_fields() {
    let base = json!({"title":"Film","date":"2026","imdb":"tt1234567","wikidata":"Q1"});
    let candidate = json!({"title":"Film","_movieId":"42","date":"2026","poster":"cover"});
    for (key, value) in [
        ("_movieId", "41"),
        ("date", "2013"),
        ("wikidata", "Q2"),
        ("imdb", "tt2222222"),
        ("title", "Another"),
    ] {
        let mut fields = base.clone();
        let mut other = candidate.clone();
        other[key] = json!(value);
        assert!(!merge_link(&mut fields, &other, "tmdb", "42", "en"));
        assert_eq!(fields, base);
    }
    let mut fields = base;
    fields["summary"] = json!("A complete synopsis.");
    assert!(merge_link(&mut fields, &candidate, "bangumi", "42", "en"));
    assert_eq!(fields["bangumiId"], "42");
    assert_eq!(fields["summary"], "A complete synopsis.");
}

async fn enrich_movie(
    provider: &str,
    id: &str,
    fields: &mut Value,
    lookup: &dyn Fn(&str, &str) -> Option<Value>,
) {
    enrich("en", provider, id, fields, |name, key| {
        ready(lookup(name, &key))
    })
    .await;
}

#[test]
fn missing_premiere_or_malformed_air_date_cannot_confirm_a_broadcast_shift() {
    let first = json!({"original":"Same","date":"2025-01-02","episodeAirDate":"2025-01-09"});
    let second = json!({"original":"Same","date":"2025-01-01","episodeAirDate":"2025-01-08"});
    assert!(shifted_episode(&first, &second));
    for key in ["date", "episodeAirDate"] {
        let mut invalid = first.clone();
        invalid[key] = json!("invalid");
        assert!(!shifted_episode(&invalid, &second));
        assert!(!shifted_episode(&second, &invalid));
    }
}

#[tokio::test]
async fn enriches_only_verified_bidirectional_movie_links() {
    let wiki = json!({"title":"Film","wikidata":"Q1","_movieLinks":{"tmdb":"4","bangumi":"8"},"summary":"Label","_brief":true});
    let tmdb = json!({"_movieId":"4","title":"Film","wikidata":"Q1","_credits":[]});
    let bgm =
        json!({"_movieId":"8","title":"Film","poster":"cover","summary":"A much longer summary"});
    let load = |provider: &str, id: &str| match (provider, id) {
        ("tmdb", "4") => Some(tmdb.clone()),
        ("wikidata", "Q1") => Some(wiki.clone()),
        ("bangumi", "8") => Some(bgm.clone()),
        _ => None,
    };
    for (name, id, mut fields) in [
        ("tmdb", "4", tmdb.clone()),
        ("wikidata", "Q1", wiki.clone()),
    ] {
        enrich_movie(name, id, &mut fields, &load).await;
        assert_eq!(fields["bangumiId"], "8");
        assert_eq!(fields["summary"], bgm["summary"]);
        assert_eq!(fields["_movieResolved"], true);
        if name == "wikidata" {
            assert!(fields["_credits"].is_array());
        }
        let previous = fields.clone();
        enrich_movie(name, id, &mut fields, &|_, _| {
            panic!("completed work queried again")
        })
        .await;
        assert_eq!(fields, previous);
    }
    for (provider, id) in [("tmdb", "5"), ("wikidata", "Q2"), ("other", "4")] {
        let mut fields = tmdb.clone();
        enrich_movie(provider, id, &mut fields, &load).await;
        assert_eq!(fields, tmdb);
    }
    for value in [
        None,
        Some(json!({})),
        Some(json!({"_movieLinks":{"tmdb":"4"},"date":"2022"})),
    ] {
        let mut fields = tmdb.clone();
        fields["date"] = json!("2021");
        let before = fields.clone();
        enrich_movie("tmdb", "4", &mut fields, &|_, _| value.clone()).await;
        assert_eq!(fields, before);
    }
}

#[test]
fn links_require_an_identity_and_prioritize_verified_chinese_fields() {
    let mut fields = json!({"episodeTitle":"Part","episodeAirDate":"2025-03-12"});
    assert!(combine(
        &mut fields,
        &json!({"episodeTitle":"Part","episodeSummary":"剧情","_zh":{"episodeSummary":true}}),
        "tvmaze",
        "zh",
        false
    ));
    assert_eq!(fields["_zh"]["episodeSummary"], true);
    let mut target = json!({"title":"Film"});
    let mut other = json!({"_movieId":"1","title":"Other","summary":"A short description."});
    assert!(!merge_link(&mut target, &other, "tmdb", "1", "en"));
    target["wikidata"] = json!("Q2");
    assert!(!merge_link(&mut target, &other, "tmdb", "1", "en"));
    target["imdb"] = json!("tt1234567");
    other["imdb"] = target["imdb"].clone();
    assert!(merge_link(&mut target, &other, "tmdb", "1", "en"));
    assert_eq!(target["_linkedPlot"], true);
    other["wikidata"] = json!("Q2");
    for (summary, expected) in [("电影", "电影"), ("Film", "A short description.")] {
        target["summary"] = json!(summary);
        target["_brief"] = json!(true);
        assert!(merge_link(&mut target, &other, "tmdb", "1", "zh-CN"));
        assert_eq!(target["summary"], expected);
    }
}

#[tokio::test]
async fn movie_enrichment_stops_after_adequate_data_and_tolerates_missing_links() {
    let lookup = |_: &str, _: &str| None;
    let mut complete = json!({"_movieId":"4","summary":"existing","poster":"url"});
    enrich_movie("tmdb", "4", &mut complete, &lookup).await;
    assert!(complete["_movieResolved"].is_null());
    let mut empty = json!({"wikidata":"Q1"});
    enrich_movie("wikidata", "Q1", &mut empty, &lookup).await;
    assert!(empty["_movieResolved"].is_null());
    let mut primary = json!({"_movieId":"4","wikidata":"Q1","summary":"existing"});
    enrich_movie("tmdb", "4", &mut primary, &|_, _| {
        Some(json!({"_movieLinks":{"tmdb":"4"},"poster":"url","summary":"different"}))
    })
    .await;
    assert_eq!(primary["_movieResolved"], true);
    assert_eq!(primary["summary"], "existing");
}

#[test]
fn validates_catalog_patches_at_provider_boundaries() {
    for (key, value) in [
        ("tmdbScore", "-0.1"),
        ("imdbScore", "10.1"),
        ("bangumiScore", "NaN"),
        ("tmdbScore", "x"),
        ("tmdbVotes", "-1"),
        ("imdbVotes", "1.2"),
        ("bangumiVotes", "x"),
        ("bangumiId", "0"),
        ("bangumiId", "x"),
        ("season", "65536"),
        ("episode", "-1"),
        ("series", ""),
        ("title", ""),
        ("mediaType", "series"),
        ("groupId", "../name"),
    ] {
        assert!(super::validate_edit(key, value).is_err(), "{key}: {value}");
    }
    for (key, value) in [
        ("tmdbScore", "0"),
        ("imdbScore", "10"),
        ("bangumiScore", ""),
        ("tmdbVotes", "0"),
        ("imdbVotes", ""),
        ("bangumiVotes", "1"),
        ("bangumiId", ""),
        ("bangumiId", "1"),
        ("season", ""),
        ("episode", "65535"),
        ("title", "a"),
        ("series", "b"),
        ("mediaType", "tv"),
        ("mediaType", "movie"),
        ("groupId", "id-3"),
        ("extra", "x"),
    ] {
        assert!(super::validate_edit(key, value).is_ok(), "{key}: {value}");
    }
}

#[test]
fn editing_clears_only_stale_evidence_and_preserves_manual_values_on_rematch() {
    let row = json!({"id":"id","provider":"tmdb","external_id":"1","locked":["title","original"],
        "fields":{"title":"Manual","original":"Initial","_verifiedTitle":true,"_verifiedOriginal":true,
          "summary":"old","_summarySource":"tmdb","_episodeSummarySource":"other",
          "_machine":{"summary":"old","episodeSummary":"other"},"_machineSource":{"summary":"old"}}});
    let (locks, fields) = super::edit_row(
        &row,
        "edit",
        "",
        "",
        &["title".into()],
        &json!({"summary":"new","original":"Initial"}),
    );
    assert_eq!(locks, json!(["id", ["original", "summary"]]));
    assert!(fields.get("_verifiedTitle").is_none());
    assert_eq!(fields["_verifiedOriginal"], true);
    assert!(fields.get("_summarySource").is_none() && fields.get("_machineSource").is_none());
    assert_eq!(fields["_machine"], json!({"episodeSummary":"other"}));
    for (provider, id) in [("tmdb", "2"), ("bangumi", "1")] {
        let (_, fields) = super::edit_row(&row, "match", provider, id, &[], &json!({}));
        assert_eq!(fields, json!({"title":"Manual","original":"Initial"}));
    }
    let (_, unchanged) = super::edit_row(&row, "match", "tmdb", "1", &[], &json!({}));
    assert_eq!(unchanged, row["fields"]);
}

#[test]
fn numeric_edits_and_untouched_title_locks_preserve_evidence() {
    for key in [
        "tmdbScore",
        "imdbScore",
        "bangumiScore",
        "tmdbVotes",
        "imdbVotes",
        "bangumiVotes",
        "season",
        "episode",
    ] {
        for value in ["", "0", "10"] {
            assert!(super::validate_edit(key, value).is_ok(), "{key}: {value}");
        }
    }
    let row = json!({"fields":{"title":"A","_verifiedTitle":true},"locked":["title"]});
    let (_, fields) = super::edit_row(&row, "edit", "", "", &[], &json!({}));
    assert_eq!(fields["_verifiedTitle"], true);
}
