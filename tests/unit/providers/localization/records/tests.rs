use super::Localization;
use crate::{collect::LookupResponse, localization::Translations};
use serde_json::json;

#[test]
fn skips_empty_records_and_uses_the_first_nonempty_original_title() {
    let mut response = LookupResponse {
        record: json!({"fields":{}}),
    };
    let targets = ["zh-CN".to_owned()];
    assert!(Localization::prepare(&mut response, &targets).is_none());
    response.record = json!({
        "fields":{"title_ja":"  ","title_original":" Original ","title_en":"English"},
        "sources":[{"provider":"TMDB","data":{}}]
    });
    let original = response.record.clone();
    assert!(Localization::prepare(&mut response, &[]).is_none());
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.texts["title"], "Original");
    job.apply(&mut response, &[], Translations::new());
    assert_eq!(response.record, original);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    job.apply(&mut response, &targets, Translations::new());
    assert_eq!(response.record["fields"], original["fields"]);
    assert_eq!(response.record["localized_metadata"], json!({}));
}

#[test]
fn tmdb_fills_source_text_per_field_and_ranks_exact_regional_editions() {
    let mut response = LookupResponse {
        record: json!({
            "media_type":"movie","fields":{"year":2020},
            "sources":[{"provider":"TMDB","data":{
                "original_language":"ja","translations":{"translations":[
                    {"iso_639_1":"es","data":{"title":"Película","overview":"Sinopsis","tagline":"Lema"}},
                    {"iso_639_1":"en","iso_3166_1":"GB","data":{"title":"Film","overview":"UK plot"}},
                    {"iso_639_1":"en","iso_3166_1":"US","data":{"title":"Movie","overview":"  "}},
                    {"iso_639_1":"ja","data":{"title":"映画"}},
                    {"iso_639_1":"zh","iso_3166_1":"TW","data":{"title":"臺灣版"}},
                    {"iso_639_1":"und","data":{"title":"Unknown"}},
                    {"data":{"title":"Missing language"}}
                ]}
            }}]
        }),
    };
    let targets = ["en-US", "zh-CN", "zh-TW"].map(String::from);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.texts["title"], "映画");
    assert_eq!(job.texts["description"], "UK plot");
    assert_eq!(job.texts["tagline"], "Lema");
    assert_eq!(
        response.record["field_sources"],
        json!({"title":"TMDB","description":"TMDB","tagline":"TMDB"})
    );
    assert_eq!(job.official["en-US"]["title"], "Movie");
    assert_eq!(job.official["en-US"]["description"], "UK plot");
    assert_eq!(job.official["zh-TW"]["title"], "臺灣版");
    assert!(!job.official.contains_key("zh-CN"));
}

#[test]
fn series_prefers_tmdb_then_bangumi_and_keeps_episode_titles_with_their_source() {
    let mut response = LookupResponse {
        record: json!({
            "media_type":"series",
            "fields":{"title":"Existing","original_languages":["ja","zh"],"episodes":[
                {"title":"One","description":"Summary","title_cn":"第一集","title_original":"第1話"},
                {"title":"Two"}
            ]},
            "field_sources":{"episodes":"Bangumi"},
            "sources":[
                {"provider":"Bangumi","data":{"subject":{"name_cn":"番剧","name":"番組"}}},
                {"provider":"TMDB","data":{"translations":{"translations":[
                    {"iso_639_1":"zh","iso_3166_1":"CN","data":{"name":"官方剧名","title":"Wrong field"}}
                ]}}}
            ]
        }),
    };
    let targets = ["zh-CN", "ja", "en", "zh-HK"].map(String::from);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.texts["title"], "Existing");
    assert_eq!(job.texts["episodes/0/description"], "Summary");
    assert_eq!(job.official["zh-CN"]["title"], "官方剧名");
    assert_eq!(job.official["zh-CN"]["episodes/0/title"], "第一集");
    assert_eq!(job.official["ja"]["title"], "番組");
    assert_eq!(job.official["ja"]["episodes/0/title"], "第1話");
    assert!(!job.official.contains_key("zh-HK"));
    assert!(!job.official.contains_key("en"));
    let variants = job.official.clone();
    job.apply(&mut response, &targets, variants);
    assert_eq!(response.record["fields"]["episodes"][0]["title"], "第一集");
    assert_eq!(response.record["fields"]["episodes"][1]["title"], "Two");
    assert_eq!(
        response.record["localized_sources"]["zh-CN"]["episodes/0/title"],
        "Bangumi"
    );
    assert_eq!(response.record["field_sources"]["title"], "TMDB");

    response.record["field_sources"]["episodes"] = json!("TMDB");
    response.record["fields"]["title"] = json!(null);
    response.record["sources"][0]["data"]["subject"]["name_cn"] = json!(" ");
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.texts["title"], "官方剧名");
    assert!(!job.official["ja"].contains_key("episodes/0/title"));
}

