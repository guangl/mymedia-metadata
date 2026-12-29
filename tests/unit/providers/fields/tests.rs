use super::{
    anibt_series, chinese_field, complete_subject, listed_episode, normalized_title, number,
    tmdb_episode, tmdb_work, usable, valid_artwork as valid, valid_id, valid_person, verified,
};
use serde_json::json;

#[test]
fn uses_regional_text_per_field_and_skips_numbered_titles() {
    let mut ep = json!({"name":"Episode 7","translations":{"translations":[
        {"iso_639_1":"zh","iso_3166_1":"TW","data":{"name":"重逢","overview":"其他"}},
        {"iso_639_1":"zh","iso_3166_1":"CN","data":{"name":"第 ７ 話","overview":"简介"}},
        {"iso_639_1":"ja","data":{"name":"再会"}},
        {"iso_639_1":"en","data":{"name":"Reunion"}}
    ]}});
    let mut fields = json!({"language":"ja"});
    tmdb_episode(&ep, &mut fields, "zh-CN");
    assert_eq!(fields["episodeTitle"], "重逢");
    assert_eq!(fields["episodeSummary"], "简介");
    ep["translations"]["translations"][0]["data"]["name"] = json!("第7集");
    tmdb_episode(&ep, &mut fields, "zh-CN");
    assert_eq!(fields["episodeTitle"], "再会");
    tmdb_episode(&ep, &mut fields, "en-US");
    assert_eq!(fields["episodeTitle"], "Reunion");
    tmdb_episode(&json!({"name":"Episode 7"}), &mut fields, "zh-CN");
    assert_eq!(fields["episodeTitle"], "");
}

#[test]
fn preserves_numeric_movie_titles_and_deduplicates_aliases() {
    let mut fields = json!({"original":"Original"});
    tmdb_work(
        &json!({"title":"1917","alternative_titles":{"titles":[
            {"title":"1917"},{"title":"Original"},{"title":"别名"},{"title":" 别名 "}
        ]}}),
        &mut fields,
        "zh-CN",
        true,
    );
    assert_eq!(fields["title"], "1917");
    assert_eq!(fields["aliases"], "别名");
}

#[test]
fn a_chinese_locale_does_not_make_english_work_text_a_translation() {
    let mut fields = json!({});
    tmdb_work(
        &json!({"translations":{"translations":[
            {"iso_639_1":"zh","iso_3166_1":"CN","data":{"title":"Pioneer One","overview":"An unexpected arrival."}}
        ]}}),
        &mut fields,
        "zh-CN",
        true,
    );
    assert_eq!(fields["title"], "Pioneer One");
    assert!(!chinese_field(&fields, "title"));
    assert!(!chinese_field(&fields, "summary"));
}

#[test]
fn separates_specials_and_fractional_episodes_from_season_numbers() {
    let ep = json!({"ep":3.0,"sort":15});
    assert_eq!(number(&ep, false), Some(3));
    assert_eq!(number(&ep, true), Some(15));
    assert_eq!(number(&json!({"ep":0,"sort":9}), false), Some(9));
    assert_eq!(number(&json!({"ep":3.5,"sort":3}), false), None);
}

#[test]
fn conflicting_dates_veto_even_equal_titles_and_later_seasons_require_dates() {
    let mut fields = json!({"episodeTitle":"重逢"});
    let ep = json!({"name_cn":"重逢","airdate":"2026-03-01"});
    assert!(verified(&fields, &ep, 1));
    assert!(!verified(&fields, &ep, 2));
    fields["episodeAirDate"] = json!("2026-03-02");
    assert!(!verified(&fields, &ep, 1));
    fields["episodeAirDate"] = json!("2026-03-01");
    assert!(verified(&fields, &ep, 2));
    assert!(!verified(
        &json!({"episodeTitle":"第3集"}),
        &json!({"name":"第3集"}),
        1
    ));
}

#[test]
fn trusts_tagged_chinese_with_a_katakana_name_but_not_japanese_fallbacks() {
    let mut fields = json!({"language":"ja"});
    let ep = json!({"translations":{"translations":[
        {"iso_639_1":"zh","iso_3166_1":"CN","data":{"overview":"主角遇到了ポウ。"}},
        {"iso_639_1":"ja","data":{"name":"夏の海"}}
    ]}});
    tmdb_episode(&ep, &mut fields, "zh-CN");
    assert!(chinese_field(&fields, "episodeSummary"));
    assert!(!chinese_field(&fields, "episodeTitle"));
}

