use super::{DAY, anime, client, fixture, link, links};
use crate::refresh::{Host, Job, Links, collection::collect, mapping};
use serde_json::{Value, json};

#[test]
fn reviewed_links_require_compatible_binding_and_valid_coordinates() {
    for (key, value) in [("library_id", json!("")), ("episode", json!(0))] {
        let mut r = link();
        r[key] = value;
        assert!(Links::parse(json!([r]).to_string().as_bytes()).is_none());
    }
    let l = links(&link());
    let matched = |j: &Job| mapping::lookup(j, &|| &l).unwrap().is_some();
    let mut j = anime();
    assert!(matched(&j));
    j.provider = "tvmaze".into();
    assert!(!matched(&j));
    j.automatic = false;
    assert!(!matched(&j));
    j.provider = "tmdb".into();
    j.external_id = "1".into();
    j.path = "/media/[tmdbid=42]/ep.mkv".into();
    j.root = "/media".into();
    assert!(!matched(&j));
    j.fields["mediaType"] = json!("movie");
    assert!(!matched(&j));
    j.fields = json!({});
    j.episode.clear();
    assert!(!matched(&j));
}

#[tokio::test]
async fn discovery_checks_sidecar_reverse_match_and_broadcast_dates() {
    let mut f = fixture().await;
    let mut j = anime();
    for (key, v) in [("groupId", "group"), ("mediaType", "movie")] {
        j.fields[key] = json!(v);
        assert!(mapping::discover(&f, &j).await.unwrap().is_none());
        j.fields[key] = Value::Null;
    }
    j.identification = Some(json!({}));
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    j.identification = None;
    j.locked.push("title".into());
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    j.locked.clear();
    j.automatic = false;
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    j.automatic = true;
    j.provider = "bangumi".into();
    for (season, episode) in [("", "1"), ("2", "1"), ("1", "0"), ("1", "1")] {
        j.season = season.into();
        j.episode = episode.into();
        assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    }
    j.fields["episodeAirDate"] = json!(DAY);
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    f.reverse.push([1, 11]);
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    j.external_id = "1".into();
    for dates in [vec![], vec!["bad"], vec!["2026-01-04"]] {
        f.dates = dates.into_iter().map(str::to_owned).collect();
        assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    }
    f.dates = vec![DAY.into()];
    f.xml = Some("invalid");
    assert!(mapping::discover(&f, &j).await.unwrap().is_some());
    f.xml = Some("");
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    f.xml = Some(r#"<episodedetails><uniqueid type="tvdb">1</uniqueid></episodedetails>"#);
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    f.xml = Some(r#"<episodedetails><uniqueid type="tvdb">2</uniqueid></episodedetails>"#);
    assert!(mapping::discover(&f, &j).await.is_err());
    f.xml = Some(r#"<episodedetails><uniqueid type="tvdb">3</uniqueid></episodedetails>"#);
    f.unavailable = "tmdb";
    assert!(mapping::discover(&f, &j).await.unwrap().is_none());
    f.unavailable = "";
    for bid in [11, 0] {
        let (_, _, fields) = collect(&f, &j, &mut vec![]).await.unwrap().unwrap();
        assert_eq!(fields["_identification"]["bid"], bid);
        f.reverse.clear();
    }
}

#[tokio::test]
async fn supplements_distinguish_conflict_retry_inference_and_verified_identity() {
    let mut f = fixture().await;
    let mut j = anime();
    for (season, n) in [("0", "1"), ("1", "0"), ("1", "1")] {
        j.season = season.into();
        j.episode = n.into();
        let mut fields = json!({"episodeAirDate":DAY});
        mapping::supplement(&f, &j, "42", &mut fields).await;
        assert_eq!(fields, json!({"episodeAirDate":DAY}));
    }
    for chapters in 1..=3 {
        f.chapters = chapters;
        let mut fields = json!({"episodeAirDate":DAY});
        mapping::supplement(&f, &j, "42", &mut fields).await;
        assert_eq!(fields["_inferredChapter"] == true, chapters == 1);
        assert_eq!(fields["_mappingConflict"] == true, chapters == 2);
    }
    let mut fields = json!({});
    mapping::supplement(&f, &j, "42", &mut fields).await;
    assert_eq!(fields, json!({}));
    for (hits, fail, flag) in [
        (vec![], true, "_pendingBangumi"),
        (vec![[1, 1], [2, 1]], false, "_mappingConflict"),
        (vec![[1, 98]], false, "_mappingConflict"),
        (vec![[1, 99]], false, "_pendingBangumi"),
        (vec![[1, 11]], false, "_identification"),
    ] {
        f.fail_related = fail;
        f.reverse = hits;
        let mut fields = json!({"episodeAirDate":DAY});
        mapping::supplement(&f, &j, "42", &mut fields).await;
        assert!(!fields[flag].is_null(), "{fields}");
    }
    j.locked.push("title".into());
    for (id, disabled) in [("2", ""), ("1", "bangumi"), ("1", "")] {
        j.fields["bangumiId"] = json!(id);
        f.unavailable = disabled;
        let mut fields = json!({"episodeAirDate":DAY});
        mapping::supplement(&f, &j, "42", &mut fields).await;
        assert_eq!(fields["_mappingConflict"] == true, id == "2");
        assert!(fields["_identification"].is_null());
    }
}

async fn check_links(h: &impl Host) {
    let mut j = anime();
    let target = json!({"type":"tv","id":42,"season":1,"episode":1});
    j.identification = Some(json!({}));
    assert!(collect(h, &j, &mut vec![]).await.is_err());
    j.identification =
        Some(json!({"targets":[target],"bangumi":1,"bangumi_episode":11,"air":"bad"}));
    assert!(collect(h, &j, &mut vec![]).await.is_err());
    for (id, verified, flag) in [
        (11, true, "_mappedEpisode"),
        (98, true, "_mappingConflict"),
        (99, false, "_pendingBangumi"),
    ] {
        j.identification = Some(
            json!({"targets":[target],"verified":if verified{target.clone()}else{Value::Null},"bangumi":1,"bangumi_episode":id,"air":DAY}),
        );
        let result = collect(h, &j, &mut vec![]).await.unwrap().unwrap();
        assert_eq!(result.2[flag], true);
    }
    j.identification = Some(json!({"targets":[target],"bangumi":1,"bangumi_episode":98,"air":DAY}));
    assert!(collect(h, &j, &mut vec![]).await.is_err());
    j.identification = None;
    for (key, v) in [
        ("tmdb", json!(99)),
        ("air", json!("2025-01-01")),
        ("bangumi_air", json!("2025-01-01")),
    ] {
        let mut r = link();
        r[key] = v;
        j.fields["_tmdbHint"] = json!(r["tmdb"].to_string());
        let l = links(&r);
        let hit = mapping::lookup(&j, &|| &l).unwrap().unwrap();
        assert!(hit.collect(h, &j, false).await.is_err());
    }
    j.automatic = false;
    for p in ["tmdb", "bangumi"] {
        j.provider = p.into();
        j.external_id = if p == "tmdb" { "42" } else { "1" }.into();
        let result = collect(h, &j, &mut vec![]).await.unwrap().unwrap();
        assert_eq!(result.0, p);
    }
    let mut r = link();
    r["bangumi_episode"] = json!(99);
    let l = links(&r);
    let hit = mapping::lookup(&j, &|| &l).unwrap().unwrap();
    assert!(hit.collect(h, &j, false).await.is_err());
}

#[tokio::test]
async fn mapped_detail_separates_provider_failures_from_verified_conflicts() {
    let mut f = fixture().await;
    f.links = links(&link());
    check_links(&f).await;
    let mut c = client().await;
    c.links = links(&link());
    check_links(&c).await;
    f.fail_related = true;
    assert!(collect(&f, &anime(), &mut vec![]).await.unwrap().is_some());
}

#[tokio::test]
async fn failures_after_discovery_do_not_replace_the_current_episode() {
    let mut f = fixture().await;
    let mut j = anime();
    j.provider = "bangumi".into();
    j.external_id = "1".into();
    j.fields["episodeAirDate"] = json!(DAY);
    f.fail_related = true;
    assert!(collect(&f, &j, &mut vec![]).await.is_err());
    f.fail_related = false;
    f.reverse = vec![[1, 11]];
    f.fail_dates = true;
    assert!(mapping::discover(&f, &j).await.is_err());
    f.fail_dates = false;
    f.xml = Some(r#"<episodedetails><uniqueid type="tvdb">4</uniqueid></episodedetails>"#);
    assert!(mapping::discover(&f, &j).await.is_err());
    f.xml = Some(r#"<episodedetails><uniqueid type="tvdb">3</uniqueid></episodedetails>"#);
    f.reverse.push([2, 22]);
    assert!(mapping::discover(&f, &j).await.is_err());
    f.reverse.clear();
    f.xml = None;
    f.dates = vec!["2026-01-02".into()];
    f.reverse.push([1, 11]);
    assert!(collect(&f, &j, &mut vec![]).await.is_err());
    f.empty_error = true;
    let out = crate::refresh::workflow::run(&f, &f, &mut j, "").await;
    assert_eq!(out.note, "元数据来源不可用");
}

#[tokio::test]
async fn subject_detail_must_survive_a_successful_episode_lookup() {
    let mut f = fixture().await;
    let mut j = anime();
    j.provider = "bangumi".into();
    j.external_id = "1".into();
    for (p, auto, id) in [("tmdb", true, 1), ("bangumi", false, 1), ("", false, 99)] {
        f.unavailable = p;
        j.automatic = auto;
        j.external_id = id.to_string();
        let mut r = link();
        r["bangumi"] = json!(id);
        f.links = links(&r);
        assert!(collect(&f, &j, &mut vec![]).await.is_err());
    }
    let mut f = fixture().await;
    f.links = links(&link());
    f.deny_second_subject = true;
    j.external_id = "1".into();
    assert!(collect(&f, &j, &mut vec![]).await.is_err());
    let mut f = fixture().await;
    let mut r = link();
    r["bangumi_episode"] = json!(99);
    f.links = links(&r);
    j.automatic = true;
    assert_eq!(
        collect(&f, &j, &mut vec![]).await.unwrap().unwrap().2["_pendingBangumi"],
        true
    );
}

#[test]
fn malformed_dates_and_locked_episode_attribution_are_preserved() {
    let mut r = link();
    r["bangumi_air"] = json!(DAY);
    assert!(serde_json::from_value::<mapping::Link>(r.clone()).is_ok());
    r["air"] = Value::Null;
    assert!(serde_json::from_value::<mapping::Link>(r).is_err());
    let mut fields = Value::Null;
    mapping::clear_previous_episode(&mut fields, &[]);
    assert!(fields.is_null());
    fields = json!({"episodeSummary":"text","_episodeSummarySource":{"id":1}});
    mapping::clear_previous_episode(&mut fields, &["episodeSummary".into()]);
    assert_eq!(fields["_episodeSummarySource"]["id"], 1);
}