#[test]
fn episodes_use_only_the_matching_overview_and_ignore_whole_series_titles() {
    let mut response = LookupResponse {
        record: json!({
            "scope":"episode","media_type":"series","fields":{"title":"Episode"},
            "sources":[
                {"provider":"TMDB","data":{"episode":{"translations":{"translations":[
                    {"iso_639_1":"en","data":{"overview":"Episode plot","name":"Wrong name","tagline":"Wrong tagline"}}
                ]}}}},
                {"provider":"Bangumi","data":{"overview_language":"zh"},"fields":{"description":"分集简介"}}
            ]
        }),
    };
    let targets = ["zh-CN", "en"].map(String::from);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(
        json!(job.official),
        json!({"en":{"description":"Episode plot"},"zh-CN":{"description":"分集简介"}})
    );
    response.record["sources"][1]["data"]["overview_language"] = json!("ja");
    assert!(
        !Localization::prepare(&mut response, &targets)
            .unwrap()
            .official
            .contains_key("zh-CN")
    );
    response.record["sources"][1]["data"]["overview_language"] = json!("zh");
    response.record["sources"][1]["fields"]["description"] = json!("  ");
    assert!(
        !Localization::prepare(&mut response, &targets)
            .unwrap()
            .official
            .contains_key("zh-CN")
    );
}

#[test]
fn wikidata_uses_the_matching_chinese_script_and_respects_catalogue_priority() {
    let mut response = LookupResponse {
        record: json!({
            "fields":{"title":"Source"},
            "sources":[
                {"provider":"Wikidata","data":{"entity":{
                    "labels":{"zh-hans":{"value":"简体"},"zh-hant":{"value":"繁體"},"zh-hk":{"value":"港版"},"en":{"value":"English"}},
                    "descriptions":{"zh-hans":{"value":"资料"},"en-us":{"value":"US edition"}}
                }}},
                {"provider":"Bangumi","data":{"subject":{"name_cn":"官方名"}}}
            ]
        }),
    };
    let targets = ["zh-CN", "zh-TW", "zh-HK", "en-US"].map(String::from);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.official["zh-CN"]["title"], "官方名");
    assert_eq!(job.official["zh-CN"]["description"], "资料");
    assert_eq!(job.official["zh-TW"]["title"], "繁體");
    assert_eq!(job.official["zh-HK"]["title"], "港版");
    assert_eq!(job.official["en-US"]["title"], "English");
    assert_eq!(job.official["en-US"]["description"], "US edition");
    assert_eq!(job.origins["zh-CN"]["description"], "Wikidata");
}

#[test]
fn javdb_editions_fill_missing_chinese_fields_without_replacing_primary_values() {
    let mut response = LookupResponse {
        record: json!({
            "media_type":"av","fields":{"title_ja":"原題","title_en":"Title"},"field_sources":{"title_ja":"DMM"},
            "sources":[{"provider":"JavDB","data":{
                "chinese_metadata":{"title":"主标题"},
                "alternate_editions":[{"data":{"chinese_metadata":{"title":"备选标题","description":"说明"}}}]
            }}]
        }),
    };
    let targets = ["zh-CN", "ja", "en", "fr"].map(String::from);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.texts["title"], "原題");
    assert_eq!(job.official["zh-CN"]["title"], "主标题");
    assert_eq!(job.official["zh-CN"]["description"], "说明");
    assert_eq!(job.origins["ja"]["title"], "DMM");
    assert_eq!(job.origins["en"]["title"], "原始资料");
    assert!(!job.official.contains_key("fr"));
    response.record["sources"][0]["data"]["alternate_editions"] = json!([]);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert_eq!(job.official["zh-CN"]["title"], "主标题");
    assert!(!job.official["zh-CN"].contains_key("description"));
    response.record["sources"] = json!([]);
    response.record["fields"]["title_en"] = json!(null);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    assert!(!job.official.contains_key("zh-CN"));
    assert!(!job.official.contains_key("en"));
}

#[test]
fn applies_only_primary_fields_and_records_provenance_for_every_locale() {
    let mut response = LookupResponse {
        record: json!({
            "fields":{"title":"Film","description":"Plot","tagline":"Motto","episodes":[{"title":"Episode"}]},
            "field_sources":{"title":"Source"}
        }),
    };
    let targets = ["zh-CN", "ja"].map(String::from);
    let job = Localization::prepare(&mut response, &targets).unwrap();
    let variants=serde_json::from_value(json!({
        "zh-CN":{"title":"Film","description":"简介","tagline":"Motto","episodes/0/title":"标题","episodes/1/title":"Unmatched"},
        "ja":{"title":"映画"}
    })).unwrap();
    job.apply(&mut response, &targets, variants);
    let record = &response.record;
    assert_eq!(record["metadata_languages"], json!(targets));
    assert_eq!(record["fields"]["title"], "Film");
    assert_eq!(record["fields"]["description"], "简介");
    assert_eq!(record["fields"]["episodes"], json!([{"title":"标题"}]));
    assert_eq!(record["field_sources"]["title"], "Source");
    assert_eq!(record["field_sources"]["description"], "元数据翻译");
    assert_eq!(record["localized_sources"]["zh-CN"]["tagline"], "原始资料");
    assert_eq!(record["localized_sources"]["zh-CN"]["title"], "Source");
    assert_eq!(record["localized_metadata"]["ja"]["title"], "映画");
    assert_eq!(record["localized_sources"]["ja"]["title"], "元数据翻译");
}