#[test]
fn requires_unique_localized_season_entries_before_skipping_episode_requests() {
    let row = json!({"show_id":10,"season_number":2,"episode_number":4,"air_date":"2020-02-03",
        "name":"重逢","overview":"久别重逢","still_path":"/frame.jpg"});
    let season = |r: &serde_json::Value| json!({"season_number":2,"episodes":[r]});
    assert_eq!(
        listed_episode(&season(&row), true, "10", 2, 4),
        Some(row.clone())
    );
    for (key, value) in [
        ("name", json!("第4集")),
        ("overview", json!("見つけた")),
        ("overview", json!("")),
        ("season_number", json!(1)),
        ("episode_number", json!(5)),
        ("show_id", json!(11)),
        ("still_path", json!(null)),
        ("air_date", json!("2020-02-31")),
    ] {
        let mut bad = row.clone();
        bad[key] = value;
        assert_eq!(listed_episode(&season(&bad), true, "10", 2, 4), None);
    }
    let maze = json!({"season":2,"number":4,"name":"One","airdate":"2020-02-03"});
    assert_eq!(
        listed_episode(&json!([maze]), false, "5", 2, 4),
        Some(maze.clone())
    );
    assert_eq!(listed_episode(&json!([maze, maze]), false, "5", 2, 4), None);
}

#[test]
fn japanese_precedes_english_only_after_chinese_episode_fields_are_exhausted() {
    let episode = json!({"name":"Night","overview":"Night sky","translations":{"translations":[
    {"iso_639_1":"zh","iso_3166_1":"CN","data":{"name":"星夜","overview":"夜の空"}},
    {"iso_639_1":"ja","data":{"name":"星の夜","overview":"夜の空"}}
    ]}});
    let mut fields = json!({"language":"ja"});
    tmdb_episode(&episode, &mut fields, "zh-CN");
    assert_eq!(fields["episodeTitle"], "星夜");
    assert_eq!(fields["episodeSummary"], "夜の空");
    let mut chinese = episode;
    chinese["overview"] = json!("他去了白帆之都（ホワイトセイルズ）。");
    tmdb_episode(&chinese, &mut fields, "zh-CN");
    assert_eq!(fields["episodeSummary"], chinese["overview"]);
}

#[test]
fn latin_episode_text_under_chinese_locale_still_needs_localization() {
    let ep = json!({"translations":{"translations":[
        {"iso_639_1":"zh","iso_3166_1":"CN","data":{"name":"Open Your Heart","overview":"AI 的故事"}}
    ]}});
    let mut fields = json!({"language":"ja"});
    tmdb_episode(&ep, &mut fields, "zh-CN");
    assert_eq!(fields["episodeTitle"], "Open Your Heart");
    assert!(!chinese_field(&fields, "episodeTitle"));
    assert!(chinese_field(&fields, "episodeSummary"));
}

#[test]
fn anibt_requires_unique_tv_subject_and_trusted_cover() {
    let row = json!({"bgmId":42,"kind":"TV","title":{"chinese":"作品","japanese":"原名"},"cover":"https://example.org/poster.jpg"});
    let mut data = json!({"ok":true,"data":{"byWeekday":[{"animes":[row]}]}});
    let fields = anibt_series(&data, "42").unwrap();
    assert_eq!(fields["original"], "原名");
    assert_eq!(fields["poster"], "");
    assert!(anibt_series(&data, "43").is_none());
    data["data"]["byWeekday"][0]["animes"] = json!([row, row]);
    assert!(anibt_series(&data, "42").is_none());
}

#[test]
fn fallback_rejects_partial_or_ambiguous_episode_lists() {
    let mut data = json!({"id":42,"type":2,"eps_count":2,"eps":[{"id":10,"sort":1,"type":0},{"id":11,"sort":2,"type":0}]});
    assert_eq!(complete_subject(&data, "42").unwrap().len(), 2);
    assert!(complete_subject(&data, "43").is_none());
    data["eps_count"] = json!(3);
    assert!(complete_subject(&data, "42").is_none());
    data["eps_count"] = json!(2);
    data["eps"][1]["sort"] = json!(1);
    assert!(complete_subject(&data, "42").is_none());
    data["eps"][1] = json!({"id":10,"sort":2,"type":0});
    assert!(complete_subject(&data, "42").is_none());
    data["eps"][1] = json!({"id":11,"sort":2,"type":0,"subject_id":43});
    assert!(complete_subject(&data, "42").is_none());
}

#[test]
fn external_ids_require_positive_numbers_and_provider_specific_prefixes() {
    for id in ["", "0", "-1", "+1", " 1", "18446744073709551616"] {
        assert!(!valid_id("tmdb", id));
    }
    assert!(valid_id("tvmaze", "42"));
    assert!(!valid_id("bangumi", "Q42"));
    assert!(valid_id("wikidata", "Q42"));
    assert!(!valid_id("wikidata", "42"));
    assert!(!valid_id("wikidata", "Q0"));
}

