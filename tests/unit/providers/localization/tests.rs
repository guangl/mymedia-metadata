use super::{
    Texts, Translations, already_localized, language_base, normalize_languages, normalize_locale,
    prepare_fields, text,
};
use serde_json::json;

#[test]
fn canonicalizes_script_region_and_iso_aliases_before_deduplicating() {
    let locales = [
        " CHI_hant_HK ",
        "zh-HK",
        "ENG_us",
        "eng-US",
        "zho",
        "ja",
        "zh-TW",
        "zh-MO",
    ];
    assert_eq!(
        normalize_languages(locales.map(String::from).to_vec()).unwrap(),
        ["zh-HK", "en-US", "zh-CN", "ja", "zh-TW"]
    );
    for (raw, expected) in [
        ("zh-hant", "zh-TW"),
        ("zh-hant-tw", "zh-TW"),
        ("zh-hans-HK", "zh-CN"),
        ("es_419", "es-419"),
        ("sr_latn_rs", "sr-Latn-RS"),
        ("jpn", "ja"),
        ("cmn", "cmn"),
    ] {
        assert_eq!(normalize_locale(raw).as_deref(), Some(expected), "{raw}");
        assert_eq!(language_base(expected), expected.split('-').next().unwrap());
    }
    assert_eq!(normalize_languages(vec![]).unwrap(), ["zh-CN"]);
}

#[test]
fn rejects_unknown_codes_duplicate_regions_and_misordered_scripts() {
    for bad in [
        "",
        "und",
        "zxx",
        "mul",
        "zz",
        "zzz",
        "english",
        "en-",
        "en-U1",
        "en-1AB",
        "en-AB12",
        "en--GB",
        "en-Us-Latn",
        "sr-Cyrl-Latn",
        "fr-FR-CA",
        "en-12",
    ] {
        assert!(normalize_locale(bad).is_none(), "{bad}");
    }
    assert!(normalize_languages(vec!["en".into(), "und".into()]).is_err());
    assert!(normalize_languages(vec!["en".into(); 9]).is_err());
}

#[test]
fn language_detection_never_shortcuts_chinese_script_selection() {
    let english = "The moon was already shining over the quiet village when the last passenger train arrived at the station. Everyone there was waiting for the evening news.";
    let chinese = "车站的灯光亮了起来。最后一趟列车进站的时候，村里的人已经从四面八方赶来，等待远方的亲人回家。";
    assert!(already_localized(english, "en-GB"));
    assert!(!already_localized(english, "fr-FR"));
    assert!(already_localized(chinese, "cmn"));
    assert!(!already_localized(chinese, "zh-HK"));
    assert!(!already_localized(chinese, "zh-CN"));
    assert!(!already_localized("a", "en"));
    assert!(!already_localized("", "en"));
    assert_eq!(text(&json!("  Episode  ")), Some("Episode"));
    assert_eq!(text(&json!("  ")), None);
    assert_eq!(text(&json!(7)), None);
}

#[test]
fn resolves_official_then_cached_and_preserves_chinese_script_normalization() {
    let mut inputs = Texts::new();
    for (key, text) in [
        ("title", "Title"),
        ("summary", "Plot"),
        ("genres", "动作"),
        ("episodeTitle", "New"),
    ] {
        inputs.insert(key.into(), text.into());
    }
    let official = Translations::from([(
        "zh-CN".into(),
        Texts::from([("title".into(), "官方".into())]),
    )]);
    let cached = Translations::from([(
        "zh-CN".into(),
        Texts::from([
            ("title".into(), "旧名".into()),
            ("summary".into(), "简介".into()),
        ]),
    )]);
    let (fields, missing) = prepare_fields("zh-CN", &inputs, &official, &cached);
    assert_eq!(fields["title"], "官方");
    assert_eq!(fields["summary"], "简介");
    assert_eq!(missing.len(), 2);
    assert_eq!(missing[1].0, "genres");
    assert_eq!(missing[0].0, "episodeTitle");
}
#[test]
fn already_localized_descriptions_need_no_translation_request() {
    let t=Texts::from([("summary".into(),"In the early morning the children walked all the way to school before the storm arrived and the roads were closed.".into())]);
    let (ready, missing) = prepare_fields("en", &t, &Translations::new(), &Translations::new());
    assert_eq!(ready, t);
    assert!(missing.is_empty());
}
