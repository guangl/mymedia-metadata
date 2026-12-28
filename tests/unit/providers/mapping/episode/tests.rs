use super::{apply_to_subject, discover, enrich, matches_reviewed_date, reviewed_target, sidecar};
use serde_json::{Value, json};

#[test]
fn requires_one_episode_tvdb_id() {
    let id = r#"<uniqueid type="tvdb">123</uniqueid>"#;
    assert_eq!(
        sidecar(&format!("<episodedetails>{id}</episodedetails>")),
        Some(123)
    );
    assert_eq!(
        sidecar(&format!("<episodedetails>{id}{id}</episodedetails>")),
        None
    );
    assert_eq!(sidecar(&format!("<tvshow>{id}</tvshow>")), None);

    assert!(sidecar("<broken").is_none());
    assert!(sidecar(r#"<episodedetails><title>Example</title><uniqueid type="tmdb">42</uniqueid></episodedetails>"#).is_none());
    for value in ["0", "bad", ""] {
        assert!(
            sidecar(&format!(
                r#"<episodedetails><uniqueid type="tvdb">{value}</uniqueid></episodedetails>"#
            ))
            .is_none()
        );
    }
}

#[test]
fn requires_a_unique_verified_target_for_the_requested_series() {
    let target = json!({"type":"tv","id":42,"season":2,"episode":1});
    assert_eq!(
        reviewed_target(&json!({"targets":[target]}), 42),
        Some(&target)
    );
    assert_eq!(
        reviewed_target(&json!({"targets":[target],"verified":target}), 42),
        Some(&target)
    );
    for row in [
        json!({}),
        json!({"targets":[target,target]}),
        json!({"targets":[{"type":"movie","id":42}]}),
        json!({"targets":[{"type":"tv","id":5}]}),
        json!({"targets":[target],"verified":{}}),
    ] {
        assert!(reviewed_target(&row, 42).is_none());
    }
}

#[test]
fn separates_missing_tmdb_episodes_from_conflicting_coordinates() {
    let item = json!({"show_id":42,"season_number":0,"episode_number":"1","air_date":"2024-02-29"});
    let found = discover(&json!({"tv_episode_results":[item]}), 42)
        .unwrap()
        .unwrap();
    assert_eq!((found.season, found.episode), (0, 1));
    assert_eq!(found.air.to_string(), "2024-02-29");
    assert!(
        discover(&json!({"tv_episode_results":[]}), 42)
            .unwrap()
            .is_none()
    );
    for raw in [json!({}), json!({"tv_episode_results":[item,item]})] {
        assert!(discover(&raw, 42).is_err());
    }
    for (key, bad) in [
        ("show_id", json!(10)),
        ("season_number", json!(-1)),
        ("season_number", Value::Null),
        ("episode_number", json!(0)),
        ("episode_number", json!("x")),
        ("air_date", json!("2023-02-29")),
    ] {
        let mut invalid = item.clone();
        invalid[key] = bad;
        assert!(discover(&json!({"tv_episode_results":[invalid]}), 42).is_err());
    }
}

#[test]
fn merges_only_mapped_fields_and_preserves_preferred_episode_text() {
    let source =
        json!({"name_cn":"星夜","name":"星の夜","desc":"彼らの約束","airdate":"2023-10-01"});
    let mut fields =
        json!({"episodeTitle":"星の夜","episodeSummary":"夜空下的约定","title":"Other"});
    enrich(&mut fields, &source, 7, "zh-CN");
    assert_eq!(fields["episodeTitle"], "星夜");
    assert_eq!(fields["episodeSummary"], "夜空下的约定");
    assert_eq!(fields["_zh"]["episodeTitle"], true);
    let mut subject = json!({"title":"Original"});
    apply_to_subject(&mut subject, &mut fields);
    assert_eq!(subject["title"], "Original");
    assert_eq!(subject["episodeTitle"], "星夜");
    assert_eq!(subject["bangumiId"], "7");
    assert!(matches_reviewed_date(&source, None));
    assert!(matches_reviewed_date(
        &source,
        Some("2023-10-01".parse().unwrap())
    ));
    assert!(!matches_reviewed_date(
        &source,
        Some("2023-10-02".parse().unwrap())
    ));
    let mut other = json!({"episodeTitle":"An episode"});
    enrich(&mut other, &source, 7, "en");
    assert_eq!(other["episodeTitle"], "An episode");
    enrich(&mut other, &json!({"name":"星の夜"}), 7, "zh-CN");
    assert_eq!(other["episodeTitle"], "星の夜");
    enrich(&mut other, &json!({"name":"Another title"}), 7, "zh-CN");
    assert_eq!(other["episodeTitle"], "星の夜");
    other = json!({"episodeTitle":"Already matched"});
    enrich(
        &mut other,
        &json!({"name":"Other English title"}),
        7,
        "zh-CN",
    );
    assert_eq!(other["episodeTitle"], "Already matched");
    other = json!({});
    enrich(
        &mut other,
        &json!({"name":"第13話","desc":"空を見上げる"}),
        7,
        "zh-CN",
    );
    assert_eq!(other["episodeTitle"], "第13話");
    assert_eq!(other["episodeSummary"], "空を見上げる");
    enrich(&mut other, &json!({"name":"New"}), 7, "zh-CN");
    assert_eq!(other["episodeTitle"], "第13話");
}