#[test]
fn restricts_provider_paths_to_known_sizes_and_images() {
    assert!(valid("w1280", "Ab-1_2.jpg"));
    assert!(!valid("..", "a.jpg"));
    for path in [
        "../a.jpg",
        "demo.jpg?token=1",
        "a.svg",
        "a/b.jpg",
        "a%2fb.png",
    ] {
        assert!(!valid("w500", path));
    }
}

#[test]
fn normalizes_titles_without_merging_sequels_or_accepting_ordinals() {
    assert_eq!(
        normalized_title("　ＦＩＬＭ   ２:\tThe End　"),
        "film 2: the end"
    );
    assert_ne!(normalized_title("Film II"), normalized_title("Film"));
    for title in [
        "",
        "  ",
        "第 十 二 集",
        "第三百話",
        "EP 1",
        "Episode 13",
        "３２",
    ] {
        assert!(!usable(title), "{title}");
    }
    assert!(usable("第一次见面"));
    assert!(usable("第十集之后"));
    let evidence = json!({"episodeAirDate":"2024-06-01","episodeTitle":"Return"});
    assert!(verified(&evidence, &json!({"name":"Return"}), 1));
    assert!(!verified(&evidence, &json!({"name":"Other"}), 1));
}

#[test]
fn tmdb_series_marks_translations_and_limits_distinct_aliases() {
    let mut aliases = vec![json!({"title":""}), json!({"title":"x".repeat(257)})];
    aliases.extend((0..18).map(|i| json!({"title":format!("Alias {i}")})));
    let data = json!({
        "translations":{"translations":[
            {"iso_639_1":"zh","iso_3166_1":"CN","data":{"name":"剧名"}},
            {"iso_639_1":"en","data":{"overview":"Fallback"}}
        ]},
        "alternative_titles":{"results":aliases}
    });
    let mut fields = json!({});
    tmdb_work(&data, &mut fields, "zh-CN", false);
    assert_eq!(fields["title"], "剧名");
    assert_eq!(fields["_zh"]["title"], true);
    assert_eq!(fields["summary"], "Fallback");
    let aliases = fields["aliases"]
        .as_str()
        .unwrap()
        .split('、')
        .collect::<Vec<_>>();
    assert_eq!(aliases.len(), 16);
    assert_eq!((aliases[0], aliases[15]), ("Alias 0", "Alias 15"));
    fields["title"] = json!("Untranslated");
    assert!(!chinese_field(&fields, "title"));
}

#[test]
fn tmdb_rejects_wrong_seasons_missing_names_and_invalid_stills() {
    let row = json!({"show_id":100,"season_number":2,"episode_number":4,"air_date":"2024-02-29","name":"归来","overview":"再度重逢","still_path":"/still.jpg"});
    assert!(
        listed_episode(
            &json!({"season_number":3,"episodes":[row]}),
            true,
            "100",
            2,
            4
        )
        .is_none()
    );
    for (key, value) in [
        ("name", json!("  ")),
        ("name", json!("Return")),
        ("name", json!(42)),
        ("still_path", json!("relative.jpg")),
        ("overview", json!(null)),
        ("air_date", json!(null)),
    ] {
        let mut bad = row.clone();
        bad[key] = value;
        let season = json!({"season_number":2,"episodes":[bad]});
        assert!(
            listed_episode(&season, true, "100", 2, 4).is_none(),
            "{key}"
        );
    }
    assert!(listed_episode(&json!({}), false, "100", 2, 4).is_none());
}

#[test]
fn rejects_invalid_people_artwork_and_incomplete_subjects() {
    assert!(valid_person("42"));
    for id in ["0", "01", "Q42", ""] {
        assert!(!valid_person(id));
    }
    assert!(!valid("w500", ".jpg"));
    assert!(!valid("w500", &format!("{}.jpg", "x".repeat(125))));
    for subject in [
        json!({}),
        json!({"id":42,"type":1,"eps_count":1}),
        json!({"id":42,"type":2,"eps_count":0}),
        json!({"id":42,"type":2,"eps_count":1}),
        json!({"id":42,"type":2,"eps_count":1,"eps":[{"id":0,"sort":1,"type":0}]}),
        json!({"id":42,"type":2,"eps_count":1,"eps":[{"id":1,"type":0}]}),
    ] {
        assert!(complete_subject(&subject, "42").is_none(), "{subject}");
    }
}

