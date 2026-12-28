use super::{localized, plausible_translation};

#[test]
fn rejects_untranslated_scripts_or_markup_but_preserves_names_and_codes() {
    for (locale, text) in [
        ("zh-CN", "中国电影"),
        ("ja", "かな"),
        ("ko", "한국"),
        ("ru", "Москва"),
        ("th", "ละคร"),
        ("hi", "भारत"),
        ("de", "Groß"),
        ("en", "Film"),
        ("unknown", "Test"),
    ] {
        assert!(plausible_translation(locale, text), "{locale}");
    }
    for bad in ["", "<b>", "https://example.org", "日本語の映画", "1234"] {
        assert!(!plausible_translation("en", bad));
    }
    for (key, text) in [
        ("title", "Paris"),
        ("episodeTitle", "Été"),
        ("seasonTitle", "1"),
        ("language", "eng"),
        ("tags", "DVD"),
    ] {
        assert!(localized("zh", key, text));
    }
    assert!(!localized("zh", "title", "のもの"));
    assert!(localized("en", "summary", "A short plot."));
    let long="The story of a family who moved to an old house in the countryside after losing their home in the city. ".repeat(3);
    assert!(localized("en", "episodeSummary", &long));
    assert!(!localized("fr", "summary", &long));
    assert!(localized("en", "title", &long));
    assert!(!localized("zh", "language", "english"));
}

#[test]
fn language_cache_eviction_preserves_classification() {
    assert!(!localized("zh", "language", "a1"));
    assert!(localized("zh", "tags", "电影"));
    for i in 0..2050 {
        assert!(super::prose_language(&i.to_string()).is_none());
    }
}