#[test]
fn anibt_needs_a_title_and_uses_a_trusted_cover_only_for_tv() {
    assert!(anibt_series(&json!({"ok":false}), "42").is_none());
    assert!(anibt_series(&json!({"ok":true}), "42").is_none());
    let mut data = json!({"ok":true,"data":{"byWeekday":[{"animes":[
        {"bgmId":"42","kind":"Movie","title":{"primary":"Movie"}},
        {"bgmId":"42","kind":"TV","title":{},"cover":"https://r2.anibt.net/anime_covers/42.jpg"}
    ]}]}});
    assert!(anibt_series(&data, "42").is_none());
    data["data"]["byWeekday"][0]["animes"][1]["title"]["primary"] = json!("Series");
    let result = anibt_series(&data, "42").unwrap();
    assert_eq!(result["title"], "Series");
    assert_eq!(result["poster"], "https://r2.anibt.net/anime_covers/42.jpg");
}

#[test]
fn chooses_a_playable_credit_in_the_correct_namespace() {
    let mut works = [
        json!({"kind":"movie","id":"1"}),
        json!({"kind":"tv","id":"1"}),
        json!({"kind":"tv","id":"2"}),
    ];
    let row = |kind: &str, id: &str, busy: bool| super::OwnedCredit {
        media_type: None,
        kind: kind.into(),
        external_id: "1".into(),
        id: id.into(),
        season: String::new(),
        episode: String::new(),
        unavailable: busy,
        favorite: busy,
    };
    super::link_credits(
        &mut works,
        &[
            row("movie", "offline", true),
            row("documentary", "film", false),
            super::OwnedCredit {
                media_type: Some("tv".into()),
                ..row("movie", "episode", false)
            },
        ],
    );
    assert_eq!(works[0]["itemId"], "film");
    assert_eq!(works[0]["favorite"], true);
    assert_eq!(works[1]["itemId"], "episode");
    assert_eq!(works[1]["favorite"], false);
    assert!(works[2].get("itemId").is_none());
}
#[test]
fn public_readiness_prioritizes_holds_failures_and_untranslated_fields() {
    assert!(super::series_search("series", "auto"));
    assert!(!super::series_search("series", "av"));
    assert!(!super::series_search("movie", "auto"));
    let base = json!({"external_id":"2","provider":"tmdb","fresh":true,"note":"已采集","kind":"series","meta_title":"  Title  ","meta_summary":"Summary","meta_episode_title":"Chapter","meta_episode_summary":"Plot"});
    for (patch, stage) in [
        (json!({"refresh_hold":"paused","claimed":true}), "paused"),
        (json!({"refresh_failures":1}), "failed"),
        (json!({"claimed":true}), "running"),
        (json!({"note":"已采集，部分资料待翻译"}), "translation"),
        (json!({"note":"已采集，分集资料待补全"}), "episode"),
        (json!({"force_refresh":true}), "queued"),
        (json!({"due":true}), "queued"),
        (json!({"fresh":false}), "queued"),
        (json!({"note":"pending"}), "unconfirmed"),
        (json!({"provider":"local"}), "unconfirmed"),
        (json!({"external_id":""}), "unconfirmed"),
        (json!({"meta_title":"  "}), "missing"),
        (json!({"meta_summary":null}), "missing"),
        (json!({"meta_episode_title":""}), "episode"),
        (json!({"meta_episode_summary":""}), "episode"),
        (
            json!({"other_fields":["genres","summary"],"other_texts":["","Summary"]}),
            "translation",
        ),
        (
            json!({"other_fields":["summary"],"other_texts":["stale"]}),
            "done",
        ),
        (json!({"kind":"movie"}), "done"),
    ] {
        let mut row = base.clone();
        row.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        super::readiness(&mut row);
        assert_eq!(row["scrape"], stage, "{row}");
        if row["kind"] == "movie" {
            assert!(row["labels"]["episodeTitle"].is_null());
            assert_eq!(row["labels"]["title"], "Title");
        }
    }
    for (kind, season, want) in [
        ("documentary", "", "movie"),
        ("documentary", "1", "tv"),
        ("series", "", "tv"),
    ] {
        let credit:super::OwnedCredit=serde_json::from_value(json!({"kind":kind,"external_id":"42","id":"file","season":season,"episode":"","unavailable":false,"favorite":false})).unwrap();
        assert_eq!(credit.identity(), (want, "42"));
    }
}

#[test]
fn person_and_character_requests_use_distinct_sources() {
    assert_eq!(super::Profile::Person.source(), ("tmdb", "zh-CN", "person"));
    assert_eq!(
        super::Profile::Character.source(),
        ("bangumi", "zh-CN", "character")
    );
}
